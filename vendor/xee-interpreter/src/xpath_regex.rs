//! XmlCraft patch (#216): the regular expressions of `fn:matches`, `fn:replace`, `fn:tokenize` and `fn:analyze-string` run in time
//! linear in the input.
//!
//! The engine of upstream xee, `regexml`, backtracks: `matches('aaaaaaaaaaaaaaaaaaaaaaaaaaa!', '^(a+)+$')` ran for more than 15 s and
//! could not be stopped. A pattern is now translated by `xmlcraft-pattern` (the XML Schema regular expressions of the `pattern` facet,
//! with the XPath extensions and flags) and run by the automata of the `regex` crates, which never backtrack. Only a pattern with a
//! back-reference (`(a)\1`), which automata cannot have, with a count above `MAX_COUNT` (`a{2147483647}`), too large to build as
//! an automaton, or with a block name XML Schema does not list (`\p{IsEmoticons}`: XPath names the blocks of Unicode too, which
//! `regexml` knows) still goes to `regexml`, and it is refused before it runs on an input it could take too long on
//! ([`backtracking`]).

use xmlcraft_pattern::{Analyzed, ErrorKind, MatchPart, XPathRegex, XPathRegexError};

use crate::error;

/// The longest input a back-reference pattern with a nested unbounded repetition ([`crate::limits::nested_repetition`]) is run on:
/// `regexml` backtracks, and on such a pattern its time can double with every character of an input that does not match
/// (`^(\w+\s?)+$` takes seconds on 26 characters).
pub const MAX_NESTED_REPETITION_INPUT: usize = 16;

/// The most a back-reference pattern may cost on an input: `n^k` for an input of `n` characters and a pattern with `k` unbounded
/// repetitions (`*`, `+`, `{n,}`, and a count above `MAX_COUNT` taken as two), times the ways its optional and bounded ones can
/// match ([`choices`]): a backtracking engine can try them all. About ten seconds of `regexml`.
pub const MAX_BACKTRACKING_WORK: f64 = 1e9;

/// A compiled XPath regular expression.
#[derive(Debug)]
pub enum Compiled {
    /// Translated, run by automata (every pattern without a back-reference).
    Linear(XPathRegex),
    /// A pattern the translation leaves to `regexml` (see the module), guarded by [`backtracking`].
    Backtracking {
        pattern: String,
        /// For `fn:matches`: the pattern with its reluctant quantifiers made greedy. Reluctance chooses which match is found, not
        /// whether there is one, and `regexml` returns from the greedy pattern.
        finds: regexml::Regex,
        /// For the functions that give what matched: `None` for a pattern `regexml` may not return from ([`greedy_copy`]).
        extracts: Option<regexml::Regex>,
    },
}

impl Compiled {
    /// Compile `pattern` with `flags` (`FORX0001`, `FORX0002`).
    pub fn new(pattern: &str, flags: &str) -> error::Result<Self> {
        match XPathRegex::new(pattern, flags) {
            Ok(regex) => Ok(Self::Linear(regex)),
            // A back-reference has no translation; a count above `MAX_COUNT` (`a{2147483647}`) is valid but not built as an
            // automaton; a block XML Schema does not list is `regexml`'s to know (it refuses a name that is no block at all).
            Err(XPathRegexError::Pattern(e))
                if matches!(e.kind, ErrorKind::BackReference | ErrorKind::QuantifierTooLarge | ErrorKind::UnknownBlock(_)) =>
            {
                let (greedy, never_ends) = greedy_copy(pattern, flags.contains('x'));
                let finds = regexml::Regex::xpath(&greedy, flags)?;
                let extracts = if never_ends { None } else { Some(regexml::Regex::xpath(pattern, flags)?) };
                Ok(Self::Backtracking { pattern: pattern.to_owned(), finds, extracts })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// `fn:matches`.
    pub fn is_match(&self, input: &str) -> error::Result<bool> {
        match self {
            Self::Linear(regex) => Ok(regex.is_match(input)?),
            Self::Backtracking { pattern, finds, .. } => {
                backtracking(pattern, input)?;
                Ok(finds.is_match(input))
            }
        }
    }

    /// `fn:replace`.
    pub fn replace(&self, input: &str, replacement: &str) -> error::Result<String> {
        match self {
            Self::Linear(regex) => Ok(regex.replace(input, replacement)?),
            Self::Backtracking { pattern, extracts, .. } => {
                backtracking(pattern, input)?;
                Ok(returning(extracts)?.replace_all(input, replacement)?)
            }
        }
    }

    /// `fn:tokenize`.
    pub fn tokenize(&self, input: &str) -> error::Result<Vec<String>> {
        match self {
            Self::Linear(regex) => Ok(regex.tokenize(input)?),
            Self::Backtracking { pattern, extracts, .. } => {
                backtracking(pattern, input)?;
                Ok(returning(extracts)?.tokenize(input)?.collect())
            }
        }
    }

    /// `fn:analyze-string`.
    pub fn analyze(&self, input: &str) -> error::Result<Vec<Analyzed>> {
        match self {
            Self::Linear(regex) => Ok(regex.analyze(input)?),
            Self::Backtracking { pattern, extracts, .. } => {
                backtracking(pattern, input)?;
                Ok(returning(extracts)?
                    .analyze(input)?
                    .filter_map(|entry| match entry {
                        regexml::AnalyzeEntry::Match(parts) => Some(Analyzed::Match(match_parts(&parts))),
                        regexml::AnalyzeEntry::NonMatch(text) if text.is_empty() => None,
                        regexml::AnalyzeEntry::NonMatch(text) => Some(Analyzed::NonMatch(text)),
                    })
                    .collect())
            }
        }
    }
}

fn match_parts(entries: &[regexml::MatchEntry]) -> Vec<MatchPart> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            regexml::MatchEntry::String(text) if text.is_empty() => None,
            regexml::MatchEntry::String(text) => Some(MatchPart::Text(text.clone())),
            regexml::MatchEntry::Group { nr, value } => {
                Some(MatchPart::Group { number: u32::try_from(*nr).unwrap_or(u32::MAX), parts: match_parts(value) })
            }
        })
        .collect()
}

fn returning(extracts: &Option<regexml::Regex>) -> error::Result<&regexml::Regex> {
    extracts.as_ref().ok_or(error::Error::XPDY0130Reluctant)
}

/// `pattern` without the `?` that make its quantifiers reluctant, and whether one of those was on a group or a back-reference.
///
/// `regexml` (0.2) does not return from some such patterns, on a few characters of input: `(\d)\1+?`, `^(\d+){2,}?a\1$`. Every
/// pattern found to do so (by the hundred, among thousands made at random) had a reluctant quantifier on a group or a
/// back-reference, and none did once it was greedy. `extended` is the `x` flag: white space may then stand before the `?`.
fn greedy_copy(pattern: &str, extended: bool) -> (String, bool) {
    let mut greedy = String::with_capacity(pattern.len());
    let mut never_ends = false;
    let mut chars = pattern.chars().peekable();
    // Whether the atom just read is a group or a back-reference, and whether a quantifier has just been read.
    let mut group = false;
    let mut quantified: Option<bool> = None;
    let mut class_depth = 0usize;
    while let Some(c) = chars.next() {
        if extended && class_depth == 0 && c.is_whitespace() {
            greedy.push(c);
            continue;
        }
        if let Some(on_group) = quantified.take() {
            if c == '?' {
                never_ends |= on_group;
                continue;
            }
        }
        greedy.push(c);
        let atom = std::mem::replace(&mut group, false);
        match c {
            '\\' => {
                let Some(escaped) = chars.next() else { break };
                greedy.push(escaped);
                if escaped.is_ascii_digit() {
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        greedy.push(digit);
                    }
                    group = class_depth == 0;
                } else if matches!(escaped, 'p' | 'P') {
                    // The braces of `\p{…}` name a set of characters; they are no quantifier.
                    for n in chars.by_ref() {
                        greedy.push(n);
                        if n == '}' {
                            break;
                        }
                    }
                }
            }
            '[' => class_depth = class_depth.saturating_add(1),
            ']' => class_depth = class_depth.saturating_sub(1),
            _ if class_depth > 0 => {}
            // The `?` of `(?:` is no quantifier.
            '(' => {
                if let Some(question) = chars.next_if_eq(&'?') {
                    greedy.push(question);
                }
            }
            ')' => group = true,
            '{' => {
                for n in chars.by_ref() {
                    greedy.push(n);
                    if n == '}' {
                        break;
                    }
                }
                quantified = Some(atom);
            }
            '*' | '+' | '?' => quantified = Some(atom),
            _ => {}
        }
    }
    (greedy, never_ends)
}

/// Refuse to run a back-reference pattern on an input it could backtrack on for too long (XPDY0130): one that repeats a group holding
/// an unbounded repetition on more than [`MAX_NESTED_REPETITION_INPUT`] characters, and any whose cost (above) is over
/// [`MAX_BACKTRACKING_WORK`].
pub fn backtracking(pattern: &str, input: &str) -> error::Result<()> {
    let chars = input.chars().count();
    if chars > MAX_NESTED_REPETITION_INPUT && crate::limits::nested_repetition(pattern) {
        return Err(error::Error::XPDY0130Regex);
    }
    let (unbounded, bounded) = choices(pattern);
    // Saturates to infinity for large values, never NaN: the factors are non-negative and the second one finite.
    let work = (chars as f64).powi(i32::try_from(unbounded).unwrap_or(i32::MAX)) * bounded;
    if work > MAX_BACKTRACKING_WORK {
        return Err(error::Error::XPDY0130Regex);
    }
    Ok(())
}

/// What a backtracking engine may have to choose between: the number of unbounded quantifiers (`*`, `+`, `{n,}`), and the product
/// of the ways each optional or bounded one can match (`a?` two, `{2,5}` four), both outside character classes.
fn choices(pattern: &str) -> (u32, f64) {
    let mut unbounded = 0u32;
    let mut bounded = 1.0f64;
    let mut chars = pattern.chars().peekable();
    let mut class_depth = 0usize;
    // Whether the character before opened a group (`(?:`) or ended a quantifier (`*?` is reluctant): that `?` is not a choice.
    let mut not_optional = false;
    while let Some(c) = chars.next() {
        let previous = std::mem::replace(&mut not_optional, false);
        match c {
            '\\' => {
                // The braces of `\p{…}` name a set of characters; they are no quantifier.
                if matches!(chars.next(), Some('p' | 'P')) {
                    for n in chars.by_ref() {
                        if n == '}' {
                            break;
                        }
                    }
                }
            }
            '[' => class_depth = class_depth.saturating_add(1),
            ']' => class_depth = class_depth.saturating_sub(1),
            _ if class_depth > 0 => {}
            '(' => not_optional = true,
            '?' if !previous => {
                bounded *= 2.0;
                not_optional = true;
            }
            '*' | '+' => {
                unbounded = unbounded.saturating_add(1);
                not_optional = true;
            }
            '{' => {
                let mut body = String::new();
                for n in chars.by_ref() {
                    if n == '}' {
                        break;
                    }
                    body.push(n);
                }
                not_optional = true;
                let count = |n: &str| n.trim().parse::<u32>().ok().filter(|n| *n <= xmlcraft_pattern::MAX_COUNT);
                let (low, high) = body.split_once(',').unwrap_or((&body, &body));
                if high.trim().is_empty() {
                    unbounded = unbounded.saturating_add(1);
                } else {
                    match (count(low), count(high)) {
                        (Some(low), Some(high)) => bounded *= f64::from(high.saturating_sub(low)) + 1.0,
                        // A count too large for the automata: the backtracking engine can take the input length times it.
                        _ => unbounded = unbounded.saturating_add(2),
                    }
                }
            }
            _ => {}
        }
        // (Kept finite: an infinity times the zero of an empty input would be NaN.)
        bounded = bounded.min(1e18);
    }
    (unbounded, bounded)
}

impl From<XPathRegexError> for error::Error {
    fn from(e: XPathRegexError) -> Self {
        match e {
            XPathRegexError::Flags(_) => error::Error::FORX0001,
            // Valid, but its automaton would need more memory than a pattern may use: a limit, not an invalid pattern.
            XPathRegexError::Pattern(e) if e.kind == ErrorKind::TooComplex => error::Error::XPDY0130Regex,
            XPathRegexError::Pattern(_) => error::Error::FORX0002,
            XPathRegexError::MatchesEmpty => error::Error::FORX0003,
            XPathRegexError::Replacement(_) => error::Error::FORX0004,
            XPathRegexError::TooMuchWork => error::Error::XPDY0130Regex,
        }
    }
}

