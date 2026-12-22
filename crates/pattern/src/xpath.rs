//! XPath regular expressions (XPath and XQuery Functions and Operators 3.1, §5.6), run in time linear in the input, or with a bound
//! on the steps taken.
//!
//! The language is the one of XML Schema with the XPath extensions (`crate::parse`) and the flags `s`, `m`, `i`, `x` and `q`. The
//! pattern is translated to the syntax tree of the `regex` crates and run by their automata, which never backtrack: the time of a
//! search grows with the size of the compiled pattern times the length of the input, and both are bounded (the compiled pattern by
//! the memory it may use, their product by [`MAX_WORK`]). A pattern with a back-reference, or with a count higher than
//! [`MAX_COUNT`], has no translation and is matched by backtracking over the same tree (`crate::backtrack`), which gives up after a
//! number of steps.

use std::borrow::Cow;
use std::fmt;

use regex_automata::meta::Regex;
use regex_syntax::hir::{Class, ClassBytes, ClassBytesRange, ClassUnicode, Hir, Look};

use crate::backtrack::{Budget, Program, Spans, Spent};
use crate::classes::{case_variants, contains, single};
use crate::error::{ErrorKind, PatternError};
use crate::parse::{Dialect, Node, parse_dialect};
use crate::{MAX_COUNT, MAX_PATTERN_CHARS, class_hir, to_hir, to_hir_with};

/// The most memory a compiled XPath pattern may use, in bytes.
const MAX_AUTOMATON_BYTES: usize = 32 * 1024 * 1024;

/// The most work one search may take: the bytes of the compiled pattern times the bytes of the input. The automata run in time
/// proportional to at most that product (when the fast engine gives up on a pattern and the slower one that tracks every state of the
/// pattern runs instead); past it the search is refused ([`XPathRegexError::TooMuchWork`]) rather than run for minutes. A pattern of
/// 10 KiB compiled can still search 100 MB.
pub const MAX_WORK: u64 = 1 << 40;

/// Why an XPath regular expression cannot be compiled or run, with the error code of Functions and Operators 3.1 it stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XPathRegexError {
    /// The flags have a letter other than `s`, `m`, `i`, `x` and `q` (`FORX0001`).
    Flags(char),
    /// The pattern is not a regular expression (`FORX0002`).
    Pattern(PatternError),
    /// `replace`, `tokenize` or `analyze-string` with a pattern that matches the empty string (`FORX0003`).
    MatchesEmpty,
    /// A replacement string with a `\` or `$` that is not `\\`, `\$` or `$` followed by a digit (`FORX0004`); the position is the
    /// number of the character (from 0).
    Replacement(usize),
    /// The search would take more than [`MAX_WORK`], or more steps than backtracking may (`XPDY0130`, an implementation-dependent
    /// limit).
    TooMuchWork,
}

impl XPathRegexError {
    /// The error code of Functions and Operators 3.1 (or XPath 3.1, for the limit).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Flags(_) => "FORX0001",
            Self::Pattern(_) => "FORX0002",
            Self::MatchesEmpty => "FORX0003",
            Self::Replacement(_) => "FORX0004",
            Self::TooMuchWork => "XPDY0130",
        }
    }
}

impl fmt::Display for XPathRegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Flags(c) => write!(f, "'{c}' is not a regular expression flag (they are s, m, i, x and q)"),
            Self::Pattern(e) => write!(f, "{e}"),
            Self::MatchesEmpty => write!(f, "the pattern matches the empty string"),
            Self::Replacement(at) => write!(f, "at character {}: a \\ or $ in a replacement must be \\\\, \\$ or $ and a digit", at + 1),
            Self::TooMuchWork => write!(f, "matching the pattern against this input would take too long"),
        }
    }
}

impl std::error::Error for XPathRegexError {}

/// What `fn:analyze-string` makes of an input: the parts that match and the parts between them, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Analyzed {
    Match(Vec<MatchPart>),
    NonMatch(String),
}

/// A piece of a match: text, or a capturing group that took part in the match, with the pieces inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchPart {
    Text(String),
    Group { number: u32, parts: Vec<MatchPart> },
}

/// The flags of an XPath regular expression.
#[derive(Clone, Copy, Debug, Default)]
struct Flags {
    dot_all: bool,
    multi_line: bool,
    case_insensitive: bool,
    extended: bool,
    literal: bool,
}

impl Flags {
    fn read(flags: &str) -> Result<Self, XPathRegexError> {
        let mut out = Self::default();
        for c in flags.chars() {
            match c {
                's' => out.dot_all = true,
                'm' => out.multi_line = true,
                'i' => out.case_insensitive = true,
                'x' => out.extended = true,
                'q' => out.literal = true,
                other => return Err(XPathRegexError::Flags(other)),
            }
        }
        Ok(out)
    }
}

/// One piece of a replacement string.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Group(u32),
}

/// In the automaton for an input that ends with a newline ([`XPathRegex::line_start`]), the byte that newline is searched as. It is
/// never part of a character in UTF-8, so only the classes given it match it.
const LAST_NEWLINE: u8 = 0xFF;
/// The byte a carriage return is searched as there (so that the anchors that know carriage returns see none).
const CARRIAGE_RETURN: u8 = 0xFE;

/// What runs a compiled pattern.
#[derive(Clone, Debug)]
enum Engine {
    Automaton(Automaton),
    Backtracking(Program),
}

#[derive(Clone, Debug)]
struct Automaton {
    regex: Regex,
    /// For a multi-line pattern with `^`, the automaton used on an input that ends with a newline. With the `m` flag `^` is the start
    /// of the string and the place after a newline *other than one that is the last character*, `$` the place before any newline and
    /// the end (Functions and Operators 3.1, §5.6.1.1); the automata cannot look ahead to tell the last newline from the others. So
    /// that newline is searched as [`LAST_NEWLINE`], a carriage return as [`CARRIAGE_RETURN`] (byte for byte, the places stay
    /// the same), and the classes with a newline or a carriage return take those bytes too. `^` is then a line start of the anchors
    /// that know carriage returns (after `\n` only, as there is none), and `$` the line end of those or of the anchors whose line
    /// terminator is [`LAST_NEWLINE`].
    line_start: Option<Regex>,
}

/// An XPath regular expression, ready to search.
#[derive(Clone, Debug)]
pub struct XPathRegex {
    engine: Engine,
    /// The `q` flag: a replacement string is taken as it is.
    literal: bool,
    /// The number of capturing groups.
    groups: u32,
    /// The group each group is directly inside (`0`: none), by number; `[0]` is unused.
    parents: Vec<u32>,
    /// The memory the compiled automaton uses, in bytes.
    size: usize,
    matches_empty: bool,
}

fn build(hir: &Hir, line_terminator: u8) -> Result<Regex, XPathRegexError> {
    Regex::builder()
        .configure(
            Regex::config().nfa_size_limit(Some(MAX_AUTOMATON_BYTES)).hybrid_cache_capacity(MAX_AUTOMATON_BYTES).line_terminator(line_terminator),
        )
        .build_from_hir(hir)
        .map_err(|_| XPathRegexError::Pattern(PatternError::new(0, ErrorKind::TooComplex)))
}

/// The tree of a class for [`XPathRegex::line_start`]: with a newline it also takes [`LAST_NEWLINE`], with a carriage return
/// [`CARRIAGE_RETURN`].
fn line_start_class(set: &ClassUnicode) -> Hir {
    let mut bytes = Vec::new();
    if contains(set, '\n') {
        bytes.push(ClassBytesRange::new(LAST_NEWLINE, LAST_NEWLINE));
    }
    if contains(set, '\r') {
        bytes.push(ClassBytesRange::new(CARRIAGE_RETURN, CARRIAGE_RETURN));
    }
    if bytes.is_empty() { class_hir(set) } else { Hir::alternation(vec![class_hir(set), Hir::class(Class::Bytes(ClassBytes::new(bytes)))]) }
}

/// The tree of an anchor for [`XPathRegex::line_start`].
fn line_start_look(look: Look) -> Hir {
    match look {
        Look::StartLF => Hir::look(Look::StartCRLF),
        Look::EndLF => Hir::alternation(vec![Hir::look(Look::EndCRLF), Hir::look(Look::EndLF)]),
        other => Hir::look(other),
    }
}

impl XPathRegex {
    /// Compile `pattern` with `flags`.
    pub fn new(pattern: &str, flags: &str) -> Result<Self, XPathRegexError> {
        let flags = Flags::read(flags)?;
        let (node, groups) = if flags.literal {
            (literal(pattern, flags.case_insensitive)?, 0)
        } else {
            let dialect = Dialect { xpath: true, case_insensitive: flags.case_insensitive, dot_all: flags.dot_all, multi_line: flags.multi_line };
            let source = if flags.extended { strip_whitespace(pattern) } else { pattern.to_owned() };
            let parsed = parse_dialect(&source, dialect).map_err(XPathRegexError::Pattern)?;
            (parsed.node, parsed.groups)
        };
        let mut parents = vec![0; usize::try_from(groups).unwrap_or(0).saturating_add(1)];
        let mut found = Found::default();
        walk(&node, 0, &mut parents, &mut found);
        let (engine, size, matches_empty) = if found.backtracking {
            let program = Program::new(&node, groups, flags.case_insensitive);
            let empty = program.find("", 0, &mut Budget::for_input("")).map_err(|Spent| XPathRegexError::TooMuchWork)?.is_some();
            (Engine::Backtracking(program), 0, empty)
        } else {
            let regex = build(&to_hir(&node), b'\n')?;
            let line_start =
                if found.line_starts { Some(build(&to_hir_with(&node, &line_start_class, &line_start_look), LAST_NEWLINE)?) } else { None };
            let size = regex.memory_usage().saturating_add(line_start.as_ref().map_or(0, Regex::memory_usage));
            let empty = regex.is_match("");
            (Engine::Automaton(Automaton { regex, line_start }), size, empty)
        };
        Ok(Self { engine, literal: flags.literal, groups, parents, size, matches_empty })
    }

    /// The number of capturing groups.
    pub fn groups(&self) -> u32 {
        self.groups
    }

    /// Whether the pattern matches the empty string (then `replace`, `tokenize` and `analyze-string` refuse it).
    pub fn matches_empty(&self) -> bool {
        self.matches_empty
    }

    /// Call `f` with the places of each match in `input`, from left to right.
    fn each_match(&self, input: &str, mut f: impl FnMut(&Spans)) -> Result<(), XPathRegexError> {
        match &self.engine {
            Engine::Automaton(automaton) => {
                let (haystack, regex) = automaton.haystack(input);
                let mut spans: Spans = Vec::new();
                for caps in regex.captures_iter(haystack.as_ref()) {
                    spans.clear();
                    spans.extend((0..caps.group_len()).map(|i| caps.get_group(i).map(|s| (s.start, s.end))));
                    f(&spans);
                }
            }
            Engine::Backtracking(program) => {
                let mut budget = Budget::for_input(input);
                let (mut from, mut last_end) = (0, None);
                while let Some(spans) = program.find(input, from, &mut budget).map_err(|Spent| XPathRegexError::TooMuchWork)? {
                    let Some(Some((start, end))) = spans.first().copied() else { break };
                    // An empty match where the last one ended is not one of its own.
                    if start != end || last_end != Some(end) {
                        f(&spans);
                        last_end = Some(end);
                    }
                    from = end;
                    if start == end {
                        let Some(c) = input.get(end..).and_then(|rest| rest.chars().next()) else { break };
                        from = end.saturating_add(c.len_utf8());
                    }
                }
            }
        }
        Ok(())
    }

    /// `fn:matches`: whether the pattern matches somewhere in `input`.
    pub fn is_match(&self, input: &str) -> Result<bool, XPathRegexError> {
        match &self.engine {
            Engine::Automaton(automaton) => {
                self.check_work(input)?;
                let (haystack, regex) = automaton.haystack(input);
                Ok(regex.is_match(haystack.as_ref()))
            }
            Engine::Backtracking(program) => {
                let found = program.find(input, 0, &mut Budget::for_input(input)).map_err(|Spent| XPathRegexError::TooMuchWork)?;
                Ok(found.is_some())
            }
        }
    }

    /// `fn:replace`: every match in `input` replaced by `replacement`, in which `$n` stands for what group `n` matched (`$0` for the
    /// whole match), `\$` for `$` and `\\` for `\` (with the `q` flag the replacement is taken as it is).
    pub fn replace(&self, input: &str, replacement: &str) -> Result<String, XPathRegexError> {
        if self.matches_empty {
            return Err(XPathRegexError::MatchesEmpty);
        }
        let pieces = if self.literal { vec![Piece::Text(replacement.to_owned())] } else { replacement_pieces(replacement, self.groups)? };
        self.check_work(input)?;
        let mut out = String::with_capacity(input.len());
        let mut last = 0;
        self.each_match(input, |spans| {
            let Some(Some((start, end))) = spans.first().copied() else { return };
            out.push_str(input.get(last..start).unwrap_or_default());
            for piece in &pieces {
                match piece {
                    Piece::Text(text) => out.push_str(text),
                    Piece::Group(n) => {
                        let span = usize::try_from(*n).ok().and_then(|n| spans.get(n).copied().flatten());
                        out.push_str(span.and_then(|(s, e)| input.get(s..e)).unwrap_or_default());
                    }
                }
            }
            last = end;
        })?;
        out.push_str(input.get(last..).unwrap_or_default());
        Ok(out)
    }

    /// `fn:tokenize`: the parts of `input` between the matches (with an empty first or last part when a match is at the start or the
    /// end); nothing for an empty input.
    pub fn tokenize(&self, input: &str) -> Result<Vec<String>, XPathRegexError> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        if self.matches_empty {
            return Err(XPathRegexError::MatchesEmpty);
        }
        self.check_work(input)?;
        let mut out = Vec::new();
        let mut last = 0;
        self.each_match(input, |spans| {
            let Some(Some((start, end))) = spans.first().copied() else { return };
            out.push(input.get(last..start).unwrap_or_default().to_owned());
            last = end;
        })?;
        out.push(input.get(last..).unwrap_or_default().to_owned());
        Ok(out)
    }

    /// `fn:analyze-string`: `input` cut into the matches, with the groups that took part in each, and the parts between them.
    pub fn analyze(&self, input: &str) -> Result<Vec<Analyzed>, XPathRegexError> {
        if self.matches_empty {
            return Err(XPathRegexError::MatchesEmpty);
        }
        self.check_work(input)?;
        let mut out = Vec::new();
        let mut last = 0;
        self.each_match(input, |spans| {
            let Some(Some((start, end))) = spans.first().copied() else { return };
            if start > last {
                out.push(Analyzed::NonMatch(input.get(last..start).unwrap_or_default().to_owned()));
            }
            out.push(Analyzed::Match(self.parts(spans, input)));
            last = end;
        })?;
        if last < input.len() {
            out.push(Analyzed::NonMatch(input.get(last..).unwrap_or_default().to_owned()));
        }
        Ok(out)
    }

    /// Whether group `outer` (0: the whole match) holds group `inner` in the pattern.
    fn holds(&self, outer: u32, inner: u32) -> bool {
        let mut at = inner;
        // Each step goes to a group opened earlier, so this ends; the bound is for a table that is not what it should be.
        for _ in 0..=self.parents.len() {
            if at == outer || outer == 0 {
                return true;
            }
            if at == 0 {
                return false;
            }
            at = self.parents.get(usize::try_from(at).unwrap_or(usize::MAX)).copied().unwrap_or(0);
        }
        false
    }

    /// One match as text and groups. A group is inside another when the pattern has it there and its text is inside the other's; a
    /// group inside a repetition keeps the text of the last round it took part in, which can lie outside the text of a group around
    /// it, and then it is put beside that group. A group whose text overlaps text already given is left out.
    fn parts(&self, spans: &Spans, input: &str) -> Vec<MatchPart> {
        let Some(Some((start, end))) = spans.first().copied() else { return Vec::new() };
        let mut groups: Vec<(usize, usize, u32)> =
            spans.iter().enumerate().skip(1).filter_map(|(number, span)| Some(((*span)?.0, (*span)?.1, u32::try_from(number).ok()?))).collect();
        // By start, the longer first, and for the same text the outer group (opened earlier) first.
        groups.sort_unstable_by_key(|&(s, e, n)| (s, std::cmp::Reverse(e), n));
        struct Open {
            number: u32,
            end: usize,
            cursor: usize,
            parts: Vec<MatchPart>,
        }
        let text = |from: usize, to: usize| MatchPart::Text(input.get(from..to).unwrap_or_default().to_owned());
        let close = |stack: &mut Vec<Open>| {
            if let Some(mut done) = stack.pop() {
                if done.end > done.cursor {
                    done.parts.push(text(done.cursor, done.end));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.parts.push(MatchPart::Group { number: done.number, parts: done.parts });
                    parent.cursor = done.end;
                    Some(Vec::new())
                } else {
                    Some(done.parts)
                }
            } else {
                None
            }
        };
        let mut stack = vec![Open { number: 0, end, cursor: start, parts: Vec::new() }];
        for (s, e, number) in groups {
            while stack.len() > 1 && !stack.last().is_some_and(|top| top.cursor <= s && e <= top.end && self.holds(top.number, number)) {
                close(&mut stack);
            }
            let Some(top) = stack.last_mut() else { break };
            if s < top.cursor || e > top.end {
                continue;
            }
            if s > top.cursor {
                top.parts.push(text(top.cursor, s));
            }
            top.cursor = s;
            stack.push(Open { number, end: e, cursor: s, parts: Vec::new() });
        }
        while stack.len() > 1 {
            close(&mut stack);
        }
        close(&mut stack).unwrap_or_default()
    }

    fn check_work(&self, input: &str) -> Result<(), XPathRegexError> {
        let work = u64::try_from(self.size).unwrap_or(u64::MAX).saturating_mul(u64::try_from(input.len()).unwrap_or(u64::MAX));
        if work > MAX_WORK { Err(XPathRegexError::TooMuchWork) } else { Ok(()) }
    }
}

impl Automaton {
    /// The bytes to search and the automaton to search them with (the bytes are as many as the input's, so the places are its).
    fn haystack<'a>(&'a self, input: &'a str) -> (Cow<'a, [u8]>, &'a Regex) {
        match &self.line_start {
            Some(line_start) if input.ends_with('\n') => {
                let mut bytes: Vec<u8> = input.bytes().map(|b| if b == b'\r' { CARRIAGE_RETURN } else { b }).collect();
                if let Some(last) = bytes.last_mut() {
                    *last = LAST_NEWLINE;
                }
                (Cow::Owned(bytes), line_start)
            }
            _ => (Cow::Borrowed(input.as_bytes()), &self.regex),
        }
    }
}

/// The `q` flag: every character of `pattern` stands for itself (and its case variants with `i`).
fn literal(pattern: &str, case_insensitive: bool) -> Result<Node, XPathRegexError> {
    let chars: Vec<char> = pattern.chars().take(MAX_PATTERN_CHARS + 1).collect();
    if chars.len() > MAX_PATTERN_CHARS {
        return Err(XPathRegexError::Pattern(PatternError::new(MAX_PATTERN_CHARS, ErrorKind::TooLong)));
    }
    Ok(Node::Concat(
        chars
            .into_iter()
            .map(|c| {
                let set = single(c);
                Node::Class(if case_insensitive { case_variants(&set) } else { set })
            })
            .collect(),
    ))
}

/// The `x` flag: the white space of `pattern` (tab, line feed, carriage return, space) taken out, except inside character classes.
fn strip_whitespace(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut depth = 0usize;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        let space = matches!(c, '\t' | '\n' | '\r' | ' ');
        if space && depth == 0 {
            continue;
        }
        out.push(c);
        match c {
            '\\' => {
                // The escaped character (after any white space that is taken out).
                for next in chars.by_ref() {
                    if depth == 0 && matches!(next, '\t' | '\n' | '\r' | ' ') {
                        continue;
                    }
                    out.push(next);
                    break;
                }
            }
            '[' => depth = depth.saturating_add(1),
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    out
}

/// What a pattern's tree says about how it is to be run.
#[derive(Default)]
struct Found {
    /// It has a multi-line `^`.
    line_starts: bool,
    /// It has a back-reference, or counts higher than an automaton is built for.
    backtracking: bool,
}

/// Record the group each group is directly inside (`parents`, by number), and what else is [`Found`].
fn walk(node: &Node, parent: u32, parents: &mut [u32], found: &mut Found) {
    match node {
        Node::Empty | Node::Class(_) => {}
        Node::BackReference(_) => found.backtracking = true,
        Node::Look(look) => found.line_starts |= *look == Look::StartLF,
        Node::Concat(nodes) | Node::Alt(nodes) => {
            for node in nodes {
                walk(node, parent, parents, found);
            }
        }
        Node::Repeat { node, min, max, .. } => {
            found.backtracking |= *min > MAX_COUNT || max.is_some_and(|max| max > MAX_COUNT);
            walk(node, parent, parents, found);
        }
        Node::Group { index, node } => {
            if let Some(slot) = usize::try_from(*index).ok().and_then(|i| parents.get_mut(i)) {
                *slot = parent;
            }
            walk(node, *index, parents, found);
        }
    }
}

/// Read a replacement string of `fn:replace` for a pattern with `groups` capturing groups.
fn replacement_pieces(replacement: &str, groups: u32) -> Result<Vec<Piece>, XPathRegexError> {
    let chars: Vec<char> = replacement.chars().collect();
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut i = 0usize;
    while let Some(&c) = chars.get(i) {
        match c {
            '\\' => match chars.get(i + 1) {
                Some(&next @ ('\\' | '$')) => {
                    text.push(next);
                    i += 2;
                }
                _ => return Err(XPathRegexError::Replacement(i)),
            },
            '$' => {
                let digits: String = chars.iter().skip(i + 1).take_while(|d| d.is_ascii_digit()).collect();
                if digits.is_empty() {
                    return Err(XPathRegexError::Replacement(i));
                }
                i += 1 + digits.len();
                // The longest run of digits that names a group (or a number up to 9); the digits after it are text.
                let mut number = digits;
                let mut rest = String::new();
                loop {
                    let n: Option<u32> = number.parse().ok();
                    match n {
                        Some(n) if n <= groups || n <= 9 => {
                            if !text.is_empty() {
                                pieces.push(Piece::Text(std::mem::take(&mut text)));
                            }
                            pieces.push(Piece::Group(n));
                            break;
                        }
                        _ => match number.pop() {
                            Some(last) => rest.insert(0, last),
                            None => break,
                        },
                    }
                }
                text.push_str(&rest);
            }
            other => {
                text.push(other);
                i += 1;
            }
        }
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_digits_name_the_longest_group_there_is() {
        assert_eq!(replacement_pieces("$1", 0), Ok(vec![Piece::Group(1)]));
        assert_eq!(replacement_pieces("$12", 3), Ok(vec![Piece::Group(1), Piece::Text("2".into())]));
        assert_eq!(replacement_pieces("$12", 12), Ok(vec![Piece::Group(12)]));
        assert_eq!(replacement_pieces("a\\$b\\\\", 0), Ok(vec![Piece::Text("a$b\\".into())]));
        assert_eq!(replacement_pieces("$", 0), Err(XPathRegexError::Replacement(0)));
        assert_eq!(replacement_pieces("x\\n", 0), Err(XPathRegexError::Replacement(1)));
        assert_eq!(replacement_pieces("$99999999999999999999", 0).map(|p| p.len()), Ok(2));
    }

    #[test]
    fn white_space_is_taken_out_except_in_classes() {
        assert_eq!(strip_whitespace("a b\t[ c]\n\\ d"), "ab[ c]\\d");
    }
}
