//! XmlCraft patch (#216): the regular expressions of `fn:matches`, `fn:replace`, `fn:tokenize` and `fn:analyze-string` run in time
//! linear in the input.
//!
//! The engine of upstream xee, `regexml`, backtracks: `matches('aaaaaaaaaaaaaaaaaaaaaaaaaaa!', '^(a+)+$')` ran for more than 15 s and
//! could not be stopped. A pattern is now translated by `xmlcraft-pattern` (the XML Schema regular expressions of the `pattern` facet,
//! with the XPath extensions and flags) and run by the automata of the `regex` crates, which never backtrack. Only a pattern with a
//! back-reference (`(a)\1`), which automata cannot have, or with a count above `MAX_COUNT` (`a{2147483647}`), too large to build as
//! an automaton, still goes to `regexml`, and it is refused before it runs on an input it could take too long on ([`backtracking`]).

use xmlcraft_pattern::{Analyzed, ErrorKind, MatchPart, XPathRegex, XPathRegexError};

use crate::error;

/// The longest input a back-reference pattern with a nested unbounded repetition ([`crate::limits::nested_repetition`]) is run on:
/// `regexml` backtracks, and on such a pattern its time can double with every character of an input that does not match
/// (`^(\w+\s?)+$` takes seconds on 26 characters).
pub const MAX_NESTED_REPETITION_INPUT: usize = 16;

/// The most a back-reference pattern may cost on an input, as `n^k` for an input of `n` characters and a pattern with `k` unbounded
/// repetitions (`*`, `+`, `{n,}`, and a count above `MAX_COUNT` taken as two): a backtracking engine can try every way of dividing the
/// input among them. About ten seconds of `regexml`.
pub const MAX_BACKTRACKING_WORK: f64 = 1e9;

/// A compiled XPath regular expression.
#[derive(Debug)]
pub enum Compiled {
    /// Translated, run by automata (every pattern without a back-reference).
    Linear(XPathRegex),
    /// A pattern with a back-reference or a count above `MAX_COUNT`, run by `regexml` (guarded by [`backtracking`]).
    Backtracking(regexml::Regex, String),
}

impl Compiled {
    /// Compile `pattern` with `flags` (`FORX0001`, `FORX0002`).
    pub fn new(pattern: &str, flags: &str) -> error::Result<Self> {
        match XPathRegex::new(pattern, flags) {
            Ok(regex) => Ok(Self::Linear(regex)),
            // A back-reference has no translation; a count above `MAX_COUNT` (`a{2147483647}`) is valid but not built as an automaton.
            Err(XPathRegexError::Pattern(e)) if matches!(e.kind, ErrorKind::BackReference | ErrorKind::QuantifierTooLarge) => {
                Ok(Self::Backtracking(regexml::Regex::xpath(pattern, flags)?, pattern.to_owned()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// `fn:matches`.
    pub fn is_match(&self, input: &str) -> error::Result<bool> {
        match self {
            Self::Linear(regex) => Ok(regex.is_match(input)?),
            Self::Backtracking(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.is_match(input))
            }
        }
    }

    /// `fn:replace`.
    pub fn replace(&self, input: &str, replacement: &str) -> error::Result<String> {
        match self {
            Self::Linear(regex) => Ok(regex.replace(input, replacement)?),
            Self::Backtracking(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.replace_all(input, replacement)?)
            }
        }
    }

    /// `fn:tokenize`.
    pub fn tokenize(&self, input: &str) -> error::Result<Vec<String>> {
        match self {
            Self::Linear(regex) => Ok(regex.tokenize(input)?),
            Self::Backtracking(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.tokenize(input)?.collect())
            }
        }
    }

    /// `fn:analyze-string`.
    pub fn analyze(&self, input: &str) -> error::Result<Vec<Analyzed>> {
        match self {
            Self::Linear(regex) => Ok(regex.analyze(input)?),
            Self::Backtracking(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex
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

/// Refuse to run a back-reference pattern on an input it could backtrack on for too long (XPDY0130): one that repeats a group holding
/// an unbounded repetition on more than [`MAX_NESTED_REPETITION_INPUT`] characters, and any whose `n^k` (above) is over
/// [`MAX_BACKTRACKING_WORK`].
pub fn backtracking(pattern: &str, input: &str) -> error::Result<()> {
    let chars = input.chars().count();
    if chars > MAX_NESTED_REPETITION_INPUT && crate::limits::nested_repetition(pattern) {
        return Err(error::Error::XPDY0130Regex);
    }
    let repetitions = unbounded_repetitions(pattern);
    // Saturates to infinity for large values, never NaN: both operands are finite and non-negative.
    let work = (chars as f64).powi(i32::try_from(repetitions).unwrap_or(i32::MAX));
    if work > MAX_BACKTRACKING_WORK {
        return Err(error::Error::XPDY0130Regex);
    }
    Ok(())
}

/// The number of unbounded quantifiers (`*`, `+`, `{n,}`) of `pattern` outside character classes.
fn unbounded_repetitions(pattern: &str) -> u32 {
    let mut count = 0u32;
    let mut chars = pattern.chars().peekable();
    let mut class_depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' => class_depth = class_depth.saturating_add(1),
            ']' => class_depth = class_depth.saturating_sub(1),
            '*' | '+' if class_depth == 0 => count = count.saturating_add(1),
            '{' if class_depth == 0 => {
                let mut body = String::new();
                for n in chars.by_ref() {
                    if n == '}' {
                        break;
                    }
                    body.push(n);
                }
                if body.trim_end().ends_with(',') {
                    count = count.saturating_add(1);
                } else if body.split(',').any(|n| n.trim().parse::<u64>().ok().is_none_or(|n| n > u64::from(xmlcraft_pattern::MAX_COUNT))) {
                    // A count too large for the automata: the backtracking engine can take the input length times it.
                    count = count.saturating_add(2);
                }
            }
            _ => {}
        }
    }
    count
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

