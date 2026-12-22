//! Colouring of the compact syntax, a line at a time. It reads what it can of any text: it has no errors.

use std::ops::Range;

use xmlcraft_datatypes::{is_name_char, is_name_start_char};
use xmlcraft_syntax::HighlightClass;

/// What a line starts in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineMode {
    #[default]
    Normal,
    /// A string between three of this quote.
    Long(char),
}

const KEYWORDS: &[&str] = &[
    "attribute",
    "default",
    "datatypes",
    "div",
    "element",
    "empty",
    "external",
    "grammar",
    "include",
    "inherit",
    "list",
    "mixed",
    "namespace",
    "notAllowed",
    "parent",
    "start",
    "string",
    "text",
    "token",
];

/// The coloured parts of `line` (without its line break), which starts in `mode`, and the mode the next line starts in.
pub fn highlight_line(line: &str, mode: LineMode) -> (Vec<(Range<usize>, HighlightClass)>, LineMode) {
    let mut spans = Vec::new();
    let mut at = 0;
    if let LineMode::Long(quote) = mode {
        let end = long_end(line, 0, quote);
        spans.push((0..end.unwrap_or(line.len()), HighlightClass::Literal));
        match end {
            Some(end) => at = end,
            None => return (spans, mode),
        }
    }
    // The last name was `element` or `attribute`: the next is its name.
    let mut naming = None;
    while let Some(rest) = line.get(at..).filter(|r| !r.is_empty()) {
        let Some(c) = rest.chars().next() else { break };
        if c == '#' {
            spans.push((at..line.len(), HighlightClass::Comment));
            break;
        }
        if c == '"' || c == '\'' {
            let triple: String = std::iter::repeat_n(c, 3).collect();
            if rest.starts_with(&triple) {
                let end = long_end(line, at + 3, c);
                spans.push((at..end.unwrap_or(line.len()), HighlightClass::Literal));
                match end {
                    Some(end) => at = end,
                    None => return (spans, LineMode::Long(c)),
                }
            } else {
                let end = rest.get(1..).and_then(|r| r.find(c)).map_or(line.len(), |i| at + i + 2);
                spans.push((at..end, HighlightClass::Literal));
                at = end;
            }
            naming = None;
            continue;
        }
        if is_name_start_char(c) || c == '\\' {
            let length = rest.char_indices().skip(1).find(|(_, c)| !(is_name_char(*c) || *c == '*')).map_or(rest.len(), |(i, _)| i);
            let word = rest.get(..length).unwrap_or_default();
            let after = rest.get(length..).unwrap_or_default().trim_start();
            let class = if let Some(class) = naming.take() {
                Some(class)
            } else if KEYWORDS.contains(&word) {
                naming = match word {
                    "element" => Some(HighlightClass::ElementName),
                    "attribute" => Some(HighlightClass::AttributeName),
                    _ => None,
                };
                Some(HighlightClass::Declaration)
            } else if after.starts_with('=') || after.starts_with("|=") || after.starts_with("&=") {
                Some(HighlightClass::ElementName)
            } else if word.contains(':') {
                Some(HighlightClass::AttributeValue)
            } else {
                Some(HighlightClass::Reference)
            };
            if let Some(class) = class {
                spans.push((at..at + length, class));
            }
            at += length;
            continue;
        }
        if !c.is_whitespace() {
            naming = None;
            spans.push((at..at + c.len_utf8(), HighlightClass::Punctuation));
        }
        at += c.len_utf8();
    }
    (spans, LineMode::Normal)
}

/// The end of the three quotes that close a long string that goes on at `from`.
fn long_end(line: &str, from: usize, quote: char) -> Option<usize> {
    let triple: String = std::iter::repeat_n(quote, 3).collect();
    line.get(from..).and_then(|r| r.find(&triple)).map(|i| from + i + 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use HighlightClass::*;

    fn coloured(line: &str, mode: LineMode) -> (Vec<(&str, HighlightClass)>, LineMode) {
        let (spans, next) = highlight_line(line, mode);
        (spans.into_iter().map(|(r, c)| (&line[r], c)).collect(), next)
    }

    #[test]
    fn keywords_names_strings_and_comments_are_told_apart() {
        let (spans, next) = coloured("a = element b { xsd:int \"é\" } # c", LineMode::Normal);
        assert_eq!(
            spans,
            [
                ("a", ElementName),
                ("=", Punctuation),
                ("element", Declaration),
                ("b", ElementName),
                ("{", Punctuation),
                ("xsd:int", AttributeValue),
                ("\"é\"", Literal),
                ("}", Punctuation),
                ("# c", Comment),
            ]
        );
        assert_eq!(next, LineMode::Normal);
    }

    #[test]
    fn a_long_string_runs_over_lines() {
        let (_, next) = coloured("x \"\"\"one", LineMode::Normal);
        assert_eq!(next, LineMode::Long('"'));
        assert_eq!(coloured("two", next), (vec![("two", Literal)], next));
        assert_eq!(coloured("\"\"\" y", next).1, LineMode::Normal);
        // Nothing in odd text breaks it.
        for line in ["\"", "'''", "\\", "é\\é::*", "#", "\\x{41}"] {
            for mode in [LineMode::Normal, LineMode::Long('\'')] {
                highlight_line(line, mode);
            }
        }
    }
}
