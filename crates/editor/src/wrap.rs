//! Soft wrap: where a line is cut into rows so that it fits a width, without changing the text.
//!
//! Wrapping is a view of the text and nothing else: the rows are byte ranges of the line, one after the other, and putting them back
//! together gives the line. The functions here are pure and total (any text, any width, including zero), so the view and its tests
//! share one answer.
//!
//! - Widths are display columns, measured as the view draws them ([`char_width`]): a tab goes to the next tab stop of the whole line
//!   (so it is as wide as it would be without wrapping), a wide character (CJK) takes two columns, a combining mark none, a control
//!   character one.
//! - A row ends at a word boundary when one is in the row (after a space, after `>` or `,` or `;`, before `<`, beside a wide
//!   character), else in the middle of a word, and never inside a character cluster (a letter and its accents, an emoji sequence).
//! - The spaces and tabs between two words hang past the width at the end of a row, so the next row starts with the next word and
//!   not with a blank; a run of blanks hangs as long as it reaches at most one more row's width past the edge (a longer run, which
//!   shows nothing, is cut like a word).
//! - Continuation rows are indented like the line's own first character (a view-only indent) when that indent is at most half of the
//!   width.

use unicode_segmentation::GraphemeCursor;

use crate::motion::char_width;

/// The editor never wraps lines narrower than this many columns, however narrow the view (a row of three characters helps nobody).
/// The view and the `doc_wrap` tool both use it.
pub const MIN_WRAP_COLUMNS: usize = 16;

/// Where a row starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapRow {
    /// Byte offset in the line.
    pub start: usize,
    /// The display column (of the whole line) the row starts at: a tab in the row stops where it does in the line.
    pub column: usize,
}

/// A line cut into rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrapped {
    /// The rows, in order; the first starts at byte 0. Never empty.
    pub rows: Vec<WrapRow>,
    /// How many columns the rows after the first are drawn to the right (the line's own indent, or 0).
    pub indent: usize,
}

impl Wrapped {
    /// The row that `byte` is on: the last row that starts at or before it (a byte where a row starts is on that row, not at the end
    /// of the one before).
    pub fn row_of(&self, byte: usize) -> usize {
        self.rows.partition_point(|row| row.start <= byte).saturating_sub(1)
    }

    /// The bytes of row `row` in a line of `line_len` bytes (an empty range at the end for a row past the last).
    pub fn range(&self, row: usize, line_len: usize) -> std::ops::Range<usize> {
        let start = self.rows.get(row).map_or(line_len, |r| r.start).min(line_len);
        let end = self.rows.get(row.saturating_add(1)).map_or(line_len, |r| r.start).clamp(start, line_len);
        start..end
    }
}

/// The end of the character cluster that starts at `at` (`at` is on a cluster boundary of `text`), or `text.len()` at the end.
///
/// Two ASCII characters in a row are two clusters (only CR LF would join, and a line holds no line break), so the common case does
/// not ask the segmenter.
fn cluster_end(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let Some(&b) = bytes.get(at) else { return text.len() };
    if b.is_ascii() && bytes.get(at.saturating_add(1)).is_none_or(|next| next.is_ascii()) {
        return at.saturating_add(1);
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    match cursor.next_boundary(text, 0) {
        Ok(Some(end)) if end > at => end,
        // Not expected with the whole text at hand; one character is always a safe step.
        _ => next_char_boundary(text, at),
    }
}

fn next_char_boundary(text: &str, at: usize) -> usize {
    let mut next = at.saturating_add(1);
    while next < text.len() && !text.is_char_boundary(next) {
        next += 1;
    }
    next.min(text.len())
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Whether a row may end between a cluster whose base (first) character is `before` and one starting with `after`.
fn may_break_between(before: char, after: char) -> bool {
    if is_blank(after) {
        return false;
    }
    is_blank(before) || matches!(before, '>' | ',' | ';') || after == '<' || is_wide(before) || is_wide(after)
}

/// A character drawn two columns wide (CJK): text in those scripts may wrap between any two of them.
fn is_wide(c: char) -> bool {
    !is_blank(c) && char_width(c, 0, 1) == 2
}

/// The columns of the line's leading spaces and tabs.
fn leading_columns(text: &str, tab_width: usize) -> usize {
    let mut column = 0usize;
    for c in text.chars().take_while(|c| is_blank(*c)) {
        column = column.saturating_add(char_width(c, column, tab_width));
    }
    column
}

/// The indent of a line's continuation rows: its own indent, when that leaves at least half of `width` for the text.
pub fn continuation_indent(text: &str, width: usize, tab_width: usize) -> usize {
    let width = width.max(1);
    let lead = leading_columns(text, tab_width);
    if lead <= width / 2 { lead } else { 0 }
}

/// Walk the rows of `text` at `width` columns, calling `row` with the start of every row after the first; `row` returns `false` to
/// stop early. Returns the continuation indent.
fn for_each_break(text: &str, width: usize, tab_width: usize, mut row: impl FnMut(WrapRow) -> bool) -> usize {
    let width = width.max(1);
    let tab = tab_width.max(1);
    let indent = continuation_indent(text, width, tab);
    // The first row has the whole width; the others start after the indent.
    let mut available = width;
    let mut row_start = WrapRow { start: 0, column: 0 };
    let mut column = 0usize;
    // The last place in the current row where it may end (after its first cluster).
    let mut last_break: Option<WrapRow> = None;
    // The base character of the cluster before (its first: an accent, a variation selector or a joiner after it does not change
    // where a row may end).
    let mut before: Option<char> = None;
    // Where the current run of blanks started: its byte and column (`None` after anything else).
    let mut blank_run: Option<(usize, usize)> = None;
    let mut at = 0usize;
    while at < text.len() {
        let end = cluster_end(text, at);
        let cluster = text.get(at..end).unwrap_or_default();
        let mut cluster_width = 0usize;
        for c in cluster.chars() {
            cluster_width = cluster_width.saturating_add(char_width(c, column.saturating_add(cluster_width), tab));
        }
        let first = cluster.chars().next().unwrap_or(' ');
        let run = if is_blank(first) { *blank_run.get_or_insert((at, column)) } else { (at, column) };
        blank_run = is_blank(first).then_some(run);
        if at > row_start.start && before.is_some_and(|b| may_break_between(b, first)) {
            last_break = Some(WrapRow { start: at, column });
        }
        let used = column.saturating_sub(row_start.column);
        let overflows = used.saturating_add(cluster_width) > available;
        let continuation = width.saturating_sub(indent).max(1);
        // The blanks between two words hang past the edge (when the row's text before them fits), so the next row starts with the
        // next word: the first always, the rest while they reach at most `continuation` columns past the edge.
        let hangs = is_blank(first)
            && run.1.saturating_sub(row_start.column) <= available
            && (run.0 == at || used.saturating_add(cluster_width) <= available.saturating_add(continuation));
        if overflows && at > row_start.start && !hangs {
            // At the last word boundary, unless what moves down with it would not fit the next row either.
            let next = match last_break {
                Some(b) if column.saturating_sub(b.column).saturating_add(cluster_width) <= continuation => b,
                _ => WrapRow { start: at, column },
            };
            if !row(next) {
                return indent;
            }
            row_start = next;
            available = continuation;
            last_break = None;
        }
        column = column.saturating_add(cluster_width);
        before = Some(first);
        at = end;
    }
    indent
}

/// `text` (a line without its line break) cut into rows of at most `width` display columns (see the module documentation).
pub fn wrap_line(text: &str, width: usize, tab_width: usize) -> Wrapped {
    let mut rows = vec![WrapRow { start: 0, column: 0 }];
    let indent = for_each_break(text, width, tab_width, |row| {
        rows.push(row);
        true
    });
    Wrapped { rows, indent }
}

/// How many rows [`wrap_line`] cuts `text` into, without keeping them.
pub fn row_count(text: &str, width: usize, tab_width: usize) -> usize {
    let mut count = 1usize;
    for_each_break(text, width, tab_width, |_| {
        count = count.saturating_add(1);
        true
    });
    count
}

/// The display columns from the start of a row to `byte` (a byte offset in `row_text`, the row's text), when the row starts at the
/// line's column `start_column`.
pub fn column_in_row(row_text: &str, start_column: usize, byte: usize, tab_width: usize) -> usize {
    let mut column = start_column;
    for (at, c) in row_text.char_indices() {
        if at >= byte {
            break;
        }
        column = column.saturating_add(char_width(c, column, tab_width));
    }
    column.saturating_sub(start_column)
}

/// The byte offset in `row_text` whose column from the row's start is nearest to `goal` without passing a cluster that straddles
/// it by more than half; on a cluster boundary. Past the row's end: its end.
pub fn byte_at_column_in_row(row_text: &str, start_column: usize, goal: usize, tab_width: usize) -> usize {
    let mut column = start_column;
    let mut at = 0usize;
    while at < row_text.len() {
        let end = cluster_end(row_text, at);
        let mut width = 0usize;
        for c in row_text.get(at..end).unwrap_or_default().chars() {
            width = width.saturating_add(char_width(c, column.saturating_add(width), tab_width));
        }
        let used = column.saturating_sub(start_column);
        if used.saturating_add(width) > goal {
            return if goal.saturating_sub(used).saturating_mul(2) > width && width > 0 { end } else { at };
        }
        column = column.saturating_add(width);
        at = end;
    }
    row_text.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The rows of `text` as strings.
    fn rows(text: &str, width: usize) -> Vec<String> {
        let wrapped = wrap_line(text, width, 4);
        (0..wrapped.rows.len()).map(|i| text[wrapped.range(i, text.len())].to_owned()).collect()
    }

    #[test]
    fn short_lines_are_one_row() {
        assert_eq!(rows("", 10), [""]);
        assert_eq!(rows("hello", 10), ["hello"]);
        assert_eq!(rows("hello", 5), ["hello"], "exactly the width fits");
        assert_eq!(row_count("hello", 5, 4), 1);
    }

    #[test]
    fn words_wrap_at_spaces_and_one_space_hangs() {
        assert_eq!(rows("hello world again", 8), ["hello ", "world ", "again"]);
        assert_eq!(rows("aa bb cc dd", 5), ["aa bb ", "cc dd"]);
        assert_eq!(row_count("aa bb cc dd", 5, 4), 2);
    }

    #[test]
    fn the_blanks_between_two_words_hang_and_the_next_row_starts_with_the_word() {
        assert_eq!(rows("a   b", 2), ["a   ", "b"]);
        assert_eq!(rows("aaa  bbb  ccc", 4), ["aaa  ", "bbb  ", "ccc"]);
        assert_eq!(rows("ab 	 cd", 3), ["ab 	 ", "cd"]);
        // A run longer than one more row past the edge shows nothing: it is cut like a word.
        assert_eq!(rows("a          b", 4), ["a       ", "   b"]);
    }

    #[test]
    fn an_accent_or_a_selector_after_a_character_keeps_its_break() {
        // `>` with a combining mark is still a place to break after.
        assert_eq!(rows("ab>\u{301}cdef", 4), ["ab>\u{301}", "cdef"]);
        // A wide character with a variation selector still breaks before the text after it.
        assert_eq!(rows("x日\u{FE0F}abc", 4), ["x日\u{FE0F}", "abc"]);
    }

    #[test]
    fn a_word_longer_than_the_width_is_cut_mid_word() {
        assert_eq!(rows("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows("ab abcdefghij", 4), ["ab ", "abcd", "efgh", "ij"]);
    }

    #[test]
    fn markup_wraps_between_tags_and_after_commas() {
        assert_eq!(rows("<a><b>text</b></a>", 8), ["<a><b>", "text</b>", "</a>"]);
        assert_eq!(rows("[1,2,3,4,5]", 6), ["[1,2,", "3,4,5]"]);
    }

    #[test]
    fn continuation_rows_take_the_line_indent() {
        let wrapped = wrap_line("    aaa bbb ccc ddd", 12, 4);
        assert_eq!(wrapped.indent, 4);
        // The first row has 12 columns, the others 8.
        assert_eq!(rows("    aaa bbb ccc ddd", 12), ["    aaa bbb ", "ccc ddd"]);
        // An indent over half the width is not repeated.
        assert_eq!(wrap_line("          x y", 12, 4).indent, 0);
        assert_eq!(continuation_indent("\tx", 20, 4), 4, "a tab counts to its stop");
    }

    #[test]
    fn wide_characters_count_two_columns_and_may_break_anywhere() {
        // Five wide characters are ten columns: four columns hold two.
        assert_eq!(rows("日本語の本", 4), ["日本", "語の", "本"]);
        // A wide character never goes alone past the edge of a row that has room for nothing: one per row at width 1.
        assert_eq!(rows("日本", 1), ["日", "本"]);
    }

    #[test]
    fn clusters_are_never_cut() {
        // e + combining acute is one cluster of one column; a flag is two regional indicators.
        let text = "e\u{301}e\u{301}e\u{301}\u{1F1E9}\u{1F1EA}x";
        let wrapped = wrap_line(text, 1, 4);
        for row in &wrapped.rows {
            assert!(text.is_char_boundary(row.start));
        }
        assert_eq!(rows(text, 1), ["e\u{301}", "e\u{301}", "e\u{301}", "\u{1F1E9}\u{1F1EA}", "x"]);
    }

    #[test]
    fn tabs_count_to_their_stop_in_the_line() {
        // `a` then a tab to column 4, `b`, a tab to 8 (it hangs past the width of 6), and `c` on the next row at column 8.
        let wrapped = wrap_line("a\tb\tc", 6, 4);
        assert_eq!(wrapped.rows, [WrapRow { start: 0, column: 0 }, WrapRow { start: 4, column: 8 }]);
        // `ab` then a tab and `cdef`: the tab fits, so `cdef` moves down and its columns are those of the line.
        let wrapped = wrap_line("ab\tcdefgh", 6, 4);
        assert_eq!(wrapped.rows, [WrapRow { start: 0, column: 0 }, WrapRow { start: 3, column: 4 }]);
    }

    #[test]
    fn zero_width_is_one_column() {
        assert_eq!(rows("abc", 0), ["a", "b", "c"]);
        assert_eq!(row_count("abc", 0, 0), 3);
    }

    #[test]
    fn row_of_and_ranges() {
        let wrapped = wrap_line("abcdefghij", 4, 4);
        assert_eq!(wrapped.row_of(0), 0);
        assert_eq!(wrapped.row_of(3), 0);
        assert_eq!(wrapped.row_of(4), 1, "a row's first byte is on that row");
        assert_eq!(wrapped.row_of(10), 2);
        assert_eq!(wrapped.range(2, 10), 8..10);
        assert_eq!(wrapped.range(9, 10), 10..10, "past the last row: empty at the end");
    }

    #[test]
    fn columns_in_a_row() {
        assert_eq!(column_in_row("ab日c", 0, 5, 4), 4);
        assert_eq!(column_in_row("\tx", 2, 1, 4), 2, "a tab from column 2 goes to 4");
        assert_eq!(byte_at_column_in_row("ab日c", 0, 3, 4), 2, "half-way into the wide character: its start");
        assert_eq!(byte_at_column_in_row("ab日c", 0, 4, 4), 5);
        assert_eq!(byte_at_column_in_row("ab日c", 0, 2, 4), 2);
        assert_eq!(byte_at_column_in_row("ab", 0, 99, 4), 2, "past the end: the end");
        assert_eq!(byte_at_column_in_row("e\u{301}x", 0, 1, 4), 3, "after the cluster, not inside it");
    }

    #[test]
    fn a_long_line_wraps_quickly() {
        let line = "<item name=\"x\">value</item>".repeat(80_000); // about 2 MB
        let start = std::time::Instant::now();
        let count = row_count(&line, 120, 4);
        assert!(count > 10_000);
        // Generous even for a debug build on a busy machine; the release build takes a few milliseconds.
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    /// The display width of `text` starting at column `from` of its line.
    fn width_of(text: &str, from: usize) -> usize {
        let mut column = from;
        for c in text.chars() {
            column += char_width(c, column, 4);
        }
        column - from
    }

    /// Where the blanks at the end of `text` start (`text.len()` when it ends with something else).
    fn trailing_blanks_start(text: &str) -> usize {
        let mut kept = text.len();
        let mut at = 0;
        while at < text.len() {
            if text[at..].starts_with([' ', '\t']) {
                kept = kept.min(at);
            } else {
                kept = text.len();
            }
            at = cluster_end(text, at);
        }
        kept
    }

    fn clusters(text: &str) -> usize {
        let mut n = 0;
        let mut at = 0;
        while at < text.len() {
            at = cluster_end(text, at);
            n += 1;
        }
        n
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn rows_rebuild_the_line_fit_the_width_and_break_on_clusters(
            text in "([a-z <>,\t]|日|e\u{301}|\u{1F1E9}\u{1F1EA}|\u{200D}|x){0,80}",
            width in 0usize..30,
        ) {
            let wrapped = wrap_line(&text, width, 4);
            prop_assert!(!wrapped.rows.is_empty());
            prop_assert_eq!(wrapped.rows.first().map(|r| r.start), Some(0));
            prop_assert_eq!(wrapped.rows.len(), row_count(&text, width, 4));
            prop_assert_eq!(&wrapped, &wrap_line(&text, width, 4), "the same answer every time");
            let mut rebuilt = String::new();
            for (i, row) in wrapped.rows.iter().enumerate() {
                let range = wrapped.range(i, text.len());
                prop_assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
                prop_assert!(i == 0 || !range.is_empty(), "no empty row after the first");
                // A row starts on a cluster boundary: the clusters of the line up to it are the clusters of the text before it.
                let before = &text[..range.start];
                prop_assert_eq!(clusters(before) + clusters(&text[range.start..]), clusters(&text));
                prop_assert_eq!(width_of(before, 0), row.column, "the row knows its column");
                let piece = &text[range.clone()];
                rebuilt.push_str(piece);
                let available = if i == 0 { width.max(1) } else { width.max(1) - wrapped.indent };
                let drawn = width_of(piece, row.column);
                // The row without the blanks that hang at its end.
                let kept = trailing_blanks_start(piece);
                let text_part = &piece[..kept];
                let continuation = (width.max(1) - wrapped.indent).max(1);
                // The text fits, or it is one cluster that fits nowhere.
                prop_assert!(
                    width_of(text_part, row.column) <= available || clusters(text_part) <= 1,
                    "row {:?} is {} columns of {}", piece, width_of(text_part, row.column), available
                );
                // The blanks after it reach at most one more row past the edge (the first of them always hangs).
                if clusters(&piece[kept..]) > 1 {
                    prop_assert!(drawn <= available + continuation, "row {:?} hangs {} columns past {}", piece, drawn, available);
                }
                // A row starts with a blank only where the row before could take no more: a run of blanks too long to hang, or one
                // cluster wider than the row.
                if i > 0 && piece.starts_with([' ', '\t']) {
                    let prev = &text[wrapped.range(i - 1, text.len())];
                    let prev_row = wrapped.rows[i - 1];
                    let prev_available = if i == 1 { width.max(1) } else { width.max(1) - wrapped.indent };
                    // The blank that did not hang would have reached past `continuation` (a tab is up to 4 columns).
                    let full = width_of(prev, prev_row.column) + 4 > prev_available + continuation;
                    prop_assert!(full || clusters(prev) == 1, "row {:?} starts with a blank after {:?}", piece, prev);
                }
            }
            prop_assert_eq!(rebuilt, text);
        }

        #[test]
        fn any_text_any_width_never_panics(text in "\\PC{0,64}", width in 0usize..8, tab in 0usize..9) {
            let wrapped = wrap_line(&text, width, tab);
            for row in &wrapped.rows {
                prop_assert!(text.is_char_boundary(row.start));
            }
            let row_text = &text[wrapped.range(0, text.len())];
            for goal in 0..12 {
                let at = byte_at_column_in_row(row_text, 0, goal, tab);
                prop_assert!(row_text.is_char_boundary(at));
                let _ = column_in_row(row_text, 0, at, tab);
            }
        }
    }
}
