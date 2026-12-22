//! What Show Whitespace and Indentation Guides draw on a row: a dot for a space, an arrow for a tab, a ring for any other Unicode space,
//! a tag for how the line ends, and a line down each level of indentation. The view calls these for the rows on screen only, so the cost
//! does not grow with the document; what is beyond the sides of the view is skipped.

use egui::{Align2, FontId, Painter, Rect, Stroke, pos2, vec2};
use xmlcraft_editor::whitespace::Blank;
use xmlcraft_text::eol::Eol;

use crate::colors::EditorColors;
use crate::layout::LineLayout;

/// Where a row is on the screen, and how its text is cut into columns.
#[derive(Clone, Copy)]
pub(crate) struct RowPlace<'a> {
    pub layout: &'a LineLayout,
    /// The screen x of a position `x` from the line's start is `base_x + x`.
    pub base_x: f32,
    pub y: f32,
    pub row_height: f32,
    pub column_width: f32,
}

/// The marks of the blanks of a row: a dot, an arrow, or a ring.
pub(crate) fn blanks(painter: &Painter, place: RowPlace<'_>, font_size: f32, colors: &EditorColors) {
    let clip = painter.clip_rect();
    let mid = place.y + place.row_height / 2.0;
    let dot = (font_size * 0.09).clamp(0.8, 3.0);
    for blank in place.layout.blanks() {
        let Some((left, right)) = place.layout.span_of(blank) else { continue };
        let (left, right) = (place.base_x + left, place.base_x + right);
        if right < clip.min.x || left > clip.max.x {
            continue;
        }
        match blank.kind {
            Blank::Space => {
                painter.circle_filled(pos2((left + right) / 2.0, mid), dot, colors.whitespace);
            }
            Blank::Other => {
                painter.circle_stroke(pos2((left + right) / 2.0, mid), dot * 2.2, Stroke::new(1.0, colors.whitespace));
            }
            Blank::Tab => tab_arrow(painter, left, right, mid, place, colors),
        }
    }
}

/// An arrow across a tab, from its start to where the next stop is.
fn tab_arrow(painter: &Painter, left: f32, right: f32, mid: f32, place: RowPlace<'_>, colors: &EditorColors) {
    let stroke = Stroke::new(1.0, colors.whitespace);
    let inset = (place.column_width * 0.15).min((right - left) * 0.25);
    let (from, to) = (left + inset, right - inset);
    if to <= from {
        return;
    }
    painter.line_segment([pos2(from, mid), pos2(to, mid)], stroke);
    let head = (place.row_height * 0.16).min(to - from).max(1.0);
    painter.line_segment([pos2(to - head, mid - head), pos2(to, mid)], stroke);
    painter.line_segment([pos2(to - head, mid + head), pos2(to, mid)], stroke);
}

/// How large the tag of a line ending is, next to the text.
const TAG_SCALE: f32 = 0.7;

/// The screen x of the left edge of the tag of the row's line ending.
fn tag_left(place: RowPlace<'_>) -> f32 {
    place.base_x + place.layout.right() + place.column_width * 0.35
}

/// Where the tag of a line ending is, roughly: the editor's font is monospace.
pub(crate) fn line_end_span(place: RowPlace<'_>, end: Eol) -> (f32, f32) {
    let left = tag_left(place);
    let chars = end.label().len() as f32;
    (left, left + chars * place.column_width * TAG_SCALE)
}

/// The tag of a line's ending, after its last character. Returns its right edge (where what follows the line may start).
pub(crate) fn line_end(painter: &Painter, place: RowPlace<'_>, end: Eol, font: &FontId, colors: &EditorColors) -> f32 {
    let x = tag_left(place);
    let small = FontId::new(font.size * TAG_SCALE, font.family.clone());
    let drawn = painter.text(pos2(x, place.y + place.row_height / 2.0), Align2::LEFT_CENTER, end.label(), small, colors.whitespace);
    drawn.max.x
}

/// The lines of the indentation guides of a row, at `columns` (display columns from `text_x`): only where they cross no text and not
/// the row's line ending tag (`tag`), and `active`, the column of the guide of the caret's block, stronger.
pub(crate) fn indent_guides(
    painter: &Painter,
    place: RowPlace<'_>,
    text_x: f32,
    columns: impl Iterator<Item = usize>,
    active: Option<usize>,
    tag: Option<(f32, f32)>,
    colors: &EditorColors,
) {
    let clip = painter.clip_rect();
    let ink = place.base_x + place.layout.ink_left();
    for column in columns {
        let x = text_x + column as f32 * place.column_width;
        // Columns grow: past the right of the view, or onto the row's own text, no later one is wanted either.
        if x > clip.max.x || x + 0.5 >= ink {
            break;
        }
        if x + 1.0 < clip.min.x || tag.is_some_and(|(from, to)| x + 1.0 >= from && x <= to) {
            continue;
        }
        let color = if active == Some(column) { colors.indent_guide_active } else { colors.indent_guide };
        painter.rect_filled(Rect::from_min_size(pos2(x, place.y), vec2(1.0, place.row_height)), 0.0, color);
    }
}
