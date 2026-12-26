//! What to say about an expression that is not XPath. The engine only knows that it is not, and where it gave up; the likely reason
//! is read from the text: something left open or closed twice, an operator of another language, or the word it stopped at.

use std::ops::Range;

/// At most this many characters of the word the parser stopped at are quoted.
const QUOTED: usize = 40;

/// The message for a syntax error at `span` of `expression`.
pub(crate) fn describe(expression: &str, span: Option<Range<usize>>) -> String {
    if let Some(found) = scan(expression) {
        return found;
    }
    let Some(start) = span.map(|s| s.start) else { return "the expression is not valid XPath".to_owned() };
    let rest = expression.get(start..).unwrap_or_default().trim_start();
    if rest.is_empty() {
        return "the expression ends too early: something is missing at its end".to_owned();
    }
    format!("`{}` is not expected {}", word(rest), place(expression, expression.len().saturating_sub(rest.len())))
}

/// `at character 7`, with the line when there are several.
fn place(expression: &str, at: usize) -> String {
    let before = expression.get(..at).unwrap_or(expression);
    let line = before.matches('\n').count().saturating_add(1);
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count().saturating_add(1);
    if expression.contains('\n') { format!("at line {line}, character {column}") } else { format!("at character {column}") }
}

/// The name, number or operator that `rest` starts with.
fn word(rest: &str) -> String {
    let in_name = |c: char| c.is_alphanumeric() || "_-.:".contains(c);
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return rest.chars().take_while(|c| in_name(*c)).take(QUOTED).collect();
    }
    const PAIRS: [&str; 11] = ["!=", "<=", ">=", "//", "..", "::", "=>", "||", "<<", ">>", ":="];
    PAIRS.iter().find(|p| rest.starts_with(**p)).map_or_else(|| rest.chars().take(1).collect(), |p| (*p).to_owned())
}

/// A mistake that shows without parsing: a string, comment or bracket left open or closed by the wrong thing, or `==` and `&&`.
fn scan(expression: &str) -> Option<String> {
    let bytes = expression.as_bytes();
    let at = |i: usize| bytes.get(i).copied();
    let closer = |open: u8| match open {
        b'(' => b')',
        b'[' => b']',
        _ => b'}',
    };
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut i = 0usize;
    while let Some(b) = at(i) {
        match b {
            b'"' | b'\'' => {
                let mut j = i.saturating_add(1);
                loop {
                    match at(j) {
                        None => return Some(format!("the string that starts {} is not closed with {}", place(expression, i), char::from(b))),
                        // (A quote written twice stands for itself.)
                        Some(c) if c == b && at(j.saturating_add(1)) == Some(b) => j = j.saturating_add(2),
                        Some(c) if c == b => break,
                        Some(_) => j = j.saturating_add(1),
                    }
                }
                i = j;
            }
            b'(' if at(i.saturating_add(1)) == Some(b':') => {
                let (mut j, mut depth) = (i.saturating_add(2), 1usize);
                while depth > 0 {
                    match (at(j), at(j.saturating_add(1))) {
                        (None, _) => return Some(format!("the comment that starts {} is not closed with `:)`", place(expression, i))),
                        (Some(b':'), Some(b')')) => (j, depth) = (j.saturating_add(2), depth.saturating_sub(1)),
                        (Some(b'('), Some(b':')) => (j, depth) = (j.saturating_add(2), depth.saturating_add(1)),
                        _ => j = j.saturating_add(1),
                    }
                }
                i = j;
                continue;
            }
            b'(' | b'[' | b'{' => open.push((b, i)),
            b')' | b']' | b'}' => match open.pop() {
                Some((o, _)) if closer(o) == b => {}
                Some((o, from)) => {
                    return Some(format!(
                        "`{}` {} is closed by `{}`: `{}` is missing",
                        char::from(o),
                        place(expression, from),
                        char::from(b),
                        char::from(closer(o))
                    ));
                }
                None => return Some(format!("`{}` {} has nothing to close", char::from(b), place(expression, i))),
            },
            b'=' if at(i.saturating_add(1)) == Some(b'=') => {
                return Some(format!("`==` {} is not an XPath operator: equality is `=`", place(expression, i)));
            }
            b'&' if at(i.saturating_add(1)) == Some(b'&') => {
                return Some(format!("`&&` {} is not an XPath operator: write `and`", place(expression, i)));
            }
            _ => {}
        }
        i = i.saturating_add(1);
    }
    open.last().map(|(o, from)| format!("`{}` {} is not closed with `{}`", char::from(*o), place(expression, *from), char::from(closer(*o))))
}

#[cfg(test)]
mod tests {
    use crate::{Options, compile};

    fn message(expression: &str) -> String {
        compile(expression, &Options::default()).err().map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn a_syntax_error_says_what_is_wrong_and_where() {
        for (expression, expected) in [
            ("count(", "XPST0003: `(` at character 6 is not closed with `)`"),
            ("//a[@x = 1", "XPST0003: `[` at character 4 is not closed with `]`"),
            ("//a[count(b]", "XPST0003: `(` at character 10 is closed by `]`: `)` is missing"),
            ("a)", "XPST0003: `)` at character 2 has nothing to close"),
            ("concat('a', 'it''s)", "XPST0003: the string that starts at character 13 is not closed with '"),
            ("1 (: a (: b :) ", "XPST0003: the comment that starts at character 3 is not closed with `:)`"),
            ("@a == 1", "XPST0003: `==` at character 4 is not an XPath operator: equality is `=`"),
            ("@a && @b", "XPST0003: `&&` at character 4 is not an XPath operator: write `and`"),
            ("1 +", "XPST0003: the expression ends too early: something is missing at its end"),
            ("a b", "XPST0003: `b` is not expected at character 3"),
            ("(1,\n 2 3)", "XPST0003: `3` is not expected at line 2, character 4"),
            ("é = 'ü' ü", "XPST0003: `ü` is not expected at character 9"),
        ] {
            assert_eq!(message(expression), expected, "{expression:?}");
        }
        // What is inside a string or a comment is no mistake.
        assert_eq!(message("concat('(==', \"&&]\") (: } :)"), "");
    }

    proptest::proptest! {
        #[test]
        fn any_text_is_described_without_a_panic(expression in ".{0,60}", start in 0usize..80) {
            let _ = super::describe(&expression, Some(start..start));
        }
    }
}
