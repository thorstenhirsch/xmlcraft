//! Snippets: a text with tab stops, put in place of the selection; Tab moves between the stops.
//!
//! In a snippet's body `$1` and `${1:what}` are stops, visited in the order of their numbers, and `$0` is where the caret ends. A
//! number written twice is one stop in two places: both are selected, and what is typed goes into both. `${selection}` is the text
//! that was selected. `\$` is a dollar sign, and a `$` that starts none of these (an XPath variable) is one too.

use std::ops::Range;

use xmlcraft_text::{Edit, EditKind, Selection};

use crate::caret::Caret;
use crate::editor::{Bias, Editor, map_offset};

/// The most bytes one snippet puts in.
pub const MAX_SNIPPET_BYTES: usize = 64 * 1024;
/// The most stops one snippet has.
const MAX_STOPS: usize = 100;

/// A piece of a snippet's body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// Stop `number` (0: where the caret ends) with what stands there until something is typed.
    Stop {
        number: u32,
        placeholder: String,
    },
    /// The text that was selected.
    Selection,
}

/// The pieces of `body`. Whatever is not one of the forms above is text.
pub fn parse_snippet(body: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut stops = 0usize;
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        if c == '\\' && after.starts_with('$') {
            text.push('$');
            rest = after.get(1..).unwrap_or_default();
            continue;
        }
        if c == '$'
            && stops < MAX_STOPS
            && let Some((piece, left)) = stop(after)
        {
            if !text.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut text)));
            }
            stops += 1;
            pieces.push(piece);
            rest = left;
            continue;
        }
        text.push(c);
        rest = after;
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    pieces
}

/// The stop or selection that `text` (what follows a `$`) starts with, and what follows it.
fn stop(text: &str) -> Option<(Piece, &str)> {
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = |s: &str| s.parse::<u32>().ok();
    let Some(braced) = text.strip_prefix('{') else {
        let end = digits(text);
        let piece = Piece::Stop { number: number(text.get(..end)?)?, placeholder: String::new() };
        return Some((piece, text.get(end..)?));
    };
    if let Some(left) = braced.strip_prefix("selection}") {
        return Some((Piece::Selection, left));
    }
    let end = digits(braced);
    let n = number(braced.get(..end)?)?;
    let left = braced.get(end..)?;
    if let Some(left) = left.strip_prefix('}') {
        return Some((Piece::Stop { number: n, placeholder: String::new() }, left));
    }
    // (The placeholder runs to the first `}` that is not written `\}`.)
    let mut left = left.strip_prefix(':')?;
    let mut placeholder = String::new();
    loop {
        let c = left.chars().next()?;
        let after = left.get(c.len_utf8()..)?;
        match c {
            '}' => return Some((Piece::Stop { number: n, placeholder }, after)),
            '\\' if after.starts_with(['}', '$']) => {
                placeholder.push_str(after.get(..1)?);
                left = after.get(1..)?;
            }
            _ => {
                placeholder.push(c);
                left = after;
            }
        }
    }
}

/// The stops of the snippet that was put in last, while Tab still moves between them.
#[derive(Clone, Debug)]
pub(crate) struct Stops {
    /// The places of each stop, in the order they are visited.
    groups: Vec<Vec<Range<usize>>>,
    at: usize,
}

impl Stops {
    /// Move the places through `edits` (ascending): what is typed at the edge of a stop belongs to it.
    pub(crate) fn follow(&mut self, edits: &[Edit]) {
        for range in self.groups.iter_mut().flatten() {
            let start = map_offset(edits, range.start, Bias::Before);
            let end = map_offset(edits, range.end, Bias::After);
            *range = start..end.max(start);
        }
    }
}

impl Editor {
    /// Put the snippet `pieces` in place of the primary selection (other carets are dropped), its lines indented as the line it
    /// starts on is, and select its first stop. `false` when nothing was changed.
    pub fn insert_snippet(&mut self, pieces: &[Piece]) -> bool {
        self.keep_primary_only();
        let Some(caret) = self.carets.first().copied() else { return false };
        let (start, end) = (caret.start(), caret.end());
        let selected = self.buffer.slice(start..end).unwrap_or_default();
        let line_start = self.buffer.line_start(self.buffer.line_of(start)).unwrap_or(start);
        let before = self.buffer.slice(line_start..start).unwrap_or_default();
        let indent: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let line_break = format!("{}{indent}", self.settings().eol.in_buffer().as_str());
        let unit = self.indent_unit();
        let written = |text: &str| text.replace("\r\n", "\n").replace('\t', &unit).replace('\n', &line_break);

        // What stands at a number that is written twice is what its first written text says.
        let placeholder_of = |wanted: u32| {
            pieces.iter().find_map(|p| match p {
                Piece::Stop { number, placeholder } if *number == wanted && !placeholder.is_empty() => Some(placeholder.as_str()),
                _ => None,
            })
        };
        let mut out = String::new();
        let mut places: Vec<(u32, Range<usize>)> = Vec::new();
        for piece in pieces {
            match piece {
                Piece::Text(text) => out.push_str(&written(text)),
                Piece::Selection => out.push_str(&selected),
                Piece::Stop { number, .. } => {
                    let from = out.len();
                    out.push_str(&written(placeholder_of(*number).unwrap_or_default()));
                    places.push((*number, from..out.len()));
                }
            }
            if out.len() > MAX_SNIPPET_BYTES.saturating_add(selected.len()) {
                return false;
            }
        }
        if !places.iter().any(|(n, _)| *n == 0) {
            places.push((0, out.len()..out.len()));
        }
        let finish = start.saturating_add(out.len());
        if !self.commit(vec![Edit { range: start..end, text: out }], vec![Caret::at(finish)], EditKind::Other) && !selected.is_empty() {
            return false;
        }
        // By number, the final place last.
        places.sort_by_key(|(n, range)| (if *n == 0 { u32::MAX } else { *n }, range.start));
        let mut groups: Vec<(u32, Vec<Range<usize>>)> = Vec::new();
        for (number, range) in places {
            let range = start.saturating_add(range.start)..start.saturating_add(range.end);
            match groups.last_mut() {
                Some((last, ranges)) if *last == number => ranges.push(range),
                _ => groups.push((number, vec![range])),
            }
        }
        self.stops = Some(Stops { groups: groups.into_iter().map(|(_, ranges)| ranges).collect(), at: 0 });
        self.select_stop();
        true
    }

    /// Where the stops that Tab still visits are.
    pub fn snippet_places(&self) -> Vec<Range<usize>> {
        self.stops.as_ref().map(|s| s.groups.iter().flatten().cloned().collect()).unwrap_or_default()
    }

    /// Whether Tab moves to a stop of a snippet now.
    pub fn in_snippet(&self) -> bool {
        self.stops.is_some()
    }

    /// Stop moving between the stops of a snippet: Tab indents again.
    pub fn end_snippet(&mut self) {
        self.stops = None;
    }

    /// Whether every caret is still in the stop that was selected (otherwise the snippet is done with: the user went elsewhere).
    fn at_stop(&mut self) -> bool {
        let inside = self.stops.as_ref().is_some_and(|stops| {
            stops
                .groups
                .get(stops.at)
                .is_some_and(|places| self.carets.iter().all(|c| places.iter().any(|p| p.start <= c.start() && c.end() <= p.end)))
        });
        if !inside {
            self.stops = None;
        }
        inside
    }

    fn select_stop(&mut self) {
        let Some(stops) = &self.stops else { return };
        let Some(places) = stops.groups.get(stops.at) else { return };
        let carets = places.iter().map(|p| Caret { sel: Selection { anchor: p.start, head: p.end }, goal: None }).collect();
        // (The last place is where the caret ends: there is nothing to move on to.)
        let done = stops.at.saturating_add(1) >= stops.groups.len();
        self.set_carets_raw(carets, 0);
        if done {
            self.stops = None;
        }
    }

    /// Tab: select the next stop of the snippet. `false` when there is none to move to (Tab then does what it usually does).
    pub fn next_stop(&mut self) -> bool {
        if !self.at_stop() {
            return false;
        }
        if let Some(stops) = &mut self.stops {
            stops.at = stops.at.saturating_add(1);
        }
        self.select_stop();
        true
    }

    /// Shift+Tab: select the stop before (the first one stays).
    pub fn previous_stop(&mut self) -> bool {
        if !self.at_stop() {
            return false;
        }
        if let Some(stops) = &mut self.stops {
            stops.at = stops.at.saturating_sub(1);
        }
        self.select_stop();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Piece {
        Piece::Text(t.to_owned())
    }

    fn at(number: u32, placeholder: &str) -> Piece {
        Piece::Stop { number, placeholder: placeholder.to_owned() }
    }

    fn selected(e: &Editor) -> Vec<String> {
        let text = e.text();
        e.carets().iter().map(|c| text.get(c.start()..c.end()).unwrap_or("?").to_owned()).collect()
    }

    #[test]
    fn a_body_is_read_as_text_stops_and_the_selection() {
        assert_eq!(parse_snippet("a $1 ${2:two} $0"), [text("a "), at(1, ""), text(" "), at(2, "two"), text(" "), at(0, "")]);
        assert_eq!(parse_snippet("<!-- ${selection} -->"), [text("<!-- "), Piece::Selection, text(" -->")]);
        // A variable of XPath, an escaped dollar, a lone one and what only looks like a stop are text.
        assert_eq!(parse_snippet(r"$x \$1 $ ${x} ${1 $"), [text("$x $1 $ ${x} ${1 $")]);
        assert_eq!(parse_snippet("$${1:v}"), [text("$"), at(1, "v")]);
        assert_eq!(parse_snippet(r"${1:a\}b \$ {}"), [at(1, "a}b $ {")]);
        assert_eq!(parse_snippet(r"é${1:ü}\d"), [text("é"), at(1, "ü"), text(r"\d")]);
        assert_eq!(parse_snippet("$99999999999"), [text("$99999999999")]);
    }

    #[test]
    fn tab_goes_from_stop_to_stop_and_ends_at_the_last() {
        let mut e = Editor::new("<a>\n  \n</a>\n");
        e.set_selection(6, 6);
        assert!(e.insert_snippet(&parse_snippet("<b id=\"${1:x}\">\n\t${2:text}$0\n</b>")));
        assert_eq!(e.text(), "<a>\n  <b id=\"x\">\n    text\n  </b>\n</a>\n", "indented as its line, a tab as one level");
        assert_eq!(selected(&e), ["x"]);
        e.type_text("seven");
        assert!(e.next_stop());
        assert_eq!(selected(&e), ["text"], "the place moved with what was typed before it");
        e.type_text("hi");
        assert!(e.previous_stop());
        assert_eq!(selected(&e), ["seven"]);
        assert!(e.next_stop());
        assert!(e.next_stop());
        assert_eq!((selected(&e), e.in_snippet()), (vec![String::new()], false));
        assert_eq!(e.primary().start(), e.text().find("hi").map_or(0, |i| i + 2));
        assert!(!e.next_stop(), "Tab indents again");
    }

    #[test]
    fn a_number_written_twice_is_typed_in_both_places() {
        let mut e = Editor::new("one");
        e.set_selection(0, 3);
        assert!(e.insert_snippet(&parse_snippet("<${1:tag}>${selection}</$1>$0")));
        assert_eq!(e.text(), "<tag>one</tag>");
        assert_eq!(selected(&e), ["tag", "tag"]);
        e.type_text("em");
        assert_eq!(e.text(), "<em>one</em>");
        assert!(e.next_stop());
        assert_eq!(e.primary().start(), e.text().len());
    }

    #[test]
    fn going_elsewhere_or_undoing_ends_it() {
        let mut e = Editor::new("abc\n");
        e.set_selection(4, 4);
        assert!(e.insert_snippet(&parse_snippet("${1:one} ${2:two}")));
        e.set_selection(0, 0);
        assert!(!e.next_stop(), "the caret left the stop");
        assert!(!e.in_snippet());
        let end = e.text().len();
        e.set_selection(end, end);
        assert!(e.insert_snippet(&parse_snippet("${1:x} ${2:y}")));
        e.undo();
        assert!(!e.in_snippet() && !e.next_stop());
        assert_eq!(e.text(), "abc\none two", "one step");
    }

    #[test]
    fn a_snippet_of_no_stops_leaves_the_caret_after_it() {
        let mut e = Editor::new("");
        assert!(e.insert_snippet(&parse_snippet("plain")));
        assert_eq!((e.text().as_str(), e.primary().start(), e.in_snippet()), ("plain", 5, false));
        let huge = [Piece::Text("x".repeat(MAX_SNIPPET_BYTES + 1))];
        assert!(!e.insert_snippet(&huge), "too large");
    }

    proptest::proptest! {
        /// Whatever the body and wherever it goes, what is selected lies in the text and Tab ends.
        #[test]
        fn any_body_can_be_inserted(
            pieces in proptest::collection::vec(
                proptest::sample::select(&["$", "{", "}", r"\", ":", "1", "2", "0", "selection", "a", "é", "\n", "\t", " "][..]),
                0..40,
            ),
            start in 0usize..20,
            len in 0usize..10,
        ) {
            let mut e = Editor::new("<r>\n  é value\n</r>\n");
            e.set_selection(start, start + len);
            e.insert_snippet(&parse_snippet(&pieces.concat()));
            for _ in 0..200 {
                let length = e.text().len();
                proptest::prop_assert!(e.carets().iter().all(|c| c.end() <= length));
                e.type_text("z");
                if !e.next_stop() {
                    break;
                }
            }
            proptest::prop_assert!(!e.in_snippet());
        }
    }
}
