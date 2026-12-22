//! What View ▸ Show Whitespace and View ▸ Indentation Guides show, worked out from the text: which characters are blanks, how a line
//! ends, how deep it is indented and where the guides stand. Only the lines that are asked about are read (and of an indent at most
//! [`MAX_INDENT_BYTES`], of a run of blank lines at most [`MAX_BLANK_SCAN`] each way), so the cost does not grow with the document.

use std::collections::HashMap;
use std::ops::Range;

use xmlcraft_text::Buffer;
use xmlcraft_text::eol::Eol;

use crate::motion::char_width;

/// The most bytes of one line's leading blanks that are read: a deeper indent counts as this deep.
pub const MAX_INDENT_BYTES: usize = 1024;
/// How many lines a run of blank lines is followed up and down, to find the indentation around it.
pub const MAX_BLANK_SCAN: usize = 200;
/// How many lines a block is followed to the lines on screen: a caret further off than this highlights no guide.
pub const MAX_BLOCK_SCAN: usize = 4000;

/// A blank that is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blank {
    Space,
    Tab,
    /// A no-break space, an em space, an ideographic space and the other Unicode spaces: they look like a space and are not one to
    /// XML, so they are drawn differently.
    Other,
}

impl Blank {
    pub fn of(c: char) -> Option<Self> {
        match c {
            ' ' => Some(Self::Space),
            '\t' => Some(Self::Tab),
            '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => Some(Self::Other),
            _ => None,
        }
    }
}

/// How line `line` ends: `None` for the last line of a text that does not end with a break. (A lone `\r` breaks no line here.)
pub fn line_end(buffer: &Buffer, line: usize) -> Option<Eol> {
    let text = buffer.line_range(line)?;
    let with_break = buffer.line_range_with_break(line)?;
    match with_break.end.saturating_sub(text.end) {
        0 => None,
        1 => Some(Eol::Lf),
        _ => Some(Eol::CrLf),
    }
}

/// The display columns of the spaces and tabs that `line` starts with, or `None` when there is nothing else on it (or no such line).
pub fn indent_columns(buffer: &Buffer, line: usize, tab_width: usize) -> Option<usize> {
    let range = buffer.line_range(line)?;
    let mut column = 0usize;
    let limit = range.end.min(range.start.saturating_add(MAX_INDENT_BYTES));
    for at in range.start..limit {
        match buffer.byte(at) {
            Some(b' ') => column = column.saturating_add(1),
            Some(b'\t') => column = column.saturating_add(char_width('\t', column, tab_width)),
            _ => return Some(column),
        }
    }
    // Blank up to the cap: a line of nothing else, or an indent deeper than anyone writes.
    (limit < range.end).then_some(column)
}

/// The columns one level of indentation is: a tab's width where tabs indent, else the indent size.
pub fn guide_step(tab_width: usize, indent_size: usize, use_tabs: bool) -> usize {
    if use_tabs { tab_width } else { indent_size }.max(1)
}

/// The indentation of a text's lines, for drawing guides. It remembers what it has read, so make one for each drawing.
pub struct Indentation<'a> {
    buffer: &'a Buffer,
    tab_width: usize,
    step: usize,
    lines: HashMap<usize, Option<usize>>,
    /// A run of blank lines that has been measured, and its level.
    blank: Option<(Range<usize>, usize)>,
}

impl<'a> Indentation<'a> {
    pub fn new(buffer: &'a Buffer, tab_width: usize, step: usize) -> Self {
        Self { buffer, tab_width: tab_width.max(1), step: step.max(1), lines: HashMap::new(), blank: None }
    }

    /// The columns one level of indentation is.
    pub fn step(&self) -> usize {
        self.step
    }

    fn own(&mut self, line: usize) -> Option<usize> {
        let (buffer, tab) = (self.buffer, self.tab_width);
        *self.lines.entry(line).or_insert_with(|| indent_columns(buffer, line, tab))
    }

    /// How deep `line` is, in columns: its own indent, and for a blank line what the lines around it say. Between lines of one depth it
    /// is that depth; where a block opens or closes there, it is one level more than the shallower side and no more than the deeper.
    pub fn level(&mut self, line: usize) -> usize {
        if let Some(indent) = self.own(line) {
            return indent;
        }
        if let Some((run, level)) = &self.blank
            && run.contains(&line)
        {
            return *level;
        }
        let count = self.buffer.line_count();
        if line >= count {
            return 0;
        }
        let mut top = line;
        let mut above = None;
        for _ in 0..MAX_BLANK_SCAN {
            let Some(previous) = top.checked_sub(1) else { break };
            match self.own(previous) {
                Some(indent) => {
                    above = Some(indent);
                    break;
                }
                None => top = previous,
            }
        }
        let mut bottom = line.saturating_add(1);
        let mut below = None;
        for _ in 0..MAX_BLANK_SCAN {
            if bottom >= count {
                break;
            }
            match self.own(bottom) {
                Some(indent) => {
                    below = Some(indent);
                    break;
                }
                None => bottom = bottom.saturating_add(1),
            }
        }
        let level = match (above, below) {
            (Some(a), Some(b)) if a == b => a,
            (Some(a), Some(b)) => a.min(b).saturating_add(self.step).min(a.max(b)),
            _ => 0,
        };
        self.blank = Some((top..bottom, level));
        level
    }

    /// The guide of the block the caret's line is in (or opens, or closes): its column, and which of the lines `shown` it runs along.
    /// `None` at the top level, and when the block does not reach the lines shown.
    pub fn active_guide(&mut self, caret_line: usize, shown: Range<usize>) -> Option<(usize, Range<usize>)> {
        let count = self.buffer.line_count();
        let shown = shown.start.min(count)..shown.end.min(count);
        if caret_line >= count || shown.is_empty() {
            return None;
        }
        let own = self.level(caret_line);
        let next = caret_line.saturating_add(1);
        let after = if next < count { self.level(next) } else { 0 };
        let before = caret_line.checked_sub(1).map_or(0, |previous| self.level(previous));
        // The line that opens a block shows the guide of its content, and so does the line that closes it.
        let (depth, anchor) = if after > own {
            (after, next)
        } else if before > own {
            (before, caret_line.saturating_sub(1))
        } else {
            (own, caret_line)
        };
        if depth == 0 {
            return None;
        }
        let column = (depth - 1) / self.step * self.step;
        // The block is the unbroken run of lines around the anchor that are deeper than the column. Walk from the anchor to the lines
        // shown, then across them.
        let nearest = anchor.clamp(shown.start, shown.end.saturating_sub(1));
        if anchor.abs_diff(nearest) > MAX_BLOCK_SCAN {
            return None;
        }
        let (low, high) = (anchor.min(nearest), anchor.max(nearest));
        if (low..=high).any(|line| self.level(line) <= column) {
            return None;
        }
        let mut top = nearest;
        while top > shown.start && self.level(top - 1) > column {
            top -= 1;
        }
        let mut bottom = nearest.saturating_add(1);
        while bottom < shown.end && self.level(bottom) > column {
            bottom = bottom.saturating_add(1);
        }
        Some((column, top..bottom))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(text: &str) -> Vec<usize> {
        let buffer = Buffer::from_text(text);
        let mut indentation = Indentation::new(&buffer, 4, 2);
        (0..buffer.line_count()).map(|line| indentation.level(line)).collect()
    }

    #[test]
    fn blanks_are_the_spaces_and_tabs_and_the_other_unicode_spaces() {
        assert_eq!(Blank::of(' '), Some(Blank::Space));
        assert_eq!(Blank::of('\t'), Some(Blank::Tab));
        for other in ['\u{A0}', '\u{2003}', '\u{202F}', '\u{3000}'] {
            assert_eq!(Blank::of(other), Some(Blank::Other), "{other:?}");
        }
        for not in ['a', '\n', '\r', '\u{200B}', '\u{1}'] {
            assert_eq!(Blank::of(not), None, "{not:?}");
        }
    }

    #[test]
    fn each_line_says_how_it_ends() {
        let buffer = Buffer::from_text("a\nb\r\nc\rd\r\n\ne");
        let ends: Vec<_> = (0..buffer.line_count()).map(|line| line_end(&buffer, line)).collect();
        // A lone `\r` breaks no line here: it is part of the line's text.
        assert_eq!(ends, [Some(Eol::Lf), Some(Eol::CrLf), Some(Eol::CrLf), Some(Eol::Lf), None]);
        assert_eq!(line_end(&buffer, 99), None);
        assert_eq!(line_end(&Buffer::from_text(""), 0), None);
        assert_eq!(line_end(&Buffer::from_text("a\n"), 1), None, "the empty last line");
    }

    #[test]
    fn an_indent_is_measured_in_columns_and_a_blank_line_has_none() {
        let buffer = Buffer::from_text("<a>\n  <b/>\n\t<c/>\n \t<d/>\n\n    \n\u{A0}x\n");
        let got: Vec<_> = (0..buffer.line_count()).map(|line| indent_columns(&buffer, line, 4)).collect();
        assert_eq!(got, [Some(0), Some(2), Some(4), Some(4), None, None, Some(0), None]);
        assert_eq!(indent_columns(&buffer, 50, 4), None);
    }

    #[test]
    fn a_very_deep_indent_is_read_up_to_a_cap() {
        let text = format!("{}x\n{}", " ".repeat(MAX_INDENT_BYTES * 3), " ".repeat(MAX_INDENT_BYTES));
        let buffer = Buffer::from_text(&text);
        assert_eq!(indent_columns(&buffer, 0, 4), Some(MAX_INDENT_BYTES));
        assert_eq!(indent_columns(&buffer, 1, 4), None, "nothing but spaces, exactly as long as the cap");
    }

    #[test]
    fn the_step_is_a_tab_where_tabs_indent() {
        assert_eq!(guide_step(4, 2, false), 2);
        assert_eq!(guide_step(8, 2, true), 8);
        assert_eq!(guide_step(0, 0, false), 1);
        assert_eq!(guide_step(0, 3, true), 1);
    }

    #[test]
    fn a_blank_line_takes_the_depth_of_what_it_is_in() {
        // Entering a block, inside one, leaving one, between siblings, and after the last line.
        assert_eq!(levels("<a>\n\n  <b>\n\n    <c/>\n\n    <c/>\n\n  </b>\n\n</a>\n\n"), [0, 2, 2, 4, 4, 4, 4, 4, 2, 2, 0, 0, 0]);
        assert_eq!(levels(""), [0]);
        assert_eq!(levels("\n\n"), [0, 0, 0]);
        // A step deeper than the indentation: never past the deeper side.
        assert_eq!(levels("a\n\n b"), [0, 1, 1]);
    }

    #[test]
    fn a_long_run_of_blank_lines_is_followed_only_so_far() {
        let text = format!("  x\n{}  y", "\n".repeat(MAX_BLANK_SCAN * 3));
        let buffer = Buffer::from_text(&text);
        let mut indentation = Indentation::new(&buffer, 4, 2);
        assert_eq!(indentation.level(MAX_BLANK_SCAN * 3 / 2), 0, "too far from text on either side");
        assert_eq!(indentation.level(1), 0, "no text below within reach");
        let short = Buffer::from_text("  x\n\n\n  y");
        let mut indentation = Indentation::new(&short, 4, 2);
        assert_eq!(indentation.level(2), 2);
        assert_eq!(indentation.level(1), 2, "the run is remembered");
    }

    #[test]
    fn the_active_guide_is_the_one_of_the_block_the_caret_is_in() {
        //               0     1       2         3       4      5       6
        let text = "<a>\n  <b>\n    <c/>\n    <c/>\n  </b>\n  <d/>\n</a>";
        let buffer = Buffer::from_text(text);
        let active = |line| Indentation::new(&buffer, 4, 2).active_guide(line, 0..buffer.line_count());
        // `<a>` and `</a>` show the guide of their content.
        assert_eq!(active(0), Some((0, 1..6)));
        assert_eq!(active(6), Some((0, 1..6)));
        // `<b>`, what is inside it and `</b>` show b's.
        for line in 1..=4 {
            assert_eq!(active(line), Some((2, 2..4)), "line {line}");
        }
        // A sibling of `<b>` is in a.
        assert_eq!(active(5), Some((0, 1..6)));
        assert_eq!(active(99), None);
        assert_eq!(Indentation::new(&Buffer::from_text("x\ny"), 4, 2).active_guide(0, 0..2), None, "the top level has no guide");
    }

    #[test]
    fn the_active_guide_reaches_the_lines_shown_or_nothing() {
        let text = format!("<a>\n{}</a>\nx\n  y", "  <b/>\n".repeat(100));
        let buffer = Buffer::from_text(&text);
        let mut indentation = Indentation::new(&buffer, 4, 2);
        // The caret is above the window and the block goes on into it.
        assert_eq!(indentation.active_guide(1, 50..60), Some((0, 50..60)));
        // The caret is below the window.
        assert_eq!(indentation.active_guide(99, 10..20), Some((0, 10..20)));
        // The block ends before the window.
        assert_eq!(indentation.active_guide(1, 102..104), None);
        assert_eq!(indentation.active_guide(1, 200..300), None, "there are no such lines");
        assert_eq!(indentation.active_guide(1, 3..3), None);
    }
}
