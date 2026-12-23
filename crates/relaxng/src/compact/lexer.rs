//! The lexical structure of the compact syntax (Appendix A.2): newlines, `\x{…}` escapes and tokens.

use std::collections::HashSet;
use std::ops::Range;

use xmlcraft_datatypes::{is_name_char, is_name_start_char};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    /// An NCName, which may be a keyword.
    Name(String),
    /// `\name`: an identifier even when it is a keyword.
    Quoted(String),
    CName(String, String),
    NsName(String),
    Literal(String),
    /// `##` comments, merged.
    Documentation,
    Punct(&'static str),
    End,
}

impl Token {
    /// How the token is shown in a message.
    pub(crate) fn shown(&self) -> String {
        match self {
            Self::Name(n) | Self::Quoted(n) => format!("'{n}'"),
            Self::CName(p, l) => format!("'{p}:{l}'"),
            Self::NsName(p) => format!("'{p}:*'"),
            Self::Literal(_) => "a quoted string".to_owned(),
            Self::Documentation => "a '##' comment".to_owned(),
            Self::Punct(p) => format!("'{p}'"),
            Self::End => "the end of the schema".to_owned(),
        }
    }
}

/// A token and where it is in the text as written.
#[derive(Clone, Debug)]
pub(crate) struct Spanned {
    pub token: Token,
    pub span: Range<usize>,
}

/// A problem with the text: where, and what.
pub(crate) type LexError = (Range<usize>, String);

/// No more tokens than this are read.
const MAX_TOKENS: usize = 2_000_000;

/// The text after newline normalization and escape interpretation, with the way back to the text as written.
struct Cooked {
    text: String,
    /// From these offsets of `text` on, the offset in the written text is that much further.
    shifts: Vec<(usize, usize)>,
    /// Offsets of `text` where a line feed was written as an escape: it is not the end of a line.
    escaped_breaks: HashSet<usize>,
}

impl Cooked {
    fn written(&self, at: usize) -> usize {
        let before = self.shifts.partition_point(|(from, _)| *from <= at);
        let shift = before.checked_sub(1).and_then(|i| self.shifts.get(i)).map_or(0, |(_, s)| *s);
        at.saturating_add(shift)
    }

    fn range(&self, range: Range<usize>) -> Range<usize> {
        self.written(range.start)..self.written(range.end)
    }
}

fn cook(written: &str) -> Result<Cooked, LexError> {
    let mut out = Cooked { text: String::with_capacity(written.len()), shifts: Vec::new(), escaped_breaks: HashSet::new() };
    let start = if written.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut at = start;
    if start > 0 {
        out.shifts.push((0, start));
    }
    while let Some(rest) = written.get(at..).filter(|r| !r.is_empty()) {
        let Some(c) = rest.chars().next() else { break };
        let mut used = c.len_utf8();
        let mut push = c;
        let mut escaped = false;
        if c == '\r' {
            push = '\n';
            if rest.starts_with("\r\n") {
                used = 2;
            }
        } else if c == '\\'
            && let Some(x) = rest.get(1..)
        {
            let after_x = x.trim_start_matches('x');
            if after_x.len() < x.len() && after_x.starts_with('{') {
                let digits = after_x.get(1..).unwrap_or_default();
                let count = digits.chars().take_while(char::is_ascii_hexdigit).count();
                let value = digits.get(..count).filter(|d| !d.is_empty()).and_then(|d| {
                    let trimmed = d.trim_start_matches('0');
                    if trimmed.len() > 8 { None } else { u32::from_str_radix(if trimmed.is_empty() { "0" } else { trimmed }, 16).ok() }
                });
                let closed = digits.get(count..).is_some_and(|r| r.starts_with('}'));
                let ch = value.and_then(char::from_u32).filter(|c| xmlcraft_syntax::is_xml_char(*c));
                let consumed = 1 + (x.len() - after_x.len()) + 1 + count + 1;
                match ch {
                    Some(ch) if closed => {
                        push = ch;
                        used = consumed;
                        escaped = true;
                    }
                    _ => return Err((at..at.saturating_add(2).min(written.len()), "this '\\x{…}' escape is not a character".to_owned())),
                }
            }
        }
        if escaped && push == '\n' {
            out.escaped_breaks.insert(out.text.len());
        }
        out.text.push(push);
        at = at.saturating_add(used);
        if used != push.len_utf8() {
            out.shifts.push((out.text.len(), at.saturating_sub(out.text.len())));
        }
    }
    Ok(out)
}

fn ncname_at(text: &str) -> Option<&str> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if first == ':' || !is_name_start_char(first) {
        return None;
    }
    let end = chars.find(|(_, c)| *c == ':' || !is_name_char(*c)).map_or(text.len(), |(i, _)| i);
    text.get(..end)
}

struct Lexer<'c> {
    cooked: &'c Cooked,
    at: usize,
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        self.cooked.text.get(self.at..).unwrap_or_default()
    }

    /// Whether the line feed at `at` ends a line (it was not written as an escape).
    fn breaks_line(&self, at: usize) -> bool {
        !self.cooked.escaped_breaks.contains(&at)
    }

    /// The offset of the end of the line that `from` is on.
    fn line_end(&self, from: usize) -> usize {
        self.cooked.text.get(from..).and_then(|r| r.find('\n')).map_or(self.cooked.text.len(), |i| from + i)
    }

    fn error(&self, from: usize, message: impl Into<String>) -> LexError {
        // The whole character at `from`: a place may not cut one in two.
        let width = self.cooked.text.get(from..).and_then(|r| r.chars().next()).map_or(0, char::len_utf8);
        (self.cooked.range(from..from.saturating_add(width)), message.into())
    }

    /// Skip white space and `#` comments (`##` ones are tokens). A carriage return that is still there was written as an escape,
    /// which makes it no white space.
    fn skip(&mut self) {
        loop {
            let rest = self.rest();
            if rest.starts_with([' ', '\t', '\n']) {
                self.at += 1;
            } else if rest.starts_with('#') && !rest.starts_with("##") {
                self.at = self.line_end(self.at);
            } else {
                return;
            }
        }
    }

    /// A `##` comment and those on the following lines.
    fn documentation(&mut self) {
        loop {
            self.at = self.line_end(self.at);
            let after = self.rest().strip_prefix('\n').unwrap_or_default();
            let indented = after.trim_start_matches([' ', '\t']);
            if !indented.starts_with("##") {
                return;
            }
            self.at = self.cooked.text.len() - indented.len();
        }
    }

    /// A literal segment: `"…"`, `'…'`, or with three quotes.
    fn literal(&mut self, quote: char) -> Result<String, LexError> {
        let from = self.at;
        let triple: String = std::iter::repeat_n(quote, 3).collect();
        let long = self.rest().starts_with(&triple);
        self.at += if long { 3 } else { 1 };
        let start = self.at;
        loop {
            let rest = self.rest();
            if long {
                if rest.starts_with(&triple) {
                    let value = self.cooked.text.get(start..self.at).unwrap_or_default().to_owned();
                    self.at += 3;
                    return Ok(value);
                }
            } else if rest.starts_with(quote) {
                let value = self.cooked.text.get(start..self.at).unwrap_or_default().to_owned();
                self.at += 1;
                return Ok(value);
            }
            match rest.chars().next() {
                None => return Err(self.error(from, "the quoted string is not closed")),
                Some('\n') if !long && self.breaks_line(self.at) => return Err(self.error(from, "the quoted string is not closed on its line")),
                Some(c) => self.at += c.len_utf8(),
            }
        }
    }

    fn token(&mut self) -> Result<Token, LexError> {
        let rest = self.rest();
        let Some(first) = rest.chars().next() else { return Ok(Token::End) };
        for punct in ["|=", "&=", ">>"] {
            if rest.starts_with(punct) {
                self.at += 2;
                return Ok(Token::Punct(punct));
            }
        }
        for punct in ["=", "{", "}", "(", ")", "[", "]", ",", "|", "&", "?", "*", "+", "-", "~"] {
            if rest.starts_with(punct) {
                self.at += 1;
                return Ok(Token::Punct(punct));
            }
        }
        if rest.starts_with("##") {
            self.documentation();
            return Ok(Token::Documentation);
        }
        if first == '"' || first == '\'' {
            return self.literal(first).map(Token::Literal);
        }
        if first == '\\' {
            let Some(name) = rest.get(1..).and_then(ncname_at).map(str::to_owned) else {
                return Err(self.error(self.at, "'\\' is followed by a name"));
            };
            self.at += 1 + name.len();
            return Ok(Token::Quoted(name));
        }
        if let Some(name) = ncname_at(rest).map(str::to_owned) {
            self.at += name.len();
            let after = self.rest();
            if after.starts_with(":*") {
                self.at += 2;
                return Ok(Token::NsName(name));
            }
            if let Some(local) = after.strip_prefix(':').and_then(ncname_at).map(str::to_owned) {
                self.at += 1 + local.len();
                return Ok(Token::CName(name, local));
            }
            return Ok(Token::Name(name));
        }
        Err(self.error(self.at, format!("'{first}' is not allowed here")))
    }
}

/// The tokens of `written`, ending with [`Token::End`].
pub(crate) fn lex(written: &str) -> Result<Vec<Spanned>, LexError> {
    let cooked = cook(written)?;
    let mut lexer = Lexer { cooked: &cooked, at: 0 };
    let mut out = Vec::new();
    loop {
        lexer.skip();
        let from = lexer.at;
        let token = lexer.token()?;
        let end = token == Token::End;
        out.push(Spanned { token, span: cooked.range(from..lexer.at) });
        if end {
            return Ok(out);
        }
        if out.len() >= MAX_TOKENS {
            return Err((cooked.range(from..lexer.at), "the schema is too large".to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<Token> {
        lex(text).map(|t| t.into_iter().map(|s| s.token).collect()).unwrap_or_default()
    }

    #[test]
    fn names_punctuation_literals_and_comments() {
        use Token::*;
        assert_eq!(
            tokens("a:b c:* d-e \\text |= '\"' \"\"\"x\n\"\"\" # no\n## doc\n  ## more\n>>"),
            [
                CName("a".into(), "b".into()),
                NsName("c".into()),
                Name("d-e".into()),
                Quoted("text".into()),
                Punct("|="),
                Literal("\"".into()),
                Literal("x\n".into()),
                Documentation,
                Punct(">>"),
                End
            ]
        );
    }

    #[test]
    fn escapes_and_newlines_map_back_to_the_written_text() {
        let text = "\u{feff}element \\x{66}\\xx{6F}o\r\n{ empty }";
        let found = lex(text).unwrap();
        assert_eq!(found[1].token, Token::Name("foo".into()));
        assert_eq!(&text[found[1].span.clone()], "\\x{66}\\xx{6F}o");
        assert_eq!(&text[found[2].span.clone()], "{");
        assert_eq!(&text[found[3].span.clone()], "empty");
        // A line feed written as an escape does not end a line, so a string may hold it.
        assert_eq!(tokens("\"a\\x{A}b\"")[0], Token::Literal("a\nb".into()));
        assert!(lex("\"a\nb\"").is_err());
        assert!(lex("\\x{}").is_err() && lex("\\x{110000}").is_err() && lex("\\x{41").is_err());
        assert!(lex("'open").is_err());
    }
}
