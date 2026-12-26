//! What typing does beyond inserting the characters: the quotes of an attribute value (XML), the quotes and brackets of JSON, the
//! closers of a comment and a CDATA section, end tags, and quotes or brackets put around a selection.
//!
//! In a tag, a quote typed after `=` writes both quotes and leaves the caret between them; the closing quote typed next steps over the
//! one that is there; and Backspace between an empty pair removes both. The place is read with the lexer, so a quote in text, in a
//! comment or in a value opened by the other quote is only a character.

use xmlcraft_syntax::{Mode, Quote, is_name_char};
use xmlcraft_text::{Edit, EditKind};

use crate::caret::Caret;
use crate::editor::{Bias, coalesce, map_offset};
use crate::{Editor, Syntax};

/// What typing a key does at one caret.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Plan {
    /// Replace the selection with the character.
    Literal,
    /// Write `text` (which has the typed character in it) at the caret, and leave the caret `caret` bytes into it.
    Write { text: String, caret: usize },
    /// The closing quote is already there: move over it.
    StepOver,
    /// Put the pair around the selection, which stays selected.
    Surround { open: char, close: char },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsonPlace {
    Code,
    /// Inside a string, opened by this quote.
    String(char),
    Comment,
}

/// The longest stretch before the caret that is looked at to find the tag it is in.
const MAX_TAG_SCAN: usize = 64 * 1024;
/// A text longer than this before the caret is not parsed to find the element an end tag closes.
const MAX_PARSED_BEFORE: usize = 8 * 1024 * 1024;

fn quote_of(key: char) -> Option<Quote> {
    match key {
        '"' => Some(Quote::Double),
        '\'' => Some(Quote::Single),
        _ => None,
    }
}

fn quote_char(quote: Quote) -> char {
    match quote {
        Quote::Double => '"',
        Quote::Single => '\'',
    }
}

/// The name of the innermost element that is open at the end of `prefix` (a start tag with no end tag and no `/>`).
fn innermost_open_element(prefix: &str) -> Option<String> {
    use xmlcraft_syntax::{SyntaxKind, parse};
    let parsed = parse(prefix);
    let end = prefix.len();
    let mut innermost = None;
    for node in parsed.syntax().descendants().filter(|n| n.kind() == SyntaxKind::Element) {
        let reaches_the_end = usize::from(node.text_range().end()) == end;
        let closed = node.children().any(|n| n.kind() == SyntaxKind::EndTag);
        let start_tag = node.children().find(|n| n.kind() == SyntaxKind::StartTag)?;
        let empty = start_tag.text().to_string().trim_end().ends_with("/>");
        // A start tag that is itself not finished (`<a b="x"`) opens nothing yet.
        let finished = start_tag.text().to_string().trim_end().ends_with('>');
        if reaches_the_end && !closed && !empty && finished {
            let name = start_tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            innermost = Some(name.text().to_owned());
        }
    }
    innermost
}

impl Editor {
    /// What typing `text` on the keyboard does. It is [`Editor::type_text`] always in YAML, and except for a few characters elsewhere. In JSON and JSON5 (see
    /// [`Editor::set_syntax`]): `"` (and `'` in JSON5) and `{` and `[` write the pair where a value can start and the closing quote or
    /// bracket typed next is stepped over, never in a string or a comment (when [`crate::Settings::auto_pair`] is on). In XML:
    ///
    /// - A quote in a tag is paired (when [`crate::Settings::auto_pair`] is on): after `=` and before something that is not a name or a
    ///   quote, `"` writes `""` with the caret between; where the closing quote of that kind is next, typing it steps over it.
    /// - `>` that ends a start tag writes the end tag too (when [`crate::Settings::auto_close`] is on), caret between: `<a>` becomes
    ///   `<a>|</a>`; not for `/>`, for an end tag, or where the end tag is already there.
    /// - `/` after `<` completes the end tag of the element that is open (`</` becomes `</name>`).
    ///
    /// - The `-` that completes `<!--` writes `-->` after the caret, and the `[` that completes `<![CDATA[` writes `]]>`, where
    ///   nothing the closer would cut in two follows.
    ///
    /// With text selected, `"` and `'` (in JSON also `{` and `[`) are put around it (when [`crate::Settings::auto_pair`] is on).
    ///
    /// What an input method commits and what is pasted are text, not typing: they go through `type_text` and `paste`.
    pub fn type_input(&mut self, text: &str) -> bool {
        let mut chars = text.chars();
        let (Some(key), None) = (chars.next(), chars.next()) else { return self.type_text(text) };
        if self.syntax() == Syntax::Yaml {
            return self.type_text(text);
        }
        let json = !self.syntax().is_markup();
        let aided = if json {
            matches!(key, '"' | '{' | '[' | '}' | ']') || (key == '\'' && self.syntax() == Syntax::Json5)
        } else {
            matches!(key, '"' | '\'' | '>' | '/' | '-' | '[')
        };
        if !aided {
            return self.type_text(text);
        }
        let carets: Vec<Caret> = self.carets().to_vec();
        let plans: Vec<Plan> = carets.iter().map(|c| self.plan_key(c, key)).collect();
        if plans.iter().all(|p| *p == Plan::Literal) {
            return self.type_text(text);
        }
        let edits = coalesce(
            carets
                .iter()
                .zip(&plans)
                .flat_map(|(c, plan)| match plan {
                    Plan::Literal => [Some(Edit::replace(c.start()..c.end(), text)), None],
                    Plan::Write { text, .. } => [Some(Edit::insert(c.head(), text.clone())), None],
                    Plan::StepOver => [None, None],
                    Plan::Surround { open, close } => {
                        [Some(Edit::insert(c.start(), open.to_string())), Some(Edit::insert(c.end(), close.to_string()))]
                    }
                })
                .flatten()
                .collect(),
        );
        let after: Vec<Caret> = carets
            .iter()
            .zip(&plans)
            .map(|(c, plan)| match plan {
                Plan::Literal => Caret::at(map_offset(&edits, c.start(), Bias::Before) + text.len()),
                Plan::Write { caret, .. } => Caret::at(map_offset(&edits, c.head(), Bias::Before) + caret),
                Plan::StepOver => Caret::at(map_offset(&edits, c.head() + 1, Bias::Before)),
                Plan::Surround { .. } => {
                    // Inside the pair, selected the same way round.
                    let (start, end) = (map_offset(&edits, c.start(), Bias::After), map_offset(&edits, c.end(), Bias::Before));
                    if c.sel.head < c.sel.anchor { Caret::new(end, start) } else { Caret::new(start, end) }
                }
            })
            .collect();
        // (A pair put around a selection is a step of its own: undo takes that back, not the words typed before it as well.)
        let wraps = plans.iter().any(|p| matches!(p, Plan::Surround { .. }));
        self.commit(edits, after, if wraps { EditKind::Other } else { EditKind::Typing })
    }

    fn plan_key(&mut self, caret: &Caret, key: char) -> Plan {
        if !caret.is_empty() {
            return self.plan_surround(caret, key);
        }
        if !self.syntax().is_markup() {
            return self.plan_json_key(caret.head(), key);
        }
        match key {
            '-' if self.settings().auto_pair => self.plan_closer(caret.head(), "<!-", key, "-->"),
            '[' if self.settings().auto_pair => self.plan_closer(caret.head(), "<![CDATA", key, "]]>"),
            '>' if self.settings().auto_close => self.plan_close_tag(caret.head()),
            '/' if self.settings().auto_close => self.plan_end_tag(caret.head()),
            _ => match quote_of(key) {
                Some(quote) if self.settings().auto_pair => self.plan_quote(caret.head(), quote),
                _ => Plan::Literal,
            },
        }
    }

    /// A quote (in JSON also a bracket) typed with text selected is put around it.
    fn plan_surround(&self, caret: &Caret, key: char) -> Plan {
        let markup = self.syntax().is_markup();
        let close = match key {
            '"' => '"',
            '\'' if markup || self.syntax() == Syntax::Json5 => '\'',
            '{' if !markup => '}',
            '[' if !markup => ']',
            _ => return Plan::Literal,
        };
        // (Inside a JSON string or comment a quote is part of the text.)
        if !self.settings().auto_pair || (!markup && self.json_place(caret.start()) != JsonPlace::Code) {
            return Plan::Literal;
        }
        Plan::Surround { open: key, close }
    }

    /// `key` typed at `head` completes an opener (`before` and the key) of a comment or a CDATA section: its closer is written too,
    /// unless what follows would be cut in two by it.
    fn plan_closer(&mut self, head: usize, before: &str, key: char, closer: &str) -> Plan {
        let Some(start) = head.checked_sub(before.len()) else { return Plan::Literal };
        if self.buffer.slice(start..head).ok().as_deref() != Some(before) {
            return Plan::Literal;
        }
        let free = match self.buffer.char_at(head) {
            None => true,
            // An end tag may follow: the caret is at the end of an element's content.
            Some('<') => self.buffer.char_at(head + 1) == Some('/'),
            Some(c) => c.is_whitespace(),
        };
        if !free || !matches!(self.lexer.mode_at(&self.buffer, start), Mode::Content | Mode::Subset) {
            return Plan::Literal;
        }
        Plan::Write { text: format!("{key}{closer}"), caret: key.len_utf8() }
    }

    /// A quote or a bracket typed in JSON: a quote pairs where a string can start and steps over its closing quote; `{` and `[` write
    /// the pair where a value can start; a closing bracket that is next is stepped over. Nothing is aided in a comment.
    fn plan_json_key(&self, head: usize, key: char) -> Plan {
        if !self.settings().auto_pair {
            return Plan::Literal;
        }
        let next = self.buffer.char_at(head);
        let place = self.json_place(head);
        match (key, place) {
            (_, JsonPlace::Comment) => Plan::Literal,
            ('"' | '\'', JsonPlace::String(open)) => {
                if key == open && next == Some(key) {
                    Plan::StepOver
                } else {
                    Plan::Literal
                }
            }
            ('}' | ']', JsonPlace::Code) if next == Some(key) => Plan::StepOver,
            ('"' | '\'' | '{' | '[', JsonPlace::Code) if next.is_none_or(|c| c.is_whitespace() || matches!(c, ',' | ':' | '}' | ']')) => {
                let close = match key {
                    '{' => '}',
                    '[' => ']',
                    other => other,
                };
                Plan::Write { text: format!("{key}{close}"), caret: 1 }
            }
            _ => Plan::Literal,
        }
    }

    /// Where `offset` is: in code, in a string (opened by which quote) or in a comment. It is read with the lexer from a few hundred
    /// lines above (a comment that opened further up is not known) to the start of its line, and then along the line.
    fn json_place(&self, offset: usize) -> JsonPlace {
        use xmlcraft_json_syntax::{JsonClass, Mode as JsonMode, highlight_line};
        /// How many lines above are read to know whether the line starts inside a block comment.
        const LOOK_BACK: usize = 500;
        let line = self.buffer.line_of(offset);
        let mut mode = JsonMode::Normal;
        for l in line.saturating_sub(LOOK_BACK)..line {
            let Some(text) = self.buffer.line_range_with_break(l).and_then(|r| self.buffer.slice(r).ok()) else { return JsonPlace::Code };
            mode = highlight_line(&text, mode).1;
        }
        let line_start = self.buffer.line_start(line).unwrap_or(0);
        let Ok(before) = self.buffer.slice(line_start..offset) else { return JsonPlace::Code };
        let (spans, _) = highlight_line(&before, mode);
        let Some((range, class)) = spans.last().filter(|(range, _)| range.end == before.len()) else { return JsonPlace::Code };
        let text = before.get(range.clone()).unwrap_or_default();
        match class {
            // (A block comment that is closed right at the caret is behind it.)
            JsonClass::Comment if text.starts_with("/*") && text.ends_with("*/") && text.len() >= 4 => JsonPlace::Code,
            JsonClass::Comment => JsonPlace::Comment,
            JsonClass::Error => match text.chars().next() {
                Some(q @ ('"' | '\'')) => JsonPlace::String(q),
                _ => JsonPlace::Code,
            },
            _ => JsonPlace::Code,
        }
    }

    fn plan_quote(&mut self, head: usize, quote: Quote) -> Plan {
        let mode = self.lexer.mode_at(&self.buffer, head);
        let next = self.buffer.char_at(head);
        match mode {
            Mode::AttrValue(open) if open == quote && next == Some(quote_char(quote)) => Plan::StepOver,
            Mode::Tag if self.follows_equals(head) && next.is_none_or(|c| !is_name_char(c) && c != '"' && c != '\'') => {
                let q = quote_char(quote);
                Plan::Write { text: format!("{q}{q}"), caret: 1 }
            }
            _ => Plan::Literal,
        }
    }

    /// `>` typed at `head`: if it ends a start tag, write it with the end tag after it.
    fn plan_close_tag(&mut self, head: usize) -> Plan {
        if self.lexer.mode_at(&self.buffer, head) != Mode::Tag {
            return Plan::Literal;
        }
        let Some(name) = self.name_of_open_tag(head) else { return Plan::Literal };
        // The tag has its `>` already: typing it goes over it. In front of `/>` it is only a character.
        match self.buffer.char_at(head) {
            Some('>') => return Plan::StepOver,
            Some('/') if self.buffer.char_at(head + 1) == Some('>') => return Plan::Literal,
            _ => {}
        }
        // HTML: a void element has no end tag.
        if self.syntax() == Syntax::Html && xmlcraft_html::data::is_void(&name.to_ascii_lowercase()) {
            return Plan::Literal;
        }
        // The end tag is there already (the `>` of a tag being edited in front of it).
        if self.end_tag_follows(head, &name) {
            return Plan::Literal;
        }
        Plan::Write { text: format!(">{}>", format_args!("</{name}")), caret: 1 }
    }

    /// The name of the start tag that the text before `head` is the inside of (`<a b="c"` is `a`), if it is a start tag that a `>` closes
    /// (not an end tag, a declaration or a tag that already ends in `/`).
    fn name_of_open_tag(&self, head: usize) -> Option<String> {
        let mut from = head.saturating_sub(MAX_TAG_SCAN);
        while from < head && self.buffer.char_at(from).is_none() {
            from += 1;
        }
        let before = self.buffer.slice(from..head).ok()?;
        let tag = &before[before.rfind('<')? + 1..];
        let name: String = tag.chars().take_while(|c| is_name_char(*c)).collect();
        let starts_with_name = tag.chars().next().is_some_and(xmlcraft_syntax::is_name_start_char);
        (starts_with_name && !name.is_empty() && !tag.ends_with('/')).then_some(name)
    }

    /// `/` typed at `head`: after `<` in content, write the name of the element that is open and the `>`.
    fn plan_end_tag(&mut self, head: usize) -> Plan {
        if head == 0 || head > MAX_PARSED_BEFORE || self.buffer.char_at(head - 1) != Some('<') {
            return Plan::Literal;
        }
        if self.lexer.mode_at(&self.buffer, head - 1) != Mode::Content {
            return Plan::Literal;
        }
        match self.open_element_before(head - 1) {
            // The end tag is there already: `<a><|</a>`.
            Some(name) if self.end_tag_follows(head, &name) => Plan::Literal,
            Some(name) => {
                let text = format!("/{name}>");
                Plan::Write { caret: text.len(), text }
            }
            None => Plan::Literal,
        }
    }

    /// Whether the text at `at` starts with the end tag of `name` (`</name>`, the `>` perhaps after white space).
    fn end_tag_follows(&self, at: usize, name: &str) -> bool {
        let end_tag = format!("</{name}");
        let mut end = at;
        for _ in 0..end_tag.chars().count() + 1 {
            end = self.buffer.next_char(end);
        }
        let following = self.buffer.slice(at..end).unwrap_or_default();
        following.strip_prefix(&end_tag).is_some_and(|rest| rest.starts_with(['>', ' ', '\t', '\r', '\n']))
    }

    /// The name of the innermost element that is open at `end`. The text before `end` is parsed from a line where the lexer is in
    /// content: first a stretch of 64 KiB, then ever longer ones (up to [`MAX_PARSED_BEFORE`]) when the element was opened before it.
    fn open_element_before(&mut self, end: usize) -> Option<String> {
        let mut size = 64 * 1024;
        loop {
            let mut line = self.buffer.line_of(end.saturating_sub(size));
            let from = loop {
                if line == 0 {
                    break 0;
                }
                let at = self.buffer.line_start(line)?;
                if self.lexer.mode_at(&self.buffer, at) == Mode::Content {
                    break at;
                }
                line -= 1;
            };
            let prefix = self.buffer.slice(from..end).ok()?;
            if let Some(name) = innermost_open_element(&prefix) {
                return Some(name);
            }
            if from == 0 || size >= MAX_PARSED_BEFORE {
                return None;
            }
            size = size.saturating_mul(8);
        }
    }

    /// Where the start tag begins, if what comes last before `offset` (past white space) is the end of one that is open (`<a b="c">`,
    /// not `</a>`, `<b/>`, a comment, a declaration or a processing instruction), with `offset` in content. The text is lexed from a line
    /// where the lexer is in content, so a tag that goes over lines is a start tag and a `<` in a comment is nothing.
    pub(crate) fn after_start_tag(&mut self, offset: usize) -> Option<usize> {
        use xmlcraft_syntax::{Lexer, TokenKind};
        if self.lexer.mode_at(&self.buffer, offset) != Mode::Content {
            return None;
        }
        let mut line = self.buffer.line_of(offset);
        let mut steps = 0;
        let from = loop {
            let at = self.buffer.line_start(line)?;
            if line == 0 || self.lexer.mode_at(&self.buffer, at) == Mode::Content {
                break at;
            }
            steps += 1;
            if steps > 200 {
                return None; // a tag over more lines than that is not looked for
            }
            line -= 1;
        };
        let Ok(text) = self.buffer.slice(from..offset) else { return None };
        let mut lexer = Lexer::new(&text);
        let (mut in_start_tag, mut last_is_start_tag_end, mut tag_at) = (false, false, from);
        loop {
            let before = lexer.mode();
            let Some(token) = lexer.next() else { break };
            match token.kind {
                TokenKind::Whitespace => {}
                TokenKind::Text if text.get(token.range()).is_some_and(|t| t.trim().is_empty()) => {}
                TokenKind::TagOpen => {
                    (in_start_tag, last_is_start_tag_end) = (true, false);
                    tag_at = from + token.start;
                }
                TokenKind::EndTagOpen => (in_start_tag, last_is_start_tag_end) = (false, false),
                TokenKind::Gt if before == Mode::Tag => (in_start_tag, last_is_start_tag_end) = (false, in_start_tag),
                _ => last_is_start_tag_end = false,
            }
        }
        last_is_start_tag_end.then_some(tag_at)
    }

    /// Whether the last thing before `offset` on its line, past any white space, is `=`.
    fn follows_equals(&self, offset: usize) -> bool {
        let line_start = self.buffer.line_start(self.buffer.line_of(offset)).unwrap_or(0);
        self.buffer.slice(line_start..offset).is_ok_and(|before| before.trim_end().ends_with('='))
    }

    /// The offsets of the carets that are between the quotes of an empty attribute value (`b="|"`): Backspace there takes both.
    pub(crate) fn carets_in_empty_quotes(&mut self) -> Vec<usize> {
        if !self.settings().auto_pair {
            return Vec::new();
        }
        let heads: Vec<usize> = self.carets().iter().filter(|c| c.is_empty()).map(|c| c.head()).collect();
        if self.syntax() == Syntax::Yaml {
            return Vec::new();
        }
        if !self.syntax().is_markup() {
            let single = self.syntax() == Syntax::Json5;
            return heads
                .into_iter()
                .filter(|&head| {
                    let Some(before) = head.checked_sub(1) else { return false };
                    let pair = (self.buffer.char_at(before), self.buffer.char_at(head));
                    let is_pair = matches!(pair, (Some('"'), Some('"')) | (Some('{'), Some('}')) | (Some('['), Some(']')))
                        || (single && pair == (Some('\''), Some('\'')));
                    // The first of the two must itself be code: in a string or a comment the pair is only two characters.
                    is_pair && self.json_place(before) == JsonPlace::Code
                })
                .collect();
        }
        heads
            .into_iter()
            .filter(|&head| {
                let (Some(before), Some(after)) = (head.checked_sub(1).and_then(|at| self.buffer.char_at(at)), self.buffer.char_at(head)) else {
                    return false;
                };
                let quote = match before {
                    '"' => Quote::Double,
                    '\'' => Quote::Single,
                    _ => return false,
                };
                // The same quote on both sides, and the one before opened the value (the lexer is in the value, not past a closing quote).
                after == before && self.lexer.mode_at(&self.buffer, head) == Mode::AttrValue(quote)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    /// An editor on `marked` (without its `|`s) with a caret at each `|`.
    fn at(marked: &str) -> Editor {
        let text = marked.replace('|', "");
        let mut carets = Vec::new();
        let mut removed = 0;
        for (i, c) in marked.char_indices() {
            if c == '|' {
                carets.push(xmlcraft_text::Selection::caret(i - removed));
                removed += 1;
            }
        }
        let mut e = Editor::new(&text);
        e.set_selections(&carets);
        e
    }

    /// The editor's text with a `|` at each caret.
    fn shown(e: &Editor) -> String {
        let mut text = e.text();
        for c in e.carets().iter().rev() {
            text.insert(c.end(), '|');
            if !c.is_empty() {
                text.insert(c.start(), '[');
            }
        }
        text
    }

    fn typed(marked: &str, keys: &str) -> String {
        let mut e = at(marked);
        for key in keys.chars() {
            e.type_input(&key.to_string());
        }
        shown(&e)
    }

    #[test]
    fn a_quote_after_an_equals_sign_is_paired_and_the_closing_one_stepped_over() {
        assert_eq!(typed("<a b=|>", "\""), "<a b=\"|\">");
        assert_eq!(typed("<a b=|>", "\"x"), "<a b=\"x|\">");
        assert_eq!(typed("<a b=|>", "\"x\""), "<a b=\"x\"|>", "the closing quote is the one that was written");
        assert_eq!(typed("<a b=|>", "'x'"), "<a b='x'|>");
        assert_eq!(typed("<a b=|", "\""), "<a b=\"|\"", "at the end of the text");
        assert_eq!(typed("<a b = |/>", "\""), "<a b = \"|\"/>", "white space after the equals sign, a slash after the caret");
        assert_eq!(typed("<a b=|>", "\"\""), "<a b=\"\"|>", "an empty value is typed with two quotes");
        // Two values in a row.
        assert_eq!(typed("<a b=| c=>", "\"1\""), "<a b=\"1\"| c=>");
    }

    #[test]
    fn a_quote_anywhere_else_is_only_a_character() {
        assert_eq!(typed("<a |>", "\""), "<a \"|>", "not after an equals sign");
        assert_eq!(typed("text |", "\""), "text \"|", "in content");
        assert_eq!(typed("<a b=|c>", "\""), "<a b=\"|c>", "in front of an unquoted value");
        assert_eq!(typed("<a b=|\"c\">", "\""), "<a b=\"|\"c\">", "in front of a quote that is already there");
        assert_eq!(typed("<a b='x|'>", "\""), "<a b='x\"|'>", "the other quote inside a value");
        assert_eq!(typed("<a b=\"x|y\">", "\""), "<a b=\"x\"|y\">", "a quote in the middle of a value closes it, as typed");
        assert_eq!(typed("<!-- b=| -->", "\""), "<!-- b=\"| -->", "in a comment");
        assert_eq!(typed("<a b=\"x\">|", "\""), "<a b=\"x\">\"|", "after the tag");
        assert_eq!(typed("<?xml version=|?>", "\""), "<?xml version=\"|?>", "in the XML declaration the lexer is not in a tag");
        // The value on an earlier line is not what the caret follows.
        assert_eq!(typed("<a b=\n|>", "\""), "<a b=\n\"|>");
    }

    #[test]
    fn the_openers_of_a_comment_and_a_cdata_section_get_their_closers() {
        assert_eq!(typed("<a>|</a>", "<!--"), "<a><!--|--></a>");
        assert_eq!(typed("<a>|</a>", "<!--x"), "<a><!--x|--></a>");
        assert_eq!(typed("<a>\n  |\n</a>", "<![CDATA["), "<a>\n  <![CDATA[|]]>\n</a>");
        assert_eq!(typed("|", "<!--"), "<!--|-->", "at the end of the text");
        assert_eq!(typed("|<b/>", "<!--"), "<!--|<b/>", "not in front of what is to be commented out");
        assert_eq!(typed("<!-- | -->", "<!--"), "<!-- <!--| -->", "not in a comment");
        assert_eq!(typed("<a b=\"|\"/>", "<!--"), "<a b=\"<!--|\"/>", "not in a value");
        assert_eq!(typed("a |", "-["), "a -[|", "nor after other text");
        let mut e = at("|");
        e.set_settings(Settings { auto_pair: false, ..Settings::default() });
        for key in ["<", "!", "-", "-"] {
            e.type_input(key);
        }
        assert_eq!(shown(&e), "<!--|");
        // One undo step takes back the typing with its closer.
        let mut e = at("|");
        for key in ["<", "!", "-", "-"] {
            e.type_input(key);
        }
        assert!(e.undo());
        assert!(!e.text().contains("-->"), "{}", e.text());
    }

    #[test]
    fn a_quote_or_bracket_typed_on_a_selection_goes_around_it() {
        let mut e = Editor::new("<a>word</a>");
        e.set_selection(3, 7);
        e.type_input("\"");
        assert_eq!(e.text(), "<a>\"word\"</a>");
        assert_eq!((e.primary().sel.anchor, e.primary().sel.head), (4, 8), "the word stays selected");
        e.type_input("'");
        assert_eq!(e.text(), "<a>\"'word'\"</a>");
        assert!(e.undo() && e.undo());
        assert_eq!(e.text(), "<a>word</a>");
        // Selected backwards, it stays backwards; two selections side by side each get their own pair.
        e.set_selection(7, 3);
        e.type_input("\"");
        assert_eq!((e.primary().sel.anchor, e.primary().sel.head), (8, 4));
        let mut e = Editor::new("abcd");
        e.set_selections(&[xmlcraft_text::Selection { anchor: 0, head: 2 }, xmlcraft_text::Selection { anchor: 2, head: 4 }]);
        e.type_input("\"");
        assert_eq!(shown(&e), "\"[ab|\"\"[cd|\"");
        // JSON: brackets too, but not inside a string.
        let mut e = Editor::new("[1, \"two\"]");
        e.set_syntax(Syntax::Json);
        e.set_selection(1, 2);
        e.type_input("{");
        assert_eq!(e.text(), "[{1}, \"two\"]");
        let at_two = e.text().find("two").expect("there");
        e.set_selection(at_two, at_two + 3);
        e.type_input("\"");
        assert_eq!(e.text(), "[{1}, \"\"\"]", "in a string the quote replaces");
        // Switched off, a key replaces the selection.
        let mut e = Editor::with_settings("word", Settings { auto_pair: false, ..Settings::default() });
        e.set_selection(0, 4);
        e.type_input("\"");
        assert_eq!(e.text(), "\"");
    }

    #[test]
    fn a_selection_is_replaced_and_other_text_is_typed_as_it_is() {
        let mut e = at("<a b=|x|>");
        e.set_selection(5, 6);
        e.type_input("y");
        assert_eq!(shown(&e), "<a b=y|>");
        let mut e = at("<a b=|>");
        e.type_input("ab\"");
        assert_eq!(shown(&e), "<a b=ab\"|>", "more than one character is text, not typing");
        let mut e = at("<a b=|>");
        e.type_input("é");
        assert_eq!(shown(&e), "<a b=é|>");
    }

    #[test]
    fn every_caret_decides_for_itself() {
        let mut e = at("<a b=|/><c d=|/>text|");
        e.type_input("\"");
        assert_eq!(shown(&e), "<a b=\"|\"/><c d=\"|\"/>text\"|");
        e.type_input("x");
        assert_eq!(shown(&e), "<a b=\"x|\"/><c d=\"x|\"/>text\"x|");
        // Two carets in values: one steps over, the other pairs.
        let mut e = at("<a b=\"x|\" c=|/>");
        e.type_input("\"");
        assert_eq!(shown(&e), "<a b=\"x\"| c=\"|\"/>");
    }

    #[test]
    fn one_undo_takes_back_what_was_typed_and_paired() {
        let mut e = at("<a b=|/>");
        e.type_input("\"");
        e.type_input("x");
        e.type_input("\"");
        assert_eq!(shown(&e), "<a b=\"x\"|/>");
        e.undo();
        assert_eq!(e.text(), "<a b=/>", "typing is one step, pair included");
        e.redo();
        assert_eq!(e.text(), "<a b=\"x\"/>");
    }

    #[test]
    fn backspace_between_an_empty_pair_takes_both_quotes() {
        let back = |marked: &str| {
            let mut e = at(marked);
            e.backspace();
            shown(&e)
        };
        assert_eq!(back("<a b=\"|\">"), "<a b=|>");
        assert_eq!(back("<a b='|'>"), "<a b=|>");
        assert_eq!(back("<a b=\"x|\">"), "<a b=\"|\">", "a value with something in it loses a character");
        assert_eq!(back("<a b=\"\"|>"), "<a b=\"|>", "after the pair it is an ordinary Backspace");
        assert_eq!(back("text \"|\""), "text |\"", "in content a pair of quotes is two characters");
        assert_eq!(back("<a b=\"'|'\">"), "<a b=\"|'\">", "single quotes inside a double-quoted value");
        assert_eq!(back("<a b=\"|\" c=\"|\">"), "<a b=| c=|>", "every caret");
        let mut e = Editor::with_settings("<a b=\"\">", Settings { auto_pair: false, ..Settings::default() });
        e.set_selection(6, 6);
        e.backspace();
        assert_eq!(e.text(), "<a b=\">", "the setting turns it off");
    }

    #[test]
    fn the_setting_turns_pairing_off() {
        let mut e = Editor::with_settings("<a b=>", Settings { auto_pair: false, ..Settings::default() });
        e.set_selection(5, 5);
        e.type_input("\"");
        assert_eq!(e.text(), "<a b=\">");
    }

    #[test]
    fn what_is_typed_after_an_edit_elsewhere_is_read_from_the_new_text() {
        // The lexer remembers the modes of the lines it was asked about; an edit above must make it forget them.
        let mut e = at("<a>\n<b c=|/>");
        e.type_input("\"");
        assert_eq!(shown(&e), "<a>\n<b c=\"|\"/>", "a pair in a tag");
        e.backspace();
        assert_eq!(shown(&e), "<a>\n<b c=|/>");
        // Open a comment above: the line is in it now.
        e.place_caret(0, false);
        e.type_text("<!--");
        e.place_caret(e.text().find("c=").map_or(0, |i| i + 2), false);
        e.type_input("'");
        assert_eq!(e.text(), "<!--<a>\n<b c='/>", "inside a comment the quote is a character, not a pair");
        // And close it again by undoing: back in a tag.
        e.undo();
        e.undo();
        e.place_caret(e.text().find("c=").map_or(0, |i| i + 2), false);
        e.type_input("'");
        assert_eq!(e.text(), "<a>\n<b c=''/>");
    }

    // --- closing tags and indentation -----------------------------------------------------------------------------------------

    #[test]
    fn a_greater_than_that_ends_a_start_tag_writes_the_end_tag() {
        assert_eq!(typed("|", "<a>"), "<a>|</a>");
        assert_eq!(typed("|", "<a b=\"1\">"), "<a b=\"1\">|</a>", "a start tag with an attribute (the quotes are paired and stepped over)");
        assert_eq!(typed("|", "<r:a-b.c>"), "<r:a-b.c>|</r:a-b.c>");
        assert_eq!(typed("<a>|", "<b>"), "<a><b>|</b>");
        assert_eq!(typed("<a\n  b=\"1\"\n  |", ">"), "<a\n  b=\"1\"\n  >|</a>", "the tag goes over lines");
        assert_eq!(typed("<a b=\"x>y\"|", ">"), "<a b=\"x>y\">|</a>", "a `>` in a value does not end the tag, the one after the value does");
    }

    #[test]
    fn a_greater_than_anywhere_else_is_a_character() {
        assert_eq!(typed("</a|", ">"), "</a>|", "an end tag");
        assert_eq!(typed("<a/|", ">"), "<a/>|", "an empty-element tag");
        assert_eq!(typed("<a b=\"x|\"", ">"), "<a b=\"x>|\"", "in a value");
        assert_eq!(typed("a |", ">"), "a >|", "in text");
        assert_eq!(typed("<!-- <a|", ">"), "<!-- <a>|", "in a comment");
        assert_eq!(typed("<?xml version=\"1.0\"?|", ">"), "<?xml version=\"1.0\"?>|", "in the declaration");
        assert_eq!(typed("<!DOCTYPE a|", ">"), "<!DOCTYPE a>|");
        assert_eq!(typed("<|", ">"), "<>|", "no name");
        assert_eq!(typed("<![CDATA[ <a|", ">"), "<![CDATA[ <a>|");
        // The end tag is there already: the tag of `<a|</a>` is finished, not doubled.
        assert_eq!(typed("<a|</a>", ">"), "<a>|</a>");
        assert_eq!(typed("<a|</a >", ">"), "<a>|</a >");
        // Another name after it is not this tag's end tag.
        assert_eq!(typed("<a|</ab>", ">"), "<a>|</a></ab>");
    }

    #[test]
    fn a_selection_is_replaced_and_every_caret_decides_for_itself() {
        let mut e = at("<a|");
        e.set_selection(1, 2);
        e.type_input(">");
        assert_eq!(shown(&e), "<>|");
        let mut e = at("<a| <b|");
        e.type_input(">");
        assert_eq!(shown(&e), "<a>|</a> <b>|</b>");
        let mut e = at("x|\n<a|");
        e.type_input(">");
        assert_eq!(shown(&e), "x>|\n<a>|</a>", "the first caret is in text");
        assert!(e.undo(), "one step");
        assert_eq!(e.text(), "x\n<a");
    }

    #[test]
    fn a_slash_after_a_less_than_completes_the_end_tag_of_the_open_element() {
        assert_eq!(typed("<a><|", "/"), "<a></a>|");
        assert_eq!(typed("<a><b>x<|", "/"), "<a><b>x</b>|");
        assert_eq!(typed("<a><b>x</b><|", "/"), "<a><b>x</b></a>|", "the element that is still open");
        assert_eq!(typed("<a><b/><|", "/"), "<a><b/></a>|", "an empty-element tag opens nothing");
        assert_eq!(typed("<a>\n  <b>\n    x\n  <|", "/"), "<a>\n  <b>\n    x\n  </b>|", "over lines");
        assert_eq!(typed("<r:a x=\"1\"><|", "/"), "<r:a x=\"1\"></r:a>|");
        // Nothing open, in a comment, not after `<`, with a selection: a slash.
        assert_eq!(typed("<|", "/"), "</|");
        assert_eq!(typed("<a></a><|", "/"), "<a></a></|");
        assert_eq!(typed("<!-- <a><|", "/"), "<!-- <a></|");
        assert_eq!(typed("<a>x|", "/"), "<a>x/|");
        assert_eq!(typed("<a>1 < |", "/"), "<a>1 < /|");
        let mut e = at("<a><|x");
        e.set_selection(4, 5);
        e.type_input("/");
        assert_eq!(e.text(), "<a></", "the selection is replaced");
        // An unfinished start tag opens nothing yet.
        assert_eq!(typed("<a><b c=\"1\"<|", "/"), "<a><b c=\"1\"</|");
    }

    #[test]
    fn a_closing_aid_does_not_double_what_is_there() {
        // `>` in front of the `>` of the tag steps over it; in front of `/>` it is a character.
        assert_eq!(typed("<a|>x</a>", ">"), "<a>|x</a>");
        assert_eq!(typed("<a|/>", ">"), "<a>|/>");
        // `/` in front of an end tag that is there already (`<a><|</a>`) is a slash.
        assert_eq!(typed("<a><|</a>", "/"), "<a></|</a>");
        assert_eq!(typed("<a><|</b>", "/"), "<a></a>|</b>", "another name is not this end tag");
    }

    #[test]
    fn the_end_tag_of_an_element_opened_far_back_is_found() {
        // Opened before the first 64 KiB window, and then before the next.
        let near = format!("<outer>{}<|", "<i>x</i>\n".repeat(10_000));
        assert!(near.len() > 64 * 1024);
        assert!(typed(&near, "/").ends_with("</outer>|"));
        let far = format!("<outer>{}<|", "<i>x</i>\n".repeat(100_000));
        assert!(far.len() > 512 * 1024);
        assert!(typed(&far, "/").ends_with("</outer>|"));
        // The innermost open element is found in the first window, whatever is open further back.
        let inner = format!("<outer>{}<inner>x<|", "<i>x</i>\n".repeat(10_000));
        assert!(typed(&inner, "/").ends_with("</inner>|"));
        // Nothing open anywhere: a slash.
        let none = format!("{}<|", "<i>x</i>\n".repeat(20_000));
        assert!(typed(&none, "/").ends_with("<i>x</i>\n</|"));
        // Several carets each find theirs.
        let mut e = at("<a><|\n<c><|");
        e.type_input("/");
        assert_eq!(shown(&e), "<a></a>|\n<c></c>|");
    }

    #[test]
    fn the_closing_aids_can_be_turned_off() {
        let mut e = Editor::with_settings("", Settings { auto_close: false, ..Settings::default() });
        for key in "<a><".chars() {
            e.type_input(&key.to_string());
        }
        e.type_input("/");
        assert_eq!(e.text(), "<a></");
    }

    #[test]
    fn enter_indents_after_a_start_tag_and_splits_a_pair() {
        let enter = |marked: &str| {
            let mut e = at(marked);
            e.insert_newline();
            shown(&e)
        };
        assert_eq!(enter("<a>|</a>"), "<a>\n  |\n</a>", "the content gets a line and the end tag its own");
        assert_eq!(enter("  <a>|</a>"), "  <a>\n    |\n  </a>");
        assert_eq!(enter("<a>|"), "<a>\n  |");
        assert_eq!(enter("  <a b=\"1\">|"), "  <a b=\"1\">\n    |");
        assert_eq!(enter("<a><b>|"), "<a><b>\n  |", "the last tag decides");
        assert_eq!(enter("<a>  |"), "<a>  \n  |", "white space after the tag does not matter");
        // No extra level: after text, an end tag, an empty-element tag, a comment, a declaration, outside a tag.
        assert_eq!(enter("<a>text|"), "<a>text\n|");
        assert_eq!(enter("<a>x</a>|"), "<a>x</a>\n|");
        assert_eq!(enter("<b/>|"), "<b/>\n|");
        assert_eq!(enter("<!-- c -->|"), "<!-- c -->\n|");
        assert_eq!(enter("<?xml version=\"1.0\"?>|"), "<?xml version=\"1.0\"?>\n|");
        assert_eq!(enter("<!-- <a>| -->"), "<!-- <a>\n| -->", "in a comment");
        assert_eq!(enter("<a b=\"x>|y\">"), "<a b=\"x>\n|y\">", "in a value");
        // A caret before something other than an end tag: only the extra level.
        assert_eq!(enter("<a>|<b/>"), "<a>\n  |<b/>");
        // A `<` in a comment that ends before the caret opens nothing; a start tag over lines is a start tag; a comment after a tag is
        // the last thing.
        assert_eq!(enter("<!-- <x> -->|"), "<!-- <x> -->\n|");
        assert_eq!(enter("<a\n  b=\"c\">|"), "<a\n  b=\"c\">\n  |", "one level in from the line the tag begins on");
        assert_eq!(enter("<a\n  b=\"c\">|</a>"), "<a\n  b=\"c\">\n  |\n</a>");
        assert_eq!(enter("<r>\n  <a\n    b=\"c\">|</a>"), "<r>\n  <a\n    b=\"c\">\n    |\n  </a>");
        assert_eq!(enter("<a><!-- c -->|"), "<a><!-- c -->\n|");
        assert_eq!(enter("<![CDATA[ <x> ]]>|"), "<![CDATA[ <x> ]]>\n|");
        assert_eq!(enter("<?pi <x>?>|"), "<?pi <x>?>\n|");
        assert_eq!(enter("<a>|</b>"), "<a>\n  |\n</b>", "any end tag after it");
        // Several carets, and a selection is replaced.
        assert_eq!(enter("<a>|</a>\n<b>|</b>"), "<a>\n  |\n</a>\n<b>\n  |\n</b>");
        let mut e = at("<a>|xy|");
        e.set_selection(3, 5);
        e.insert_newline();
        assert_eq!(e.text(), "<a>\n  ");
    }

    #[test]
    fn enter_follows_the_documents_line_ending_and_indent_style() {
        let mut e = Editor::with_settings("<a></a>", Settings { eol: xmlcraft_text::eol::Eol::CrLf, use_tabs: true, ..Settings::default() });
        e.set_selection(3, 3);
        e.insert_newline();
        assert_eq!(e.text(), "<a>\r\n\t\r\n</a>");
        assert_eq!(e.primary().head(), 6, "on the middle line, after its tab");
        let mut e = Editor::with_settings("<a></a>", Settings { smart_indent: false, ..Settings::default() });
        e.set_selection(3, 3);
        e.insert_newline();
        assert_eq!(e.text(), "<a>\n</a>", "the setting turns it off");
    }

    fn json(marked: &str) -> Editor {
        let mut e = at(marked);
        e.set_syntax(Syntax::Json);
        e
    }

    #[test]
    fn json_quotes_and_brackets_are_paired_and_stepped_over() {
        let mut e = json("|");
        e.type_input("{");
        assert_eq!(shown(&e), "{|}");
        e.type_input("\"");
        assert_eq!(shown(&e), "{\"|\"}");
        e.type_text("a");
        e.type_input("\"");
        assert_eq!(shown(&e), "{\"a\"|}", "the closing quote is stepped over");
        e.type_input(":");
        e.type_input("[");
        assert_eq!(shown(&e), "{\"a\":[|]}");
        e.type_input("]");
        e.type_input("}");
        assert_eq!(shown(&e), "{\"a\":[]}|", "closing brackets are stepped over");
        // Not paired before something that continues a word, inside a string, or in a comment.
        let mut e = json("|abc");
        e.type_input("\"");
        assert_eq!(shown(&e), "\"|abc");
        let mut e = json("\"a|b\"");
        e.type_input("{");
        assert_eq!(shown(&e), "\"a{|b\"", "a bracket in a string is only a character");
        let mut e = json("\"a|b\"");
        e.type_input("\"");
        assert_eq!(shown(&e), "\"a\"|b\"");
        let mut e = json("// say |");
        e.type_input("\"");
        assert_eq!(shown(&e), "// say \"|");
        let mut e = json("\"a\\\"|\"");
        e.type_input("\"");
        assert_eq!(shown(&e), "\"a\\\"\"|", "after an escaped quote the string goes on, so the quote that is next closes it");
        // XML's aids do not apply: no end tag, no quote after '='.
        let mut e = json("<a|");
        e.type_input(">");
        assert_eq!(shown(&e), "<a>|");
    }

    #[test]
    fn json_pairs_are_taken_together_by_backspace_and_not_when_switched_off() {
        let mut e = json("{|}");
        e.backspace();
        assert_eq!(shown(&e), "|");
        let mut e = json("[\"|\"]");
        e.backspace();
        assert_eq!(shown(&e), "[|]");
        let mut e = json("{|x}");
        e.backspace();
        assert_eq!(shown(&e), "|x}");
        let mut e = Editor::with_settings("", Settings { auto_pair: false, ..Settings::default() });
        e.set_syntax(Syntax::Json);
        e.type_input("{");
        assert_eq!(shown(&e), "{|");
    }

    #[test]
    fn json_typing_aids_leave_block_comments_alone_even_ones_that_began_on_an_earlier_line() {
        let mut e = json("/* | */");
        e.type_input("{");
        assert_eq!(shown(&e), "/* {| */");
        let mut e = json("/* one\ntwo |\nthree */");
        e.type_input("\"");
        assert_eq!(shown(&e), "/* one\ntwo \"|\nthree */");
        // Behind a comment that is closed, code goes on.
        let mut e = json("/* c */|");
        e.type_input("{");
        assert_eq!(shown(&e), "/* c */{|}");
        let mut e = json("/* c */ [|]");
        e.type_input("]");
        assert_eq!(shown(&e), "/* c */ []|");
    }

    #[test]
    fn json_backspace_takes_a_pair_only_in_code_and_json5_pairs_single_quotes() {
        // Two quotes inside a string, or brackets inside a comment, are just characters.
        let mut e = json("\"a{|}b\"");
        e.backspace();
        assert_eq!(shown(&e), "\"a|}b\"");
        let mut e = json("// [|]");
        e.backspace();
        assert_eq!(shown(&e), "// |]");
        let mut e = json("\"x\": \"|\"");
        e.backspace();
        assert_eq!(shown(&e), "\"x\": |", "an empty string typed with the aid goes with its quotes");
        // JSON5: a single quote is a string quote.
        let mut e = at("|");
        e.set_syntax(Syntax::Json5);
        e.type_input("'");
        assert_eq!(shown(&e), "'|'");
        e.type_text("a");
        e.type_input("'");
        assert_eq!(shown(&e), "'a'|", "stepped over");
        let mut e = at("'|'");
        e.set_syntax(Syntax::Json5);
        e.backspace();
        assert_eq!(shown(&e), "|");
        // In plain JSON a single quote is only a character.
        let mut e = json("|");
        e.type_input("'");
        assert_eq!(shown(&e), "'|");
        // A double quote inside a single-quoted string does not end it.
        let mut e = at("'a|'");
        e.set_syntax(Syntax::Json5);
        e.type_input("\"");
        assert_eq!(shown(&e), "'a\"|'");
    }

    #[test]
    fn yaml_gets_no_typing_aids() {
        for key in ["\"", "'", "{", "[", ">", "/"] {
            let mut e = at("|");
            e.set_syntax(Syntax::Yaml);
            e.type_input(key);
            assert_eq!(shown(&e), format!("{key}|"), "{key}");
        }
        let mut e = at("a: \"|\"");
        e.set_syntax(Syntax::Yaml);
        e.backspace();
        assert_eq!(shown(&e), "a: |\"", "Backspace takes one character");
    }

    #[test]
    fn html_writes_no_end_tag_for_a_void_element_and_one_for_the_others() {
        for (typed, expected) in [
            ("<br", "<br>|"),
            ("<IMG src=x", "<IMG src=x>|"),
            ("<input type=text", "<input type=text>|"),
            ("<div", "<div>|</div>"),
            ("<p", "<p>|</p>"),
        ] {
            let mut e = at("|");
            e.set_syntax(Syntax::Html);
            e.type_text(typed);
            e.type_input(">");
            assert_eq!(shown(&e), expected, "{typed}");
        }
        // XML is the same for both: every start tag gets its end tag.
        let mut e = at("|");
        e.type_text("<br");
        e.type_input(">");
        assert_eq!(shown(&e), "<br>|</br>");
    }

    #[test]
    fn enter_after_something_that_looks_like_a_start_tag_indents_only_in_xml() {
        for (syntax, expected) in [(Syntax::Xml, "<a>\n  |"), (Syntax::Yaml, "<a>\n|"), (Syntax::Json, "<a>\n|")] {
            let mut e = at("<a>|");
            e.set_syntax(syntax);
            e.insert_newline();
            assert_eq!(shown(&e), expected, "{syntax:?}");
        }
    }
}
