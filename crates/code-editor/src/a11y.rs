//! What assistive technology is told of the editor's text: the rows on screen as AccessKit text runs, and the primary caret or
//! selection in them. As in other editors that lay out only what is seen, the tree holds what the screen shows, and follows the caret as
//! the view scrolls to it. Nothing here runs unless assistive technology is listening.

use egui::accesskit::{Node, Rect, Role, TextDirection, TextPosition, TextSelection};
use egui::{Context, Id};

/// The most characters of one run: where its words start is counted in bytes (`u8`).
const RUN_CHARS: usize = 255;

/// A row on screen, as text.
pub(crate) struct Row {
    /// Which row of the view it is: what keeps its runs the same nodes while the view scrolls.
    pub row: usize,
    /// The document offset of the first byte of `text`.
    pub start: usize,
    /// The row's text as it is in the document, without a line break.
    pub text: String,
    /// Whether the line ends after `text`.
    pub break_after: bool,
    /// Where each character of `text` begins on the screen, and where the last one ends.
    pub xs: Vec<f32>,
    pub top: f32,
    pub bottom: f32,
}

/// The run that holds the characters of a row from `first` on.
struct Run {
    row: usize,
    first: usize,
    chars: usize,
    id: Id,
}

/// Add the rows as the text of the widget `editor`, with the selection from `anchor` to `head` (document offsets). There is no selection
/// while the caret is not among the rows: a screen reader is not told that it is somewhere it is not.
pub(crate) fn tell(ctx: &Context, editor: Id, rows: &[Row], anchor: usize, head: usize) {
    let mut runs: Vec<Run> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        add_row(ctx, editor, index, row, &mut runs);
    }
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else { return };
    let shown = first.start..=last.start.saturating_add(last.text.len());
    if !shown.contains(&head) {
        return;
    }
    let anchor = anchor.clamp(*shown.start(), *shown.end());
    if let (Some(anchor), Some(focus)) = (position(rows, &runs, anchor), position(rows, &runs, head)) {
        ctx.accesskit_node_builder(editor, |node| node.set_text_selection(TextSelection { anchor, focus }));
    }
}

/// Where the document offset `offset` is: in the last row that starts at or before it (where one row ends and the next begins, that is
/// the next).
fn position(rows: &[Row], runs: &[Run], offset: usize) -> Option<TextPosition> {
    let index = rows.iter().rposition(|row| row.start <= offset)?;
    let row = rows.get(index)?;
    let byte = offset - row.start;
    let character = row.text.char_indices().take_while(|(at, _)| *at < byte).count();
    let run = runs.iter().rfind(|run| run.row == index && run.first <= character)?;
    Some(TextPosition { node: run.id.accesskit_id(), character_index: (character - run.first).min(run.chars) })
}

fn add_row(ctx: &Context, editor: Id, index: usize, row: &Row, runs: &mut Vec<Run>) {
    let characters: Vec<char> = row.text.chars().chain(row.break_after.then_some('\n')).collect();
    let x = |at: usize| row.xs.get(at).or(row.xs.last()).copied().unwrap_or(0.0);
    let count = characters.len().div_ceil(RUN_CHARS).max(1);
    let id_of = |run: usize| editor.with(("text-row", row.row, run));
    let mut in_word = false;
    for run in 0..count {
        let first = run.saturating_mul(RUN_CHARS);
        let part = characters.get(first..characters.len().min(first.saturating_add(RUN_CHARS))).unwrap_or(&[]);
        let left = x(first);
        let mut value = String::new();
        let (mut lengths, mut positions, mut widths, mut words) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (at, c) in part.iter().enumerate() {
            let here = x(first + at);
            value.push(*c);
            // (A character is at most four bytes.)
            lengths.push(c.len_utf8() as u8);
            positions.push(here - left);
            widths.push(x(first + at + 1) - here);
            let word = c.is_alphanumeric() || *c == '_';
            if word && !in_word {
                // (`at` is under `RUN_CHARS`.)
                words.push(at as u8);
            }
            in_word = word;
        }
        let id = id_of(run);
        runs.push(Run { row: index, first, chars: part.len(), id });
        ctx.register_accesskit_parent(id, editor);
        ctx.accesskit_node_builder(id, |node: &mut Node| {
            node.set_role(Role::TextRun);
            node.set_text_direction(TextDirection::LeftToRight);
            if run > 0 {
                node.set_previous_on_line(id_of(run - 1).accesskit_id());
            }
            if run + 1 < count {
                node.set_next_on_line(id_of(run + 1).accesskit_id());
            }
            let right = x(first + part.len());
            node.set_bounds(Rect { x0: left.into(), y0: row.top.into(), x1: right.into(), y1: row.bottom.into() });
            node.set_value(value);
            node.set_character_lengths(lengths);
            node.set_character_positions(positions);
            node.set_character_widths(widths);
            node.set_word_starts(words);
        });
    }
}
