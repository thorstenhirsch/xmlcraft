//! Bookmarks: lines marked to come back to.
//!
//! A bookmark is a place in the text (the first character of its line that is not a blank), not a line number, so it goes where its line
//! goes as text is inserted and deleted above it, and it stays on its line while that line is edited. A line that is deleted leaves its
//! bookmark on the line that takes its place. Undo and redo put every bookmark back where it was at that state of the text, so a deletion
//! taken back gives the line its bookmark again. Bookmarks live as long as the editor does (as long as the document is open) and are
//! never written into the file.

use std::collections::BTreeMap;

use xmlcraft_text::{Buffer, Change, Edit, Shift, Side};

use crate::Editor;
use crate::whitespace::MAX_INDENT_BYTES;

/// The most bookmarks one document has.
pub const MAX_BOOKMARKS: usize = 1_000;

/// The most bookmark positions remembered for undo and redo: past it the oldest states are forgotten (their bookmarks then follow the
/// edits of the undo instead).
const MAX_REMEMBERED: usize = 200_000;

/// A document holds no more than [`MAX_BOOKMARKS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooManyBookmarks;

impl std::fmt::Display for TooManyBookmarks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a document holds at most {MAX_BOOKMARKS} bookmarks")
    }
}

impl std::error::Error for TooManyBookmarks {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    /// Tells it from the others as the text changes.
    id: u64,
    at: usize,
    /// Its line was blank: it stands at the line's end, so that what is typed there (a line break too) comes after it.
    blank: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Bookmarks {
    /// In the order of the text. Two may stand on one line after lines are joined; an undo can separate them again.
    marks: Vec<Mark>,
    next_id: u64,
    /// The bookmarks as they were at a state of the text ([`xmlcraft_text::History::state`]).
    states: BTreeMap<u64, Vec<Mark>>,
    remembered: usize,
}

/// Where a bookmark of `line` stands: its first character that is not a space or a tab (the line's end for a blank one), and whether
/// the line is blank.
fn anchor(buffer: &Buffer, line: usize) -> (usize, bool) {
    let start = buffer.line_start(line).unwrap_or(buffer.len());
    let line_end = buffer.line_range(line).map_or(start, |r| r.end);
    let end = line_end.min(start.saturating_add(MAX_INDENT_BYTES));
    let at = (start..end).find(|&at| !matches!(buffer.byte(at), Some(b' ' | b'\t'))).unwrap_or(end);
    (at, at == line_end)
}

impl Bookmarks {
    fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// The indices of the marks on `line`.
    fn on_line(&self, buffer: &Buffer, line: usize) -> std::ops::Range<usize> {
        let Some(start) = buffer.line_start(line) else { return 0..0 };
        let next = buffer.line_start(line.saturating_add(1));
        let from = self.marks.partition_point(|m| m.at < start);
        let to = next.map_or(self.marks.len(), |next| self.marks.partition_point(|m| m.at < next));
        from..to.max(from)
    }

    fn add(&mut self, buffer: &Buffer, line: usize) -> Result<bool, TooManyBookmarks> {
        if line >= buffer.line_count() || !self.on_line(buffer, line).is_empty() {
            return Ok(false);
        }
        if self.marks.len() >= MAX_BOOKMARKS {
            return Err(TooManyBookmarks);
        }
        let (at, blank) = anchor(buffer, line);
        let index = self.marks.partition_point(|m| m.at < at);
        self.next_id = self.next_id.saturating_add(1);
        self.marks.insert(index, Mark { id: self.next_id, at, blank });
        Ok(true)
    }

    fn remove(&mut self, buffer: &Buffer, line: usize) -> bool {
        let range = self.on_line(buffer, line);
        let found = !range.is_empty();
        self.marks.drain(range);
        found
    }

    fn lines(&self, buffer: &Buffer) -> Vec<usize> {
        let mut lines: Vec<usize> = self.marks.iter().map(|m| buffer.line_of(m.at)).collect();
        lines.dedup();
        lines
    }

    /// Move the marks through `edits` (made one after the other, each in the places of the text just before it) to the text as `buffer`
    /// now is.
    pub(crate) fn follow(&mut self, buffer: &Buffer, edits: &[Edit]) {
        if self.is_empty() || edits.is_empty() {
            return;
        }
        let changes: Vec<Change> =
            edits.iter().map(|e| Change { start: e.range.start, old: e.range.end.saturating_sub(e.range.start), new: e.text.len() }).collect();
        let mut shift = Shift::default();
        shift.then_in_order(&changes);
        for mark in &mut self.marks {
            // (A place keeps to the text after it: what is typed at a line's start is before the bookmark, so Enter there takes it down
            // with the line's content. A blank line has no content to follow: its bookmark stays where it is.)
            let side = if mark.blank { Side::Before } else { Side::After };
            let at = shift.map(mark.at, side).min(buffer.len());
            (mark.at, mark.blank) = anchor(buffer, buffer.line_of(at));
        }
        self.marks.sort_by_key(|m| (m.at, m.id));
    }

    /// The bookmarks as they are now, to be [`remember`](Self::remember)ed once it is known that they belong to a state that stays.
    pub(crate) fn snapshot(&self) -> Vec<Mark> {
        self.marks.clone()
    }

    /// Keep `marks` as the bookmarks of `state` of the text.
    pub(crate) fn remember(&mut self, state: u64, marks: Vec<Mark>) {
        if let Some(old) = self.states.remove(&state) {
            self.remembered = self.remembered.saturating_sub(old.len());
        }
        if marks.is_empty() {
            return;
        }
        self.remembered = self.remembered.saturating_add(marks.len());
        self.states.insert(state, marks);
        while self.remembered > MAX_REMEMBERED {
            // The oldest state that is not the one just kept.
            let Some(oldest) = self.states.keys().copied().find(|&s| s != state) else { break };
            if let Some(old) = self.states.remove(&oldest) {
                self.remembered = self.remembered.saturating_sub(old.len());
            }
        }
    }

    /// Put the bookmarks that there are back where they were at `state`, the text as `buffer` now is. One made since keeps where the
    /// edits took it, and one removed since does not come back.
    pub(crate) fn restore(&mut self, buffer: &Buffer, state: u64) {
        let Some(then) = self.states.get(&state) else { return };
        let places: std::collections::HashMap<u64, usize> = then.iter().map(|m| (m.id, m.at)).collect();
        for mark in &mut self.marks {
            if let Some(&at) = places.get(&mark.id) {
                (mark.at, mark.blank) = anchor(buffer, buffer.line_of(at.min(buffer.len())));
            }
        }
        self.marks.sort_by_key(|m| (m.at, m.id));
    }

    /// The history of the text is gone: no earlier state will come back.
    pub(crate) fn forget_states(&mut self) {
        self.states.clear();
        self.remembered = 0;
    }

    pub(crate) fn clear(&mut self) -> usize {
        let had = self.marks.len();
        self.marks.clear();
        had
    }
}

impl Editor {
    /// The bookmarked lines (0-based), in order, each once.
    pub fn bookmarked_lines(&self) -> Vec<usize> {
        self.bookmarks.lines(&self.buffer)
    }

    /// Whether `line` has a bookmark.
    pub fn is_bookmarked(&self, line: usize) -> bool {
        !self.bookmarks.on_line(&self.buffer, line).is_empty()
    }

    /// Whether a line after `first` up to `last` has one: what a folded line stands for.
    pub fn has_bookmark_between(&self, first: usize, last: usize) -> bool {
        let Some(next) = self.buffer.line_start(first.saturating_add(1)) else { return false };
        let marks = &self.bookmarks.marks;
        marks.get(marks.partition_point(|m| m.at < next)).is_some_and(|m| self.buffer.line_of(m.at) <= last)
    }

    /// Where the caret goes for the bookmark of `line`: its first character that is not a blank.
    pub fn bookmark_offset(&self, line: usize) -> usize {
        anchor(&self.buffer, line).0
    }

    /// Mark `line`; `false` when it had a bookmark already or there is no such line.
    pub fn add_bookmark(&mut self, line: usize) -> Result<bool, TooManyBookmarks> {
        self.bookmarks.add(&self.buffer, line)
    }

    /// Take the bookmark off `line`; `false` when it had none.
    pub fn remove_bookmark(&mut self, line: usize) -> bool {
        self.bookmarks.remove(&self.buffer, line)
    }

    /// Mark the lines of the carets, or unmark them when every one has a bookmark already. The answer says which (`true`: marked).
    pub fn toggle_bookmarks_at_carets(&mut self) -> Result<bool, TooManyBookmarks> {
        let mut lines: Vec<usize> = self.carets.iter().map(|c| self.buffer.line_of(c.head())).collect();
        lines.sort_unstable();
        lines.dedup();
        if lines.iter().all(|&line| self.is_bookmarked(line)) {
            for line in lines {
                self.remove_bookmark(line);
            }
            return Ok(false);
        }
        for line in lines {
            self.add_bookmark(line)?;
        }
        Ok(true)
    }

    /// Take away every bookmark; how many there were.
    pub fn clear_bookmarks(&mut self) -> usize {
        self.bookmarks.clear()
    }

    /// The bookmarked line after `line`, or the first one when none is further on; `None` when there is no bookmark.
    pub fn next_bookmark(&self, line: usize) -> Option<usize> {
        let lines = self.bookmarked_lines();
        lines.iter().find(|&&l| l > line).or_else(|| lines.first()).copied()
    }

    /// The bookmarked line before `line`, or the last one when none is further back.
    pub fn previous_bookmark(&self, line: usize) -> Option<usize> {
        let lines = self.bookmarked_lines();
        lines.iter().rev().find(|&&l| l < line).or_else(|| lines.last()).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(text: &str, lines: &[usize]) -> Editor {
        let mut editor = Editor::new(text);
        for &line in lines {
            assert_eq!(editor.add_bookmark(line), Ok(true), "line {line}");
        }
        editor
    }

    #[test]
    fn a_bookmark_goes_where_its_line_goes() {
        let mut editor = marked("<a>\n  <b/>\n  <c/>\n</a>\n", &[2]);
        // A line added above moves it down, one deleted above moves it up.
        editor.set_selection(0, 0);
        editor.paste("<!-- note -->\n");
        assert_eq!(editor.bookmarked_lines(), [3]);
        let line = editor.buffer().line_range_with_break(0).unwrap();
        editor.set_selection(line.start, line.end);
        editor.backspace();
        assert_eq!(editor.bookmarked_lines(), [2]);
        // Editing the line itself keeps it: typing at the start of its content, and inside it.
        let at = editor.bookmark_offset(2);
        editor.set_selection(at, at);
        editor.paste("<!---->");
        assert_eq!(editor.bookmarked_lines(), [2]);
        // Enter at the start of the content takes it down with the content.
        editor.set_selection(at, at);
        editor.insert_newline();
        assert_eq!(editor.bookmarked_lines(), [3]);
        assert!(editor.buffer().line_range(3).is_some_and(|r| editor.text()[r].trim_start().starts_with("<!---->")));
    }

    #[test]
    fn a_deleted_line_leaves_its_bookmark_on_the_line_in_its_place_and_undo_gives_it_back() {
        let mut editor = marked("one\ntwo\nthree\nfour\n", &[1, 3]);
        let line = editor.buffer().line_range_with_break(1).unwrap();
        editor.set_selection(line.start, line.end);
        editor.backspace();
        assert_eq!(editor.text(), "one\nthree\nfour\n");
        assert_eq!(editor.bookmarked_lines(), [1, 2]);
        assert!(editor.undo());
        assert_eq!(editor.bookmarked_lines(), [1, 3]);
        assert!(editor.redo());
        assert_eq!(editor.bookmarked_lines(), [1, 2]);
        assert!(editor.undo());
        // Lines joined put two bookmarks on one line; the list has it once, and undo separates them.
        editor.set_selection(3, 9);
        editor.paste(" ");
        assert!(editor.bookmarked_lines().len() <= 2);
        assert!(editor.undo());
        assert_eq!(editor.bookmarked_lines(), [1, 3]);
    }

    #[test]
    fn toggling_the_lines_of_the_carets_and_going_round_them() {
        let mut editor = Editor::new("a\nb\nc\nd\n");
        editor.place_caret(0, false);
        editor.place_caret(4, true);
        assert_eq!(editor.toggle_bookmarks_at_carets(), Ok(true));
        assert_eq!(editor.bookmarked_lines(), [0, 2]);
        assert_eq!(editor.next_bookmark(0), Some(2));
        assert_eq!(editor.next_bookmark(2), Some(0), "wraps round");
        assert_eq!(editor.previous_bookmark(0), Some(2));
        assert_eq!(editor.previous_bookmark(3), Some(2));
        assert!(editor.has_bookmark_between(1, 3));
        assert!(!editor.has_bookmark_between(2, 3), "the line itself does not count");
        assert_eq!(editor.toggle_bookmarks_at_carets(), Ok(false), "both were marked: both are unmarked");
        assert!(editor.bookmarked_lines().is_empty());
        assert_eq!(editor.next_bookmark(0), None);
        assert_eq!(editor.add_bookmark(99), Ok(false));
    }

    #[test]
    fn a_blank_line_keeps_its_bookmark_when_text_is_typed_or_a_break_is_made_on_it() {
        let mut editor = marked("x\n\ny\n", &[1]);
        editor.set_selection(2, 2);
        editor.insert_newline();
        assert_eq!(editor.bookmarked_lines(), [1]);
        editor.paste("z");
        assert_eq!(editor.bookmarked_lines(), [1], "{:?}", editor.text());
    }

    #[test]
    fn there_are_only_so_many_and_loading_a_text_drops_them() {
        let text = "x\n".repeat(MAX_BOOKMARKS + 5);
        let mut editor = Editor::new(&text);
        for line in 0..MAX_BOOKMARKS {
            assert_eq!(editor.add_bookmark(line), Ok(true));
        }
        assert_eq!(editor.add_bookmark(MAX_BOOKMARKS), Err(TooManyBookmarks));
        assert_eq!(editor.clear_bookmarks(), MAX_BOOKMARKS);
        editor.add_bookmark(0).unwrap();
        editor.load("fresh");
        assert!(editor.bookmarked_lines().is_empty());
    }
}
