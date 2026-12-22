//! XmlCraft patch (#216): the regular expressions of `fn:matches`, `fn:replace`, `fn:tokenize` and `fn:analyze-string` end.
//!
//! The engine of upstream xee, `regexml`, backtracks: `matches('aaaaaaaaaaaaaaaaaaaaaaaaaaa!', '^(a+)+$')` ran for more than 15 s and
//! could not be stopped. It also never returns from some patterns (`(\d)\1+?` on four characters), and gets others wrong
//! (`^(\d\d)+a\1$` does not match `22a22`). A pattern is now read by `xmlcraft-pattern` (the XML Schema regular expressions of the
//! `pattern` facet, with the XPath extensions and flags) and run by the automata of the `regex` crates, which never backtrack, or,
//! with a back-reference or a count no automaton holds, by its own backtracking over the same tree, which gives up after a number of
//! steps. Only a pattern with a block name XML Schema does not list (`\p{IsEmoticons}`: XPath names the blocks of Unicode too, which
//! `regexml` knows) still goes to `regexml`; it is refused if it is of a kind `regexml` cannot be trusted with
//! ([`beyond_regexml`]), and before it runs on an input it could take too long on ([`backtracking`]).

use xmlcraft_pattern::{Analyzed, ErrorKind, MatchPart, XPathRegex, XPathRegexError};

use crate::error;

/// The longest input a `regexml` pattern with a nested unbounded repetition ([`crate::limits::nested_repetition`]) is run on:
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
    /// Read and run by `xmlcraft-pattern`.
    Own(XPathRegex),
    /// A pattern with a block XML Schema does not list, left to `regexml` and guarded by [`backtracking`].
    Regexml(regexml::Regex, String),
}

impl Compiled {
    /// Compile `pattern` with `flags` (`FORX0001`, `FORX0002`).
    pub fn new(pattern: &str, flags: &str) -> error::Result<Self> {
        match XPathRegex::new(pattern, flags) {
            Ok(regex) => Ok(Self::Own(regex)),
            // A block XML Schema does not list is `regexml`'s to know (it refuses a name that is no block at all).
            Err(XPathRegexError::Pattern(e)) if matches!(e.kind, ErrorKind::UnknownBlock(_)) => {
                if beyond_regexml(pattern) {
                    return Err(error::Error::XPDY0130Regex);
                }
                Ok(Self::Regexml(regexml::Regex::xpath(pattern, flags)?, pattern.to_owned()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// `fn:matches`.
    pub fn is_match(&self, input: &str) -> error::Result<bool> {
        match self {
            Self::Own(regex) => Ok(regex.is_match(input)?),
            Self::Regexml(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.is_match(input))
            }
        }
    }

    /// `fn:replace`.
    pub fn replace(&self, input: &str, replacement: &str) -> error::Result<String> {
        match self {
            Self::Own(regex) => Ok(regex.replace(input, replacement)?),
            Self::Regexml(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.replace_all(input, replacement)?)
            }
        }
    }

    /// `fn:tokenize`.
    pub fn tokenize(&self, input: &str) -> error::Result<Vec<String>> {
        match self {
            Self::Own(regex) => Ok(regex.tokenize(input)?),
            Self::Regexml(regex, pattern) => {
                backtracking(pattern, input)?;
                Ok(regex.tokenize(input)?.collect())
            }
        }
    }

    /// `fn:analyze-string`.
    pub fn analyze(&self, input: &str) -> error::Result<Vec<Analyzed>> {
        match self {
            Self::Own(regex) => Ok(regex.analyze(input)?),
            Self::Regexml(regex, pattern) => {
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

/// Whether `regexml` cannot be trusted with `pattern`: it has a back-reference (which `regexml` gets wrong after a repeated group),
/// or a reluctant quantifier on a group (from which it may never return). White space is skipped, as the `x` flag does.
fn beyond_regexml(pattern: &str) -> bool {
    let mut chars = pattern.chars().filter(|c| !c.is_whitespace()).peekable();
    let mut class_depth = 0usize;
    let mut after_group = false;
    while let Some(c) = chars.next() {
        let group = std::mem::replace(&mut after_group, false);
        match c {
            '\\' => {
                if chars.next().is_some_and(|escaped| escaped.is_ascii_digit()) {
                    return true;
                }
            }
            '[' => class_depth = class_depth.saturating_add(1),
            ']' => class_depth = class_depth.saturating_sub(1),
            _ if class_depth > 0 => {}
            ')' => after_group = true,
            '*' | '+' | '?' if group => {
                if chars.next_if_eq(&'?').is_some() {
                    return true;
                }
            }
            '{' if group => {
                chars.by_ref().find(|n| *n == '}');
                if chars.next_if_eq(&'?').is_some() {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Refuse to run a `regexml` pattern on an input it could backtrack on for too long (XPDY0130): one that repeats a group holding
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

