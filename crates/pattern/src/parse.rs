//! The syntax of XML Schema regular expressions (XML Schema Part 2, appendix F), read into a tree, and the extensions XPath makes to
//! it (XPath and XQuery Functions and Operators 3.1, §5.6.1).
//!
//! What differs from the regular expressions most programmers know: the whole value must match (there are no anchors, and `^` and `$`
//! are ordinary characters), there is no way to ask for a lazy repetition, a group, a look-around or a back reference, `.` stands for
//! anything but a line end, a class can have another class taken out of it (`[a-z-[aeiou]]`), `\p{IsBlock}` names a Unicode block, and
//! `\i`, `\c` (and `\I`, `\C`) are the characters XML names are made of.
//!
//! The XPath dialect adds the anchors `^` and `$`, reluctant quantifiers (`*?`, `+?`, `??`, `{n,m}?`), capturing groups and
//! non-capturing ones (`(?:…)`), back-references (`\1`), counts higher than [`MAX_COUNT`] (which only backtracking can run), the
//! escape `\$`, and the flags (`s`, `m`, `i`; `x` and `q` are applied before the parser runs, in `crate::xpath`).

use regex_syntax::hir::{ClassUnicode, Look};

use crate::classes::{add_range, block_set, case_variants, category, from_ranges, multi_char, negated, single};
use crate::error::{ErrorKind, PatternError};
use crate::{MAX_COUNT, MAX_DEPTH, MAX_PATTERN_CHARS};

/// A parsed pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Node {
    /// Matches the empty string.
    Empty,
    /// One character out of the set (a literal character is a set of one).
    Class(ClassUnicode),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        /// `false` for a reluctant quantifier (XPath only).
        greedy: bool,
    },
    /// A capturing group, numbered from 1 by its opening parenthesis (XPath only).
    Group {
        index: u32,
        node: Box<Node>,
    },
    /// `^` or `$` (XPath only).
    Look(Look),
    /// The text a group matched, again (XPath only).
    BackReference(u32),
}

/// Which language a pattern is read in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dialect {
    /// The XPath extensions (anchors, reluctant quantifiers, groups, back-references, `\$`).
    pub xpath: bool,
    /// The `i` flag: a character, and a range in a class, also stand for their case variants.
    pub case_insensitive: bool,
    /// The `s` flag: `.` is any character.
    pub dot_all: bool,
    /// The `m` flag: `^` and `$` are the start and end of a line.
    pub multi_line: bool,
}

/// What reading a pattern gives besides the tree.
pub(crate) struct Parsed {
    pub node: Node,
    /// The number of capturing groups.
    pub groups: u32,
}

/// Read `pattern`.
pub(crate) fn parse(pattern: &str) -> Result<Node, PatternError> {
    parse_dialect(pattern, Dialect::default()).map(|parsed| parsed.node)
}

/// Read `pattern` in `dialect`.
pub(crate) fn parse_dialect(pattern: &str, dialect: Dialect) -> Result<Parsed, PatternError> {
    let chars: Vec<char> = pattern.chars().take(MAX_PATTERN_CHARS + 1).collect();
    if chars.len() > MAX_PATTERN_CHARS {
        return Err(PatternError::new(MAX_PATTERN_CHARS, ErrorKind::TooLong));
    }
    let mut parser = Parser { chars, pos: 0, dialect, groups: 0, open_groups: Vec::new() };
    let node = parser.alternation(0)?;
    match parser.peek() {
        None => Ok(Parsed { node, groups: parser.groups }),
        Some(_) => Err(PatternError::new(parser.pos, ErrorKind::UnbalancedClose)),
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    dialect: Dialect,
    /// The capturing groups opened so far, and those of them that are not yet closed.
    groups: u32,
    open_groups: Vec<u32>,
}

/// One thing in a character class: a character (that can start a range) or a set.
enum Item {
    Char(char),
    Set(ClassUnicode),
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos.saturating_add(ahead)).copied()
    }

    fn error<T>(&self, position: usize, kind: ErrorKind) -> Result<T, PatternError> {
        Err(PatternError::new(position, kind))
    }

    /// The set a literal character stands for: itself, and with the `i` flag its case variants.
    fn literal(&self, c: char) -> ClassUnicode {
        let set = single(c);
        if self.dialect.case_insensitive { case_variants(&set) } else { set }
    }

    /// `branch ('|' branch)*`
    fn alternation(&mut self, depth: usize) -> Result<Node, PatternError> {
        let mut branches = vec![self.branch(depth)?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.branch(depth)?);
        }
        Ok(if branches.len() == 1 { branches.remove(0) } else { Node::Alt(branches) })
    }

    /// `piece*`
    fn branch(&mut self, depth: usize) -> Result<Node, PatternError> {
        let mut pieces = Vec::new();
        while !matches!(self.peek(), None | Some('|' | ')')) {
            pieces.push(self.piece(depth)?);
        }
        Ok(match pieces.len() {
            0 => Node::Empty,
            1 => pieces.remove(0),
            _ => Node::Concat(pieces),
        })
    }

    /// `atom quantifier?`
    fn piece(&mut self, depth: usize) -> Result<Node, PatternError> {
        let atom = self.atom(depth)?;
        let Some((min, max)) = self.quantifier()? else { return Ok(atom) };
        let mut greedy = true;
        if self.dialect.xpath && self.peek() == Some('?') {
            self.pos += 1;
            greedy = false;
        }
        if matches!(self.peek(), Some('?' | '*' | '+' | '{')) {
            return self.error(self.pos, ErrorKind::DoubleQuantifier);
        }
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy })
    }

    fn atom(&mut self, depth: usize) -> Result<Node, PatternError> {
        let start = self.pos;
        let Some(c) = self.peek() else { return self.error(start, ErrorKind::UnclosedGroup) };
        self.pos += 1;
        match c {
            '(' => {
                if depth + 1 > MAX_DEPTH {
                    return self.error(start, ErrorKind::TooDeep);
                }
                let capture = if self.dialect.xpath && self.peek() == Some('?') {
                    if self.peek_at(1) != Some(':') {
                        return self.error(self.pos, ErrorKind::NothingToRepeat('?'));
                    }
                    self.pos += 2;
                    None
                } else if self.dialect.xpath {
                    self.groups = self.groups.saturating_add(1);
                    Some(self.groups)
                } else {
                    None
                };
                self.open_groups.extend(capture);
                let inner = self.alternation(depth + 1)?;
                if self.peek() != Some(')') {
                    return self.error(start, ErrorKind::UnclosedGroup);
                }
                self.pos += 1;
                if capture.is_some() {
                    self.open_groups.pop();
                }
                Ok(match capture {
                    Some(index) => Node::Group { index, node: Box::new(inner) },
                    None => inner,
                })
            }
            '[' => Ok(Node::Class(self.class(depth + 1, start)?)),
            '.' if self.dialect.dot_all => Ok(Node::Class(from_ranges(&[(0, 0x10FFFF)]))),
            '.' => Ok(Node::Class(negated(&from_ranges(&[(0x0A, 0x0A), (0x0D, 0x0D)])))),
            '^' if self.dialect.xpath => Ok(Node::Look(if self.dialect.multi_line { Look::StartLF } else { Look::Start })),
            '$' if self.dialect.xpath => Ok(Node::Look(if self.dialect.multi_line { Look::EndLF } else { Look::End })),
            '\\' if self.dialect.xpath && self.peek().is_some_and(|d| d.is_ascii_digit() && d != '0') => self.back_reference(start),
            '\\' => Ok(Node::Class(match self.escape(start)? {
                Item::Char(c) => self.literal(c),
                Item::Set(set) => set,
            })),
            '?' | '*' | '+' => self.error(start, ErrorKind::NothingToRepeat(c)),
            '{' | '}' | ']' => self.error(start, ErrorKind::NeedsEscape(c)),
            other => Ok(Node::Class(self.literal(other))),
        }
    }

    /// The group a back-reference names, after the `\` at `start`: the first digit, and more of them while a group of that number
    /// has been opened. The group has to have closed (Functions and Operators 3.1, §5.6.1).
    fn back_reference(&mut self, start: usize) -> Result<Node, PatternError> {
        let mut group = 0u32;
        while let Some(digit) = self.peek().and_then(|d| d.to_digit(10)) {
            let longer = group.saturating_mul(10).saturating_add(digit);
            if group > 0 && longer > self.groups {
                break;
            }
            group = longer;
            self.pos += 1;
        }
        if group > self.groups || self.open_groups.contains(&group) {
            return self.error(start, ErrorKind::BackReference);
        }
        Ok(Node::BackReference(group))
    }

    /// `?`, `*`, `+`, `{n}`, `{n,}` or `{n,m}`, if there is one.
    fn quantifier(&mut self) -> Result<Option<(u32, Option<u32>)>, PatternError> {
        let start = self.pos;
        let counts = match self.peek() {
            Some('?') => (0, Some(1)),
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('{') => {
                self.pos += 1;
                let min = self.count(start)?;
                let max = if self.peek() == Some(',') {
                    self.pos += 1;
                    if self.peek() == Some('}') { None } else { Some(self.count(start)?) }
                } else {
                    Some(min)
                };
                if self.peek() != Some('}') {
                    return self.error(start, ErrorKind::BadQuantifier);
                }
                if max.is_some_and(|m| m < min) {
                    return self.error(start, ErrorKind::QuantifierRange);
                }
                (min, max)
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(counts))
    }

    /// Decimal digits, at least one.
    fn count(&mut self, start: usize) -> Result<u32, PatternError> {
        let mut value: u32 = 0;
        let mut any = false;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            any = true;
            value = value.saturating_mul(10).saturating_add(digit);
            // XPath's larger counts are run by backtracking; the pattern facet's are refused.
            if value > MAX_COUNT && !self.dialect.xpath {
                return self.error(start, ErrorKind::QuantifierTooLarge);
            }
            self.pos += 1;
        }
        if any { Ok(value) } else { self.error(start, ErrorKind::BadQuantifier) }
    }

    /// After a `\`: a single-character escape, or a set.
    fn escape(&mut self, start: usize) -> Result<Item, PatternError> {
        let Some(c) = self.peek() else { return self.error(start, ErrorKind::TrailingBackslash) };
        self.pos += 1;
        match c {
            'n' => Ok(Item::Char('\n')),
            'r' => Ok(Item::Char('\r')),
            't' => Ok(Item::Char('\t')),
            '\\' | '|' | '.' | '?' | '*' | '+' | '(' | ')' | '{' | '}' | '-' | '[' | ']' | '^' => Ok(Item::Char(c)),
            '$' if self.dialect.xpath => Ok(Item::Char(c)),
            's' | 'S' | 'i' | 'I' | 'c' | 'C' | 'd' | 'D' | 'w' | 'W' => match multi_char(c) {
                Some(set) => Ok(Item::Set(set)),
                None => self.error(start, ErrorKind::UnknownEscape(c)),
            },
            'p' | 'P' => {
                if self.peek() != Some('{') {
                    return self.error(start, ErrorKind::BadProperty);
                }
                self.pos += 1;
                let from = self.pos;
                while self.peek().is_some_and(|c| c != '}') {
                    self.pos += 1;
                }
                if self.peek() != Some('}') || self.pos == from {
                    return self.error(start, ErrorKind::BadProperty);
                }
                let name: String = self.chars.get(from..self.pos).unwrap_or_default().iter().collect();
                self.pos += 1;
                let set = if name.starts_with("Is") {
                    block_set(&name).ok_or_else(|| PatternError::new(start, ErrorKind::UnknownBlock(name.clone())))?
                } else {
                    category(&name).ok_or_else(|| PatternError::new(start, ErrorKind::UnknownCategory(name.clone())))?
                };
                Ok(Item::Set(if c == 'P' { negated(&set) } else { set }))
            }
            other => self.error(start, ErrorKind::UnknownEscape(other)),
        }
    }

    /// The inside of `[…]`, after the `[` at `start`, through the closing `]`.
    fn class(&mut self, depth: usize, start: usize) -> Result<ClassUnicode, PatternError> {
        if depth > MAX_DEPTH {
            return self.error(start, ErrorKind::TooDeep);
        }
        let negate = self.peek() == Some('^');
        if negate {
            self.pos += 1;
        }
        // With the `i` flag the characters and ranges stand for their case variants too; the sets (`\p{Lu}`, `\d`) do not.
        let mut set = ClassUnicode::empty();
        let mut chars = ClassUnicode::empty();
        let mut first = true;
        loop {
            let at = self.pos;
            let Some(c) = self.peek() else { return self.error(start, ErrorKind::UnclosedClass) };
            match c {
                ']' => {
                    if first {
                        return self.error(start, ErrorKind::EmptyClass);
                    }
                    self.pos += 1;
                    break;
                }
                '[' => return self.error(at, ErrorKind::NeedsEscape('[')),
                '-' if self.peek_at(1) == Some('[') && !first => {
                    // `-[…]` takes a class out of this one, and ends it.
                    self.pos += 2;
                    let sub = self.class(depth + 1, at + 1)?;
                    let set = self.finish_class(set, &chars);
                    let mut base = if negate { negated(&set) } else { set };
                    base.difference(&sub);
                    if self.peek() != Some(']') {
                        return self.error(self.pos, ErrorKind::SubtractionNotLast);
                    }
                    self.pos += 1;
                    return Ok(base);
                }
                '-' if first || self.peek_at(1) == Some(']') => {
                    self.pos += 1;
                    add_range(&mut chars, '-' as u32, '-' as u32);
                }
                '-' if self.peek_at(1).is_none() => return self.error(start, ErrorKind::UnclosedClass),
                '-' => return self.error(at, ErrorKind::BadRange),
                _ => {
                    let item = self.class_item(at)?;
                    match item {
                        Item::Set(more) => {
                            if self.peek() == Some('-') && !matches!(self.peek_at(1), Some(']' | '[')) {
                                return self.error(self.pos, ErrorKind::BadRange);
                            }
                            set.union(&more);
                        }
                        Item::Char(lo) => {
                            if self.peek() == Some('-') && !matches!(self.peek_at(1), Some(']' | '[') | None) {
                                let dash = self.pos;
                                self.pos += 1;
                                let end = self.pos;
                                let hi = match self.peek() {
                                    Some('-' | '[' | ']') | None => return self.error(dash, ErrorKind::BadRange),
                                    Some(_) => match self.class_item(end)? {
                                        Item::Char(hi) => hi,
                                        Item::Set(_) => return self.error(dash, ErrorKind::BadRange),
                                    },
                                };
                                if hi < lo {
                                    return self.error(dash, ErrorKind::BadRange);
                                }
                                add_range(&mut chars, lo as u32, hi as u32);
                            } else {
                                add_range(&mut chars, lo as u32, lo as u32);
                            }
                        }
                    }
                }
            }
            first = false;
        }
        let set = self.finish_class(set, &chars);
        Ok(if negate { negated(&set) } else { set })
    }

    /// The sets of a class joined with its characters and ranges (and their case variants with the `i` flag).
    fn finish_class(&self, mut set: ClassUnicode, chars: &ClassUnicode) -> ClassUnicode {
        if self.dialect.case_insensitive {
            set.union(&case_variants(chars));
        } else {
            set.union(chars);
        }
        set
    }

    /// One character or escape inside a class.
    fn class_item(&mut self, at: usize) -> Result<Item, PatternError> {
        let Some(c) = self.peek() else { return self.error(at, ErrorKind::UnclosedClass) };
        self.pos += 1;
        if c == '\\' { self.escape(at) } else { Ok(Item::Char(c)) }
    }
}
