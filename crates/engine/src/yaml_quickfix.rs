//! Quick fixes for the problems the YAML reader reports, where one edit is clearly what was meant: a byte-order mark inside the text,
//! a backslash that starts no escape in a double-quoted string, a quoted string left open on the last line, and a key repeated with
//! the same value. Every other problem (a wrong indentation, a tab, a missing `-`, `a: b: c`, an unknown alias, a repeated key with
//! another value, a value nested too deeply or that aliases make too large) has more than one possible meaning, and no fix.

use std::ops::Range;

use xmlcraft_syntax::{Code, Diagnostic};
use xmlcraft_text::Edit;
use xmlcraft_yaml_syntax::{NodeKind, tree};

use crate::quickfix::QuickFix;

const BOM: &str = "\u{FEFF}";

pub(crate) fn fixes(text: &str, diagnostic: &Diagnostic) -> Vec<QuickFix> {
    let span = &diagnostic.span;
    let message = diagnostic.args.first().map(String::as_str).unwrap_or_default();
    let mut fixes = Vec::new();
    match diagnostic.code {
        Code::YamlSyntax if message.contains("byte order mark") => {
            if let Some(at) = text.get(span.start..).and_then(|rest| rest.find(BOM)).map(|i| span.start + i) {
                fixes.push(QuickFix {
                    title: "Remove the byte-order mark".to_owned(),
                    edits: vec![Edit::delete(at..at + BOM.len())],
                    caret: Some(at),
                });
            }
        }
        Code::YamlSyntax if message.contains("unknown escape character") || message.contains("did not find expected hexadecimal number") => {
            let edits = backslashes(text, span.start);
            if !edits.is_empty() {
                let caret = edits.first().map(|e| e.range.start);
                fixes.push(QuickFix { title: "Write the backslashes that start no escape as \\\\".to_owned(), edits, caret });
            }
        }
        Code::YamlSyntax if message.contains("quoted scalar, found unexpected end of stream") => fixes.extend(close_quote(text, span.start)),
        Code::YamlDuplicateKey => fixes.extend(repeated_member(text, span)),
        _ => {}
    }
    fixes
}

/// The edits that double every backslash of the double-quoted string at `open` that starts no escape (`"C:\path"` → `"C:\\path"`).
fn backslashes(text: &str, open: usize) -> Vec<Edit> {
    let Some(rest) = text.get(open..).and_then(|r| r.strip_prefix('"')) else { return Vec::new() };
    let mut edits = Vec::new();
    let mut chars = rest.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return edits,
            '\\' => {
                let Some((_, next)) = chars.next() else { return Vec::new() };
                // The escapes of YAML 1.2 (5.7), and an escaped line break; `\x`, `\u` and `\U` with their 2, 4 or 8 hex digits.
                let digits = match next {
                    'x' => 2,
                    'u' => 4,
                    'U' => 8,
                    _ => 0,
                };
                let escape = if digits > 0 {
                    chars.clone().take(digits).filter(|(_, c)| c.is_ascii_hexdigit()).count() == digits
                } else {
                    matches!(
                        next,
                        '0' | 'a' | 'b' | 't' | '\t' | 'n' | 'v' | 'f' | 'r' | 'e' | ' ' | '"' | '/' | '\\' | 'N' | '_' | 'L' | 'P' | '\n' | '\r'
                    )
                };
                if !escape {
                    // (`open + 1 + i` is the backslash: one byte after the quote, `i` bytes in.)
                    edits.push(Edit::insert(open + 1 + i, "\\"));
                }
            }
            _ => {}
        }
    }
    // Never closed: the string is not one to fix this way.
    Vec::new()
}

/// The quote that closes a quoted string left open at `open`, at the end of its line, when nothing but blank lines follow it.
fn close_quote(text: &str, open: usize) -> Option<QuickFix> {
    let quote = text.get(open..)?.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let rest = text.get(open + 1..)?;
    let line_len = rest.find(['\n', '\r']).unwrap_or(rest.len());
    let (line, after) = (rest.get(..line_len)?, rest.get(line_len..)?);
    if !after.trim().is_empty() || line.contains(quote) || (quote == '"' && line.ends_with('\\')) {
        return None;
    }
    let at = open + 1 + line.trim_end_matches([' ', '\t']).len();
    Some(QuickFix {
        title: format!("Close the string with {quote} at the end of the line"),
        edits: vec![Edit::insert(at, quote.to_string())],
        caret: Some(at + 1),
    })
}

/// The removal of a repeated key whose value is written exactly as the earlier one's, both on one line of a block mapping
/// (`a: 1` twice): the second says nothing the first does not. A repeated key with another value has no fix (which one was meant?).
fn repeated_member(text: &str, key: &Range<usize>) -> Option<QuickFix> {
    let roots = tree(text).ok()?;
    let mut stack: Vec<&xmlcraft_yaml_syntax::Node> = roots.iter().collect();
    while let Some(node) = stack.pop() {
        match &node.kind {
            NodeKind::Sequence { items, .. } => stack.extend(items.iter()),
            NodeKind::Mapping { flow, entries } => {
                if let Some((i, entry)) = entries.iter().enumerate().find(|(_, e)| e.key.span.start == key.start) {
                    if *flow {
                        return None;
                    }
                    let line = |range: &Range<usize>| -> Option<(usize, usize, &str)> {
                        let start = text.get(..range.start)?.rfind(['\n', '\r']).map_or(0, |i| i + 1);
                        let len = text.get(start..)?.find(['\n', '\r']).unwrap_or(text.len() - start);
                        Some((start, start + len, text.get(start..start + len)?))
                    };
                    let single = |e: &xmlcraft_yaml_syntax::Entry| {
                        matches!(e.value.kind, NodeKind::Scalar { block: None, .. } | NodeKind::Alias)
                            && line(&e.key.span).map(|l| l.0) == line(&e.value.span).map(|l| l.0)
                            && text.get(e.value.span.clone()).is_some_and(|v| !v.contains(['\n', '\r']))
                    };
                    let (_, _, this) = line(&entry.key.span)?;
                    let earlier = entries.get(..i)?.iter().find(|e| e.key.kind == entry.key.kind)?;
                    let (_, _, that) = line(&earlier.key.span)?;
                    if !single(entry) || !single(earlier) || this.trim() != that.trim() {
                        return None;
                    }
                    let (start, end, _) = line(&entry.key.span)?;
                    let end = end + if text.get(end..)?.starts_with("\r\n") { 2 } else { usize::from(end < text.len()) };
                    return Some(QuickFix {
                        title: format!("Remove the repeated '{}' (the same value as before)", this.trim()),
                        edits: vec![Edit::delete(start..end)],
                        caret: Some(start),
                    });
                }
                stack.extend(entries.iter().flat_map(|e| [&e.key, &e.value]));
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::language::Language;
    use crate::quickfix::quick_fixes_for;

    /// The text with the one fix of its first problem applied; `None` when it has no fix, or more than one.
    fn fixed(text: &str) -> Option<String> {
        let parse = xmlcraft_yaml_syntax::parse(text, &Default::default());
        let first = parse.diagnostics.first()?;
        let fixes = quick_fixes_for(Language::Yaml, text, first, &parse.diagnostics);
        let [fix] = fixes.as_slice() else { return None };
        Some(xmlcraft_text::apply_edits(text, &fix.edits))
    }

    #[test]
    fn a_byte_order_mark_inside_the_text_is_removed() {
        assert_eq!(fixed("a: 1\n\u{FEFF}b: 2\n").as_deref(), Some("a: 1\nb: 2\n"));
    }

    #[test]
    fn backslashes_that_start_no_escape_are_doubled() {
        assert_eq!(fixed("path: \"C:\\Users\\x\\temp\\n\"\n").as_deref(), Some("path: \"C:\\\\Users\\\\x\\temp\\n\"\n"));
        assert_eq!(fixed("a: \"\\q é \\p\"\nb: 1\n").as_deref(), Some("a: \"\\\\q é \\\\p\"\nb: 1\n"));
    }

    #[test]
    fn a_string_left_open_on_the_last_line_is_closed() {
        assert_eq!(fixed("a: 1\nb: \"open  \n").as_deref(), Some("a: 1\nb: \"open\"  \n"));
        assert_eq!(fixed("b: 'open").as_deref(), Some("b: 'open'"));
        // Lines after it: where it was meant to end is not clear.
        assert_eq!(fixed("b: \"open\nc: 1\nd: 2 \"x\n"), None);
    }

    #[test]
    fn a_key_repeated_with_the_same_value_is_removed_and_with_another_has_no_fix() {
        assert_eq!(fixed("a: 1\nb: 2\na: 1\n").as_deref(), Some("a: 1\nb: 2\n"));
        assert_eq!(fixed("a: 1\r\na: 1\r\nc: 3").as_deref(), Some("a: 1\r\nc: 3"));
        assert_eq!(fixed("x:\n  a: v\n  a: v").as_deref(), Some("x:\n  a: v\n"));
        assert_eq!(fixed("a: 1\na: 2\n"), None);
        assert_eq!(fixed("a: 1\na: 1 # again\n"), None);
        assert_eq!(fixed("a: |\n  t\na: |\n  t\n"), None);
    }

    #[test]
    fn problems_with_more_than_one_meaning_have_no_fix_and_nothing_panics() {
        for text in ["a: b: c\n", "a:\n\t- 1\n", "- a\nb: 1\n", "a: *nope\n", "a: {b: 1\n", "a:\n  b: 1\n c: 2\n", "x: @foo\n", "\"", "'", "a: \"\\"]
        {
            let parse = xmlcraft_yaml_syntax::parse(text, &Default::default());
            for d in &parse.diagnostics {
                let fixes = quick_fixes_for(Language::Yaml, text, d, &parse.diagnostics);
                assert!(fixes.iter().all(|f| f.edits.iter().all(|e| e.range.end <= text.len())), "{text:?}");
                if !text.starts_with(['"', '\'']) && !text.starts_with("a: \"") {
                    assert!(fixes.is_empty(), "{text:?}: {:?}", fixes.iter().map(|f| &f.title).collect::<Vec<_>>());
                }
            }
        }
    }
}
