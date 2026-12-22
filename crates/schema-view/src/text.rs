//! Strings from a schema are hostile: they are cut to a length, stripped of control characters and escaped before they are drawn or
//! written into markup. And the rough width of a string, for laying a diagram out where there is no font to ask.

/// `text` on one line without control characters, at most `max` characters (with an ellipsis when it was cut).
pub fn one_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut count = 0usize;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if count >= max {
            return cut(out, max);
        }
        if space {
            out.push(' ');
            count = count.saturating_add(1);
            space = false;
            if count >= max {
                return cut(out, max);
            }
        }
        out.push(c);
        count = count.saturating_add(1);
    }
    out
}

/// The last character of a cut string gives way to an ellipsis, so that the result is never longer than `max`.
fn cut(mut out: String, max: usize) -> String {
    while out.chars().count() >= max.max(1) {
        out.pop();
    }
    out.push('…');
    out
}

/// The text of a `xs:documentation` as a person reads it: the indentation the lines share removed, blank lines at either end and
/// runs of blank lines collapsed, control characters other than the line break removed, at most `max` characters.
pub fn paragraphs(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    // The indentation shared by the lines that have text (the first line usually starts right after the tag, so it does not count
    // when it is not indented and another is).
    let indent = |l: &str| l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let shared = lines.iter().skip(1).filter(|l| !l.trim().is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let mut out = String::new();
    let mut blank = 0usize;
    let mut count = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let line: String = if i == 0 { line.trim_start().to_owned() } else { line.chars().skip(indent(line).min(shared)).collect() };
        if line.trim().is_empty() {
            blank = blank.saturating_add(1);
            continue;
        }
        let breaks = match () {
            () if out.is_empty() => 0,
            () if blank > 0 => 2,
            () => 1,
        };
        blank = 0;
        for c in std::iter::repeat_n('\n', breaks).chain(line.chars().map(|c| if c.is_control() { ' ' } else { c })) {
            if count >= max {
                return cut(out, max);
            }
            out.push(c);
            count = count.saturating_add(1);
        }
    }
    out
}

/// `text` as XML or HTML text or attribute content: the five characters escaped, and the characters XML 1.0 does not allow (control
/// characters but tab, line feed and carriage return; U+FFFE and U+FFFF) replaced.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped(&mut out, text);
    out
}

/// [`escape`], appended to `out`.
pub fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
}

/// The width of `text` in a proportional sans-serif face of size `px`, estimated from the kinds of characters (a little generous, so
/// that a box drawn from it holds the text in the usual interface fonts).
pub fn estimate_width(text: &str, px: f32, bold: bool) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.3,
            'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '{' | '}' | ' ' | '-' | '/' | '\\' => 0.4,
            'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.9,
            '…' | '∞' => 0.9,
            c if c.is_ascii_uppercase() => 0.68,
            c if c.is_ascii_digit() => 0.6,
            c if c.is_ascii() => 0.55,
            // East Asian wide characters and the like take a whole square.
            c if c as u32 >= 0x2E80 => 1.0,
            _ => 0.6,
        })
        .sum();
    em * px * if bold { 1.07 } else { 1.0 }
}

/// The start of `text` that fits in `width` by `measure`, with an ellipsis when something was left out.
pub fn fit(text: &str, width: f32, measure: &mut dyn FnMut(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let tried: String = chars.iter().take(mid).chain(std::iter::once(&'…')).collect();
        if measure(&tried) <= width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars.iter().take(lo).chain(std::iter::once(&'…')).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_collapsed_stripped_and_cut() {
        assert_eq!(one_line("  a\n\t b\u{0}c  ", 80), "a b c");
        assert_eq!(one_line("abcdef", 4), "abc…");
        assert_eq!(one_line("abcd", 4), "abcd");
        assert_eq!(one_line("abc def", 4), "abc…");
        assert_eq!(one_line("", 4), "");
        assert_eq!(one_line("abc", 0), "…");
        assert_eq!(one_line("ééééé", 3), "éé…");
    }

    #[test]
    fn documentation_loses_its_indentation_and_surplus_blank_lines() {
        let text = "\n      First line.\n        Indented.\n\n\n\n      Last.\n    ";
        assert_eq!(paragraphs(text, 1000), "First line.\n  Indented.\n\nLast.");
        assert_eq!(paragraphs("Starts here\n    and goes on", 1000), "Starts here\nand goes on");
        assert_eq!(paragraphs("abcdef", 3), "ab…");
        assert_eq!(paragraphs(" \n \n ", 10), "");
    }

    #[test]
    fn markup_is_escaped_and_forbidden_characters_replaced() {
        assert_eq!(escape("<a b=\"c\">'&'</a>"), "&lt;a b=&quot;c&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
        assert_eq!(escape("a\u{1}\u{fffe}\n"), "a\u{fffd}\u{fffd}\n");
    }

    #[test]
    fn fitting_cuts_at_a_character_boundary() {
        let mut measure = |s: &str| s.chars().count() as f32;
        assert_eq!(fit("abcdef", 10.0, &mut measure), "abcdef");
        assert_eq!(fit("abcdef", 4.0, &mut measure), "abc…");
        assert_eq!(fit("äöüäöü", 3.0, &mut measure), "äö…");
        assert_eq!(fit("abc", 0.0, &mut measure), "…");
    }
}
