//! Soft wrap in the view: how many rows each line takes at the current width, and where the rows of the lines on screen start.
//!
//! Wrapping changes nothing in the text; it decides where the view draws it. The rows of one line come from the pure
//! [`xmlcraft_editor::wrap`] functions. Here they are counted for the whole document so the view knows how tall it is and which line a
//! row belongs to:
//!
//! - A line at most `width / tab_width` bytes long fits in one row without being read (no character is wider than a tab).
//! - Other lines are measured a few megabytes per frame, so a large document (or one line of several megabytes) never freezes a
//!   frame; until a line is measured it counts as one row. The lines on screen are always measured first, and what they cost comes off
//!   the frame's share for the others (a line of several megabytes above the screen does not hold up the lines being looked at).
//! - After an edit only the lines that changed are measured again ([`xmlcraft_editor::Editor::changed_lines_since`]); folds hide the
//!   rows of the lines they hide.

use std::collections::HashMap;
use std::sync::Arc;

use xmlcraft_editor::wrap::{Wrapped, row_count, wrap_line};
use xmlcraft_editor::{Editor, Fold};
use xmlcraft_text::Buffer;

/// Lines are never wrapped narrower than this many columns, however narrow the view (a row of three characters helps nobody).
pub(crate) const MIN_WRAP_COLUMNS: usize = 16;

/// How many bytes of text are measured per frame, the lines on screen first. Each line also counts [`LINE_COST`].
const BUDGET_BYTES: usize = 4 * 1024 * 1024;
const LINE_COST: usize = 64;

/// How many lines keep their rows (the lines on screen and around them); more are forgotten, the oldest first.
const KEEP_WRAPS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    width: usize,
    tab_width: usize,
}

/// The rows of every line at one width.
#[derive(Default)]
pub(crate) struct WrapIndex {
    key: Option<Key>,
    /// The editor version the counts are for.
    version: u64,
    /// Rows per line: measured, or an estimate where `measured` is false. Never 0.
    rows: Vec<u32>,
    measured: Vec<bool>,
    /// No line before this one is waiting to be measured.
    pending_from: usize,
    /// The folds the prefix was summed with.
    folds: Vec<Fold>,
    /// `prefix[line]` is how many rows the lines before `line` take; hidden lines take none. One longer than `rows`.
    prefix: Vec<u64>,
    prefix_dirty: bool,
    /// Where the rows start, for the lines that were drawn or moved through lately, with the frame they were last used in.
    wraps: HashMap<usize, (Arc<Wrapped>, u64)>,
    use_count: u64,
    /// The bytes [`Self::wrapped`] read since the last [`Self::measure_some`]: they come off its share.
    read_since_measure: usize,
}

fn as_rows(n: usize) -> u32 {
    u32::try_from(n.max(1)).unwrap_or(u32::MAX)
}

impl WrapIndex {
    pub(crate) fn width(&self) -> usize {
        self.key.map_or(MIN_WRAP_COLUMNS, |k| k.width)
    }

    pub(crate) fn tab_width(&self) -> usize {
        self.key.map_or(4, |k| k.tab_width)
    }

    /// Whether the index has been sized to a view (it has been drawn once).
    pub(crate) fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Bring the index up to the editor's text and folds at the width it has (between frames: keys are handled before drawing).
    pub(crate) fn resync(&mut self, editor: &Editor) {
        if let Some(key) = self.key {
            self.sync(editor, key.width, editor.settings().tab_width);
        }
    }

    /// Bring the index up to the editor's text, folds, `width` (columns) and tab width. Cheap when nothing changed.
    pub(crate) fn sync(&mut self, editor: &Editor, width: usize, tab_width: usize) {
        let key = Key { width: width.max(MIN_WRAP_COLUMNS), tab_width: tab_width.max(1) };
        let buffer = editor.buffer();
        let lines = buffer.line_count();
        if self.key != Some(key) || (self.rows.len() != lines && editor.version() == self.version) {
            self.rebuild(editor, key);
            return;
        }
        if editor.version() != self.version {
            match editor.changed_lines_since(self.version) {
                Some((first, tail)) => self.splice(buffer, first, tail),
                None => {
                    // A version from another text (the editor was replaced): start over.
                    self.rebuild(editor, key);
                    return;
                }
            }
            self.version = editor.version();
            self.prefix_dirty = true;
            if self.rows.len() != lines {
                self.rebuild(editor, key);
                return;
            }
        }
        if self.folds.as_slice() != editor.folds() {
            self.folds = editor.folds().to_vec();
            self.prefix_dirty = true;
        }
    }

    fn rebuild(&mut self, editor: &Editor, key: Key) {
        let buffer = editor.buffer();
        let lines = buffer.line_count();
        self.key = Some(key);
        self.version = editor.version();
        // One row each until measured (asking every line for its length would cost a lookup per line up front).
        self.rows = vec![1; lines];
        self.measured = vec![false; lines];
        self.pending_from = 0;
        self.folds = editor.folds().to_vec();
        self.wraps.clear();
        self.prefix_dirty = true;
    }

    /// The text changed: the old lines `first..old_count - tail` became `first..new_count - tail`.
    fn splice(&mut self, buffer: &Buffer, first: usize, tail: usize) {
        let old = self.rows.len();
        let new = buffer.line_count();
        let first = first.min(old).min(new);
        let tail = tail.min(old - first).min(new - first);
        let (old_end, new_end) = (old - tail, new - tail);
        self.rows.splice(first..old_end, std::iter::repeat_n(1, new_end - first));
        self.measured.splice(first..old_end, std::iter::repeat_n(false, new_end - first));
        self.pending_from = self.pending_from.min(first);
        // The rows kept for lines that did not change move with them.
        let shift = new as isize - old as isize;
        self.wraps = std::mem::take(&mut self.wraps)
            .into_iter()
            .filter_map(|(line, wrap)| {
                if line < first {
                    Some((line, wrap))
                } else if line >= old_end {
                    line.checked_add_signed(shift).map(|line| (line, wrap))
                } else {
                    None
                }
            })
            .collect();
    }

    /// How many rows `text` takes, without keeping where they start.
    fn count(&self, text: &str) -> u32 {
        let (width, tab) = (self.width(), self.tab_width());
        if text.len().saturating_mul(tab) <= width {
            return 1;
        }
        as_rows(row_count(text, width, tab))
    }

    /// Whether every line before `line` has been measured (the first row of `line` is exact).
    pub(crate) fn measured_before(&self, line: usize) -> bool {
        self.pending_from >= line.min(self.rows.len())
    }

    /// Measure lines that are still estimates, from the top, until about [`BUDGET_BYTES`] have been read, less what the lines on screen
    /// read through [`Self::wrapped`] since the last call (measure those first). Returns whether some are left (the caller asks for
    /// another frame).
    pub(crate) fn measure_some(&mut self, buffer: &Buffer) -> bool {
        let (width, tab) = (self.width(), self.tab_width());
        let mut budget = BUDGET_BYTES.saturating_sub(std::mem::take(&mut self.read_since_measure));
        if budget == 0 {
            return self.pending_from < self.rows.len();
        }
        while self.pending_from < self.rows.len() {
            let line = self.pending_from;
            if !self.measured.get(line).copied().unwrap_or(true) {
                let len = buffer.line_range(line).map_or(0, |r| r.len());
                let rows = if len.saturating_mul(tab) <= width {
                    1
                } else {
                    // A line longer than what is left is still measured whole (it is never split), but only at the start of a frame's
                    // share that the lines on screen did not touch, so one frame reads at most one such line.
                    if len > budget && budget < BUDGET_BYTES {
                        return true;
                    }
                    budget = budget.saturating_sub(len);
                    self.count(&buffer.line_text(line).unwrap_or_default())
                };
                self.set_rows(line, rows);
            }
            budget = budget.saturating_sub(LINE_COST);
            self.pending_from += 1;
            if budget == 0 {
                break;
            }
        }
        self.pending_from < self.rows.len()
    }

    fn set_rows(&mut self, line: usize, rows: u32) {
        if let Some(slot) = self.rows.get_mut(line)
            && *slot != rows
        {
            *slot = rows;
            self.prefix_dirty = true;
        }
        if let Some(measured) = self.measured.get_mut(line) {
            *measured = true;
        }
    }

    /// Where the rows of `line` start (measuring it, and keeping the answer for the next frames).
    pub(crate) fn wrapped(&mut self, buffer: &Buffer, line: usize) -> Arc<Wrapped> {
        self.use_count = self.use_count.wrapping_add(1);
        let now = self.use_count;
        if let Some((wrap, used)) = self.wraps.get_mut(&line) {
            *used = now;
            return wrap.clone();
        }
        let text = buffer.line_text(line).unwrap_or_default();
        self.read_since_measure = self.read_since_measure.saturating_add(text.len()).saturating_add(LINE_COST);
        let wrap = Arc::new(wrap_line(&text, self.width(), self.tab_width()));
        self.set_rows(line, as_rows(wrap.rows.len()));
        if self.wraps.len() >= KEEP_WRAPS {
            // Forget the half used longest ago.
            let mut uses: Vec<u64> = self.wraps.values().map(|(_, used)| *used).collect();
            uses.sort_unstable();
            let cut = uses.get(uses.len() / 2).copied().unwrap_or(0);
            self.wraps.retain(|_, (_, used)| *used > cut);
        }
        self.wraps.insert(line, (wrap.clone(), now));
        wrap
    }

    fn ensure_prefix(&mut self, editor: &Editor) {
        if !self.prefix_dirty && self.prefix.len() == self.rows.len() + 1 {
            return;
        }
        let folded = !editor.folds().is_empty();
        self.prefix.clear();
        self.prefix.reserve(self.rows.len() + 1);
        let mut total = 0u64;
        self.prefix.push(0);
        for (line, rows) in self.rows.iter().enumerate() {
            if !(folded && editor.is_line_hidden(line)) {
                total = total.saturating_add(u64::from(*rows));
            }
            self.prefix.push(total);
        }
        self.prefix_dirty = false;
    }

    /// How many rows the document takes.
    pub(crate) fn total_rows(&mut self, editor: &Editor) -> usize {
        self.ensure_prefix(editor);
        usize::try_from(self.prefix.last().copied().unwrap_or(0)).unwrap_or(usize::MAX).max(1)
    }

    /// The first row of `line` (for a hidden line, the row after the line that stands for its fold).
    pub(crate) fn first_row(&mut self, editor: &Editor, line: usize) -> usize {
        self.ensure_prefix(editor);
        let at = line.min(self.prefix.len().saturating_sub(1));
        usize::try_from(self.prefix.get(at).copied().unwrap_or(0)).unwrap_or(usize::MAX)
    }

    /// The line on row `row` and which of its rows that is (a row past the end is the last row).
    pub(crate) fn locate(&mut self, editor: &Editor, row: usize) -> (usize, usize) {
        self.ensure_prefix(editor);
        let total = self.prefix.last().copied().unwrap_or(0);
        if total == 0 || self.rows.is_empty() {
            return (0, 0);
        }
        let row = (row as u64).min(total - 1);
        // The last line whose first row is at or before `row`: a hidden line has as many rows before it as the next one, so the
        // last of a run of equal sums is the line that is shown.
        let line = self.prefix.partition_point(|p| *p <= row).saturating_sub(1).min(self.rows.len() - 1);
        let sub = row - self.prefix.get(line).copied().unwrap_or(0);
        (line, usize::try_from(sub).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(editor: &Editor, width: usize) -> WrapIndex {
        let mut index = WrapIndex::default();
        index.sync(editor, width, 4);
        while index.measure_some(editor.buffer()) {}
        index
    }

    #[test]
    fn rows_add_up_and_map_both_ways() {
        // Width 16: the second line (40 letters) takes three rows.
        let editor = Editor::new(&format!("short\n{}\nend", "a".repeat(40)));
        let mut index = index(&editor, 16);
        assert_eq!(index.total_rows(&editor), 5);
        assert_eq!(index.first_row(&editor, 1), 1);
        assert_eq!(index.first_row(&editor, 2), 4);
        assert_eq!(index.locate(&editor, 0), (0, 0));
        assert_eq!(index.locate(&editor, 3), (1, 2));
        assert_eq!(index.locate(&editor, 4), (2, 0));
        assert_eq!(index.locate(&editor, 99), (2, 0), "past the end: the last row");
    }

    #[test]
    fn a_narrow_view_still_wraps_at_the_minimum() {
        let editor = Editor::new(&"a".repeat(32));
        let mut index = index(&editor, 0);
        assert_eq!(index.width(), MIN_WRAP_COLUMNS);
        assert_eq!(index.total_rows(&editor), 2);
    }

    #[test]
    fn an_edit_measures_only_the_lines_it_changed() {
        let mut editor = Editor::new(&format!("{}\nb\n{}", "a".repeat(40), "c".repeat(40)));
        let mut index = index(&editor, 16);
        assert_eq!(index.total_rows(&editor), 7);
        let kept = index.wrapped(editor.buffer(), 2);
        assert_eq!(index.wrapped(editor.buffer(), 1).rows.len(), 1);
        editor.set_selection(41, 41); // the start of `b`
        editor.type_text(&"b".repeat(20));
        index.sync(&editor, 16, 4);
        assert_eq!(index.measured, [true, false, true], "only the line typed in waits to be measured");
        assert!(Arc::ptr_eq(&kept, &index.wrapped(editor.buffer(), 2)), "the last line kept its rows");
        assert_eq!(index.wrapped(editor.buffer(), 1).rows.len(), 2, "the line typed in is cut again, not taken from before");
        while index.measure_some(editor.buffer()) {}
        assert_eq!(index.total_rows(&editor), 8);
        // A line break typed in the middle: one line becomes two.
        editor.set_selection(45, 45);
        editor.type_text("\n");
        index.sync(&editor, 16, 4);
        while index.measure_some(editor.buffer()) {}
        assert_eq!(index.rows.len(), 4);
        assert_eq!(index.total_rows(&editor), 9, "21 letters (2 rows) became 4 (1 row) and 17 (2 rows)");
    }

    #[test]
    fn the_lines_on_screen_are_measured_first_and_the_rest_waits_for_what_is_left() {
        // A line of 1 MB above the screen, and one of nearly 4 MB on it.
        let above = "word ".repeat(200_000);
        let shown = "word ".repeat(780_000);
        let editor = Editor::new(&format!("{above}\n{shown}"));
        let mut index = WrapIndex::default();
        index.sync(&editor, 80, 4);
        // The view measures the line on screen, then gives the rest of the frame's share to the others: not enough for the line above.
        assert!(index.wrapped(editor.buffer(), 1).rows.len() > 1);
        assert!(index.measure_some(editor.buffer()), "more to measure");
        assert_eq!(index.measured, [false, true], "the line above waits for the next frame");
        // A frame that only draws lines already measured has its whole share for it.
        index.wrapped(editor.buffer(), 1);
        assert!(!index.measure_some(editor.buffer()));
        assert_eq!(index.measured, [true, true]);
        assert!(index.measured_before(1));
    }

    #[test]
    fn folded_lines_take_no_rows() {
        let mut editor = Editor::new(&format!("a\n{}\nc\nd", "b".repeat(40)));
        let mut index = index(&editor, 16);
        assert_eq!(index.total_rows(&editor), 6);
        editor.fold_lines(0, 2);
        index.sync(&editor, 16, 4);
        assert_eq!(index.total_rows(&editor), 2, "line 0 and line 3");
        assert_eq!(index.locate(&editor, 1), (3, 0));
    }

    #[test]
    fn a_huge_line_is_measured_over_frames_and_never_panics() {
        let line = "<item>text</item>".repeat(120_000); // 2 MB
        let editor = Editor::new(&format!("{line}\n{line}\n{line}"));
        let mut index = WrapIndex::default();
        index.sync(&editor, 80, 4);
        let mut frames = 1;
        while index.measure_some(editor.buffer()) {
            frames += 1;
            assert!(frames < 10);
        }
        assert!(frames >= 2, "six megabytes are more than one frame's share");
        assert!(index.total_rows(&editor) > 3 * 20_000);
        let (line, sub) = index.locate(&editor, usize::MAX);
        assert_eq!(line, 2);
        assert!(sub > 0);
    }

    #[test]
    fn an_empty_document_has_one_row() {
        let editor = Editor::new("");
        let mut index = index(&editor, 40);
        assert_eq!(index.total_rows(&editor), 1);
        assert_eq!(index.locate(&editor, 5), (0, 0));
        assert_eq!(index.wrapped(editor.buffer(), 7).rows.len(), 1, "a line past the end is empty");
    }
}
