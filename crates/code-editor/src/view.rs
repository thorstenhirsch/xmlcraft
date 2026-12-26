//! The widget: drawing, scrolling and input.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use craft_ui::ime::{Composer, Edit as ImeEdit, Preedit};
use egui::{
    Align2, Color32, CursorIcon, Event, EventFilter, FontId, Id, Key, Modifiers, Pos2, Rect, Response, Role, ScrollArea, Sense, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};
use xmlcraft_editor::motion::{display_column, smart_home, snap_to_cluster};
use xmlcraft_editor::whitespace::{Indentation, guide_step, line_end};
use xmlcraft_editor::wrap::{byte_at_column_in_row, column_in_row};
use xmlcraft_editor::{Editor, Motion};
use xmlcraft_text::eol::Eol;
use xmlcraft_text::{Buffer, Selection};

use crate::a11y;
use crate::colors::EditorColors;
use crate::guides::{self, RowPlace};
use crate::keys::{Command, command_for};
use crate::layout::{LayoutParams, LineLayout, LineStyler, MAX_WINDOW, StyleSpan};
use crate::wrapping::{MIN_WRAP_COLUMNS, WrapIndex};

/// Space on the left and right of the line numbers, in points.
const GUTTER_PADDING: f32 = 10.0;
/// Space between the text and the gutter, in points.
const TEXT_MARGIN: f32 = 8.0;
/// Extra blank lines below the last, so the end of the document can be scrolled up.
const BOTTOM_LINES: f32 = 3.0;
/// The width of the strip at the right of the gutter that holds the fold marks, in points.
const FOLD_STRIP: f32 = 16.0;
/// The columns kept free at the right of a wrapped row while line endings are shown, so their tags are never cut off.
const LINE_END_COLUMNS: usize = 4;

#[derive(Clone, Copy, PartialEq)]
struct CacheKey {
    version: u64,
    highlight: u64,
    /// The font's family (hashed) and size, and the width of its glyphs: a layout from another font is not this one's.
    family: u64,
    font_size: u32,
    glyph_width: u32,
    tab_width: usize,
    color: Color32,
}

struct Cached {
    key: CacheKey,
    layout: Arc<LineLayout>,
    chars: usize,
    frame: u64,
}

/// A line's text and colours, kept while rows of it are on screen (a wrapped line is laid out row by row, and its text is read and
/// coloured once).
struct LineData {
    key: CacheKey,
    text: Arc<str>,
    spans: Arc<[StyleSpan]>,
    frame: u64,
}

/// A laid-out row of a wrapped line.
struct CachedRow {
    key: CacheKey,
    bytes: Range<usize>,
    column: usize,
    layout: Arc<LineLayout>,
    frame: u64,
}

/// Carets whose head is where a row of a wrapped line ends and the next begins, and that are drawn at the end of the row before
/// (after End, or a click past the end of a row) rather than at the start of the next. Good while the text and the selections are
/// what they were when it was set.
struct Upstream {
    version: u64,
    selections: Vec<Selection>,
    heads: Vec<usize>,
}

/// One row on screen: which line and which of its rows, where its bytes are, and how to place them.
struct RowView {
    row: usize,
    line: usize,
    /// Which row of the line (0 without wrapping).
    sub: usize,
    /// The line's last row: the line break, the fold mark and the end of the line are on it.
    last: bool,
    /// The row's bytes in the line.
    bytes: Range<usize>,
    layout: Arc<LineLayout>,
    /// The screen x of a byte is `base_x + layout.x_of_byte(byte)`.
    base_x: f32,
}

impl RowView {
    fn x_of(&self, byte_in_line: usize) -> f32 {
        self.base_x + self.layout.x_of_byte(byte_in_line)
    }

    /// The row as assistive technology is told it: of a very long line, what is laid out.
    fn told(&self, buffer: &Buffer, top: f32, height: f32) -> a11y::Row {
        let line_start = buffer.line_start(self.line).unwrap_or(0);
        let from = self.bytes.start.max(self.layout.start_byte());
        let to = self.bytes.end.min(self.layout.end_byte()).max(from);
        let start = line_start.saturating_add(from);
        let text = buffer.slice(start..line_start.saturating_add(to)).unwrap_or_default();
        let ends = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        let xs = ends.map(|at| self.x_of(from.saturating_add(at))).collect();
        let line = buffer.line_range(self.line).map_or(0, |r| r.len());
        let broken = buffer.line_range_with_break(self.line).map_or(0, |r| r.len()) > line;
        a11y::Row { row: self.row, start, text, break_after: broken && self.last && to >= line, xs, top, bottom: top + height }
    }
}

/// Where things were on the screen in the last frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// The screen position of the start of the document (scrolling moves it).
    pub origin: Pos2,
    /// The screen x of the start of the text, after the gutter.
    pub text_x: f32,
    pub row_height: f32,
    pub column_width: f32,
}

impl Geometry {
    /// The screen position of the left end of the top of row `row` (counting from the first row of the view: with folds, the lines that
    /// are hidden have no row; with soft wrap, a long line has several) at display column `column`. Exact for text without wide
    /// characters. [`ViewState::row_and_column_of`] gives the row and column of an offset, and [`ViewState::caret_rect`] is where the
    /// caret was really drawn.
    pub fn point(&self, row: usize, column: usize) -> Pos2 {
        pos2(self.text_x + column as f32 * self.column_width, self.origin.y + row as f32 * self.row_height)
    }
}

/// What the view keeps between frames. One per document, next to its [`Editor`].
#[derive(Default)]
pub struct ViewState {
    geometry: Option<Geometry>,
    cache: HashMap<usize, Cached>,
    frame: u64,
    /// The widest line seen, in columns: sets the horizontal scroll range. It only grows until [`Self::reset`].
    max_columns: usize,
    max_columns_known_for: Option<u64>,
    /// Composes text through an input method: the marked text is shown at the caret and is not yet part of the document.
    composer: Composer,
    /// When the last key or click happened, so the caret does not blink while it is being used.
    last_input: f64,
    /// A line to scroll to the top next time the editor is drawn.
    scroll_to_line: Option<usize>,
    /// How many lines a page is (updated every frame from the size of the view).
    page_lines: usize,
    /// Bump this when the host's colouring changes, so cached lines are laid out again.
    pub highlight_version: u64,
    /// The editor's version when the styler was last told about changes.
    styled_version: u64,
    /// The styler must be told the whole text changed (set by [`Self::reset`], cleared when a styler is next drawn with).
    restyle_all: bool,
    /// The line whose fold mark was clicked this frame, when it is a mark of something that can be folded (the host folds it: it knows
    /// how far it goes).
    fold_clicked: Option<usize>,
    /// Where a drag with Alt began: while the button is down the drag selects a rectangle of columns from here.
    column_anchor: Option<usize>,
    /// Text was typed during this frame (not pasted, not a command): what the host decides to offer a completion on.
    typed: bool,
    /// The rows of every line while long lines wrap (soft wrap is on); `None` while they do not.
    wrap: Option<WrapIndex>,
    line_data: HashMap<usize, LineData>,
    rows: HashMap<(usize, usize), CachedRow>,
    upstream: Option<Upstream>,
    /// The primary caret on the screen in the last frame, when it was drawn.
    caret_rect: Option<Rect>,
    /// How many rows the document took in the last frame.
    shown_rows: usize,
    /// The line at the top of the view in the last frame, and how lines were cut into rows then (`Some(width)` while wrapping): when
    /// that changes, the same line is scrolled back to the top.
    top_line: Option<(usize, Option<usize>)>,
}

impl ViewState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget everything about the text (after loading another file). A styler hears that the text changed from its first line. Also
    /// call it if the host changes the fonts: laid-out lines belong to the fonts they were laid out with.
    pub fn reset(&mut self) {
        self.restyle_all = true;
        self.cache.clear();
        self.max_columns = 0;
        self.max_columns_known_for = None;
        self.composer = Composer::new();
        self.column_anchor = None;
        self.line_data.clear();
        self.rows.clear();
        self.upstream = None;
        if let Some(wrap) = self.wrap.as_mut() {
            *wrap = WrapIndex::default();
        }
    }

    /// The line at the top of the view in the last frame, if it was drawn: where another view of the same text starts.
    pub fn top_line(&self) -> Option<usize> {
        self.top_line.map(|(line, _)| line)
    }

    /// Whether long lines wrapped in the last frame.
    pub fn is_wrapping(&self) -> bool {
        self.wrap.is_some()
    }

    /// How many rows the document took in the last frame: its lines that are not folded away, and with soft wrap the rows they wrap
    /// into (lines not yet measured count one row each).
    pub fn rows(&self) -> usize {
        self.shown_rows
    }

    /// How many rows the document takes now (see [`Self::rows`]).
    pub fn row_count(&mut self, editor: &Editor) -> usize {
        match self.wrap.as_mut() {
            Some(index) => index.total_rows(editor),
            None => editor.visible_rows(),
        }
    }

    /// The row of the document `offset` is drawn on (counting every row from the top, as [`Self::row_count`] does) and its display
    /// column from the left edge of the text (with soft wrap: of its row, with the continuation indent).
    pub fn row_and_column_of(&mut self, editor: &Editor, offset: usize) -> (usize, usize) {
        let buffer = editor.buffer();
        let tab = editor.settings().tab_width;
        let line = buffer.line_of(offset);
        match self.wrap.as_mut().filter(|index| index.is_ready()) {
            Some(index) => {
                index.resync(editor);
                let line_start = buffer.line_start(line).unwrap_or(0);
                let byte = offset.saturating_sub(line_start);
                let wrapped = index.wrapped(buffer, line);
                let sub = wrapped.row_of(byte);
                let text = buffer.line_text(line).unwrap_or_default();
                let range = wrapped.range(sub, text.len());
                let start_column = wrapped.rows.get(sub).map_or(0, |r| r.column);
                let row_text = text.get(range.clone()).unwrap_or_default();
                let column = xmlcraft_editor::wrap::column_in_row(row_text, start_column, byte.saturating_sub(range.start), tab);
                let indent = if sub > 0 { wrapped.indent } else { 0 };
                (index.first_row(editor, line).saturating_add(sub), column.saturating_add(indent))
            }
            None => (editor.row_of_line(line), xmlcraft_editor::motion::display_column(buffer, offset, tab)),
        }
    }

    /// The primary caret on the screen in the last frame (`None` when it was scrolled out of view or there was no frame yet).
    pub fn caret_rect(&self) -> Option<Rect> {
        self.caret_rect
    }

    /// The carets that are drawn at the end of a row rather than the start of the next, when the selections are still those.
    fn upstream_heads(&self, editor: &Editor) -> Vec<usize> {
        match &self.upstream {
            Some(u) if u.version == editor.version() && u.selections == editor.selections() => u.heads.clone(),
            _ => Vec::new(),
        }
    }

    fn set_upstream(&mut self, editor: &Editor, heads: Vec<usize>) {
        self.upstream = (!heads.is_empty()).then(|| Upstream { version: editor.version(), selections: editor.selections(), heads });
    }

    /// Scroll so that `line` (0-based) is at the top, the next time the editor is drawn.
    pub fn scroll_to_line(&mut self, line: usize) {
        self.scroll_to_line = Some(line);
    }

    /// Where things were on the screen in the last frame, once there has been one.
    pub fn geometry(&self) -> Option<Geometry> {
        self.geometry
    }

    /// How many lines were laid out in the last frame: the lines on screen, not the lines in the document.
    pub fn laid_out_lines(&self) -> usize {
        let wrapped: std::collections::HashSet<usize> = self.rows.keys().map(|(line, _)| *line).collect();
        self.cache.len() + wrapped.len()
    }

    /// How many characters were laid out in the last frame, over all the lines: a window on a long line (or the rows of it on screen
    /// when it wraps), not the whole line.
    pub fn laid_out_characters(&self) -> usize {
        self.cache.values().map(|cached| cached.layout.chars()).sum::<usize>() + self.rows.values().map(|row| row.layout.chars()).sum::<usize>()
    }

    /// How many rows were laid out in the last frame (with soft wrap, a line can be several).
    pub fn laid_out_rows(&self) -> usize {
        self.cache.len() + self.rows.len()
    }

    /// Whether an input method is composing text at the caret.
    pub fn is_composing(&self) -> bool {
        self.composer.is_composing()
    }
}

/// What a frame of the editor did.
pub struct CodeEditorOutput {
    pub response: Response,
    /// The text changed during this frame (typing, a command, undo).
    pub changed: bool,
    /// The carets moved or the selection changed during this frame.
    pub selection_changed: bool,
    /// The mark of something that can be folded was clicked, on this line (0-based): the host folds it. (A mark of a fold is opened here.)
    pub fold_clicked: Option<usize>,
    /// The byte offset of the text under the pointer, while the pointer rests over the text (not the gutter, not while a button is down):
    /// what a hover tip is about.
    pub hover: Option<usize>,
    /// Characters were typed during this frame (not pasted, not written by a command or an undo).
    pub typed: bool,
}

/// The editor widget. `show` it every frame.
pub struct CodeEditor<'a> {
    editor: &'a mut Editor,
    view: &'a mut ViewState,
    colors: EditorColors,
    id_salt: Id,
    font: Option<FontId>,
    line_height: f32,
    blink: bool,
    gutter: bool,
    read_only: bool,
    soft_wrap: bool,
    show_whitespace: bool,
    indent_guides: bool,
    styler: Option<&'a mut dyn LineStyler>,
}

impl<'a> CodeEditor<'a> {
    pub fn new(id_salt: Id, editor: &'a mut Editor, view: &'a mut ViewState, colors: EditorColors) -> Self {
        Self {
            editor,
            view,
            colors,
            id_salt,
            font: None,
            line_height: 1.5,
            blink: true,
            gutter: true,
            read_only: false,
            soft_wrap: false,
            show_whitespace: false,
            indent_guides: false,
            styler: None,
        }
    }

    /// Soft wrap: lines longer than the view is wide are drawn on several rows (at word boundaries where there are any), and there is
    /// no horizontal scrolling. Only the drawing changes, never the text. Off by default.
    pub fn soft_wrap(mut self, wrap: bool) -> Self {
        self.soft_wrap = wrap;
        self
    }

    /// Mark the blanks and how each line ends: a dot for a space, an arrow for a tab, a ring for any other Unicode space, and a tag
    /// (`LF`, `CRLF`) after a line. Only what is drawn changes, never the text. Off by default.
    pub fn show_whitespace(mut self, show: bool) -> Self {
        self.show_whitespace = show;
        self
    }

    /// A line down each level of indentation, the one of the block the caret is in stronger. Off by default.
    pub fn indent_guides(mut self, show: bool) -> Self {
        self.indent_guides = show;
        self
    }

    /// The font (monospaced). The default is the style's monospace font.
    pub fn font(mut self, font: FontId) -> Self {
        self.font = Some(font);
        self
    }

    /// Row height as a multiple of the font size.
    pub fn line_height(mut self, factor: f32) -> Self {
        self.line_height = factor.clamp(1.0, 3.0);
        self
    }

    /// Whether the caret blinks (tests turn it off).
    pub fn blink(mut self, blink: bool) -> Self {
        self.blink = blink;
        self
    }

    pub fn gutter(mut self, show: bool) -> Self {
        self.gutter = show;
        self
    }

    /// No typing or deleting; moving, selecting and copying still work.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Colours for the text, line by line (the host's lexer or parser).
    pub fn styler(mut self, styler: &'a mut dyn LineStyler) -> Self {
        self.styler = Some(styler);
        self
    }

    pub fn show(self, ui: &mut Ui) -> CodeEditorOutput {
        let Self {
            editor,
            view,
            colors,
            id_salt,
            font,
            line_height,
            blink,
            gutter,
            read_only,
            soft_wrap,
            show_whitespace,
            indent_guides,
            mut styler,
        } = self;
        let id = ui.make_persistent_id(id_salt);
        let font = font.unwrap_or_else(|| egui::TextStyle::Monospace.resolve(ui.style()));
        let (column_w, glyph_row) = ui.ctx().fonts_mut(|f| (f.glyph_width(&font, '0').max(1.0), f.row_height(&font)));
        let row_h = (font.size * line_height).round().max(glyph_row).max(1.0);
        let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
        let now = ui.input(|i| i.time);
        editor.set_time(now);
        let version_before = editor.version();
        let selection_before = editor.selections();
        // Soft wrap is switched here; the index of rows is made (and sized to the view) when the view is drawn.
        if !soft_wrap {
            view.wrap = None;
        } else if view.wrap.is_none() {
            view.wrap = Some(WrapIndex::default());
        }

        // --- input, before drawing, so this frame shows its result ---
        let focused = ui.memory(|m| m.has_focus(id));
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true });
            });
        }
        // Every frame, focused or not: the composer turns the input method off when the editor stops taking text.
        let page = view.page_lines;
        handle_events(ui, editor, view, mac, read_only, page, now, focused);

        // The styler hears about edits before anything is drawn, so no frame shows colours of the text as it was.
        // `styled_version` moves only when there is a styler to tell: one attached again after some frames without hears of every edit.
        if let Some(styler) = styler.as_mut() {
            let from_edits = editor.first_changed_line_since(view.styled_version);
            let from_reset = std::mem::take(&mut view.restyle_all).then_some(0);
            if let Some(first_line) = from_edits.into_iter().chain(from_reset).min() {
                styler.text_changed(first_line);
            }
            view.styled_version = editor.version();
            styler.follow(editor);
        }

        // --- geometry ---
        let line_count = editor.buffer().line_count();
        let gutter_w = if gutter { gutter_width(line_count, column_w) } else { 0.0 };
        if soft_wrap {
            // The width is not scanned while lines wrap; when wrapping stops it is found again.
            view.max_columns_known_for = None;
        } else {
            update_max_columns(editor, view);
        }
        let tab_width = editor.settings().tab_width;

        // Without wrapping both directions scroll; with it only the vertical one, from the left edge.
        let mut scroll = ScrollArea::new([!soft_wrap, true]).id_salt(id.with("scroll")).auto_shrink([false, false]);
        if soft_wrap {
            scroll = scroll.horizontal_scroll_offset(0.0);
        }
        // The line scrolled to with wrapping and the row it was taken to be on, checked again once the index has this frame's width.
        let mut scrolled_to: Option<(usize, usize)> = None;
        if let Some(line) = view.scroll_to_line {
            let line = line.min(line_count.saturating_sub(1));
            let row = match view.wrap.as_mut() {
                Some(index) => {
                    // The rows before the line must be counted at the current text first. Until every line before it has been
                    // measured (the first frame with wrapping has no width yet), the line is scrolled to again on the next frame.
                    index.resync(editor);
                    if !(index.is_ready() && index.measured_before(line)) {
                        ui.ctx().request_repaint();
                    } else {
                        view.scroll_to_line = None;
                    }
                    let row = index.is_ready().then(|| index.first_row(editor, line));
                    scrolled_to = row.map(|row| (line, row));
                    row
                }
                None => {
                    view.scroll_to_line = None;
                    Some(editor.row_of_line(line))
                }
            };
            if let Some(row) = row {
                scroll = scroll.vertical_scroll_offset(row as f32 * row_h);
            }
        }
        let reveal = editor.take_reveal();
        let mut response_slot: Option<Response> = None;
        // The rows on screen as text, when assistive technology is listening.
        let mut told: Option<Vec<a11y::Row>> = None;
        let mut hover: Option<usize> = None;
        // The scroll area's edge fade would smear over the text; the host's setting comes back afterwards.
        let fade = ui.spacing().scroll.fade;
        ui.spacing_mut().scroll.fade.strength = 0.0;
        let outer = scroll.show_viewport(ui, |ui, viewport| {
            // How many columns a row holds when lines wrap: what fits right of the gutter, less room for the caret.
            let wrap_columns = soft_wrap.then(|| {
                let text_w = viewport.width() - gutter_w - TEXT_MARGIN - column_w;
                let columns = if text_w.is_finite() && text_w > 0.0 { (text_w / column_w).floor() as usize } else { 0 };
                let columns = if show_whitespace { columns.saturating_sub(LINE_END_COLUMNS) } else { columns };
                columns.max(MIN_WRAP_COLUMNS)
            });
            if let (Some(columns), Some(index)) = (wrap_columns, view.wrap.as_mut()) {
                index.sync(editor, columns, tab_width);
                // The lines on screen are measured first, so their rows are exact before anything is drawn.
                let first_row = (viewport.min.y / row_h).floor().max(0.0) as usize;
                let wanted = (viewport.height() / row_h).ceil().max(0.0) as usize + 2;
                let (mut line, sub) = index.locate(editor, first_row);
                let mut covered = 0usize;
                while covered < wanted.saturating_add(sub) && line < line_count {
                    covered = covered.saturating_add(index.wrapped(editor.buffer(), line).rows.len());
                    let next = editor.line_of_row(editor.row_of_line(line).saturating_add(1));
                    if next <= line {
                        break;
                    }
                    line = next;
                }
                // Then lines that are still estimates, with what is left of the frame's share; the rest over the next frames.
                if index.measure_some(editor.buffer()) {
                    ui.ctx().request_repaint();
                }
                // A line scrolled to before the width changed is on another row now: scroll to it again on the next frame.
                if let Some((line, row)) = scrolled_to
                    && index.first_row(editor, line) != row
                {
                    view.scroll_to_line = Some(line);
                    ui.ctx().request_repaint();
                }
            }
            let rows = view.row_count(editor);
            view.shown_rows = rows;
            let content_w = if soft_wrap { viewport.width() } else { gutter_w + TEXT_MARGIN + (view.max_columns as f32 + 8.0) * column_w };
            let content_h = (rows as f32 + BOTTOM_LINES) * row_h;
            let size = vec2(content_w.max(viewport.width()), content_h.max(viewport.height()));
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let response = ui.interact(rect, id, Sense::click_and_drag());
            view.page_lines = ((viewport.height() / row_h).floor() as usize).saturating_sub(1).max(1);
            let screen_view = viewport.translate(rect.min.to_vec2());
            let painter = ui.painter_at(screen_view);
            painter.rect_filled(screen_view, 0.0, colors.background);

            let first = ((viewport.min.y / row_h).floor().max(0.0) as usize).min(rows.saturating_sub(1));
            let last = (((viewport.max.y / row_h).ceil().max(0.0) as usize) + 1).min(rows);
            // The rows on screen: the line on each, and which of its rows it is.
            let shown: Vec<(usize, usize, usize)> = (first..last)
                .map(|row| match view.wrap.as_mut() {
                    Some(index) => {
                        let (line, sub) = index.locate(editor, row);
                        (row, line, sub)
                    }
                    None => (row, editor.line_of_row(row), 0),
                })
                .collect();
            // When the way lines are cut into rows changes (wrapping on or off, another width), the line that was at the top stays there
            // (unless a line is still to be scrolled to).
            let top_line = shown.first().map(|(_, line, _)| *line).unwrap_or(0);
            if let Some((line, cut)) = view.top_line
                && cut != wrap_columns
                && view.scroll_to_line.is_none()
            {
                view.scroll_to_line = Some(line);
                ui.ctx().request_repaint();
            }
            view.top_line = Some((top_line, wrap_columns));
            view.frame += 1;
            // A shorter borrow of the styler for this frame (a trait object's lifetime can only be shortened at a coercion).
            let styler_ref: Option<&mut dyn LineStyler> = match styler.as_mut() {
                Some(s) => Some(&mut **s),
                None => None,
            };
            let text_x = rect.min.x + gutter_w + TEXT_MARGIN;
            let frame = Frame {
                painter: &painter,
                font: &font,
                colors: &colors,
                column_w,
                tab_width,
                scroll_x: viewport.min.x,
                version: editor.version(),
                text_x,
                styler: std::cell::RefCell::new(styler_ref),
            };
            view.geometry = Some(Geometry { origin: rect.min, text_x, row_height: row_h, column_width: column_w });

            // Pointer.
            handle_pointer(ui, &response, editor, view, &frame, rect.min, gutter_w, row_h, screen_view, read_only);
            hover = ui
                .input(|i| (i.pointer.hover_pos(), i.pointer.any_down()))
                .0
                // Not in the gutter, and not in the blank rows below the last line (`offset_at` would put those on the last line).
                .filter(|pos| {
                    response.hovered()
                        && !ui.input(|i| i.pointer.any_down())
                        && pos.x >= rect.min.x + gutter_w
                        && pos.y < rect.min.y + rows as f32 * row_h
                })
                .map(|pos| offset_at(view, editor, &frame, rect.min, row_h, pos).0);

            // Lay out the rows on screen.
            let row_views: Vec<RowView> = shown.iter().map(|&(row, line, sub)| row_view(view, editor.buffer(), &frame, row, line, sub)).collect();

            // Current line.
            let carets: Vec<_> = editor.carets().to_vec();
            let caret_lines: Vec<usize> = carets.iter().map(|c| editor.buffer().line_of(c.head())).collect();
            let has_focus = ui.memory(|m| m.has_focus(id));
            for row in &row_views {
                let y = rect.min.y + row.row as f32 * row_h;
                if caret_lines.contains(&row.line) && carets.iter().all(|c| c.is_empty()) {
                    painter.rect_filled(Rect::from_min_max(pos2(screen_view.min.x, y), pos2(screen_view.max.x, y + row_h)), 0.0, colors.current_line);
                }
            }
            // Selections, then text.
            let selection_color = if has_focus { colors.selection } else { colors.selection_inactive };
            let text_clip = Rect::from_min_max(pos2(screen_view.min.x + gutter_w, screen_view.min.y), screen_view.max);
            let text_painter = painter.with_clip_rect(text_clip);
            // The "…" of each fold on screen, to be clicked.
            let mut placeholders: Vec<(Rect, usize)> = Vec::new();
            let settings = editor.settings();
            let step = guide_step(settings.tab_width, settings.indent_size, settings.use_tabs);
            let mut indentation = indent_guides.then(|| Indentation::new(editor.buffer(), settings.tab_width, step));
            // The guide of the block the primary caret is in is the stronger one.
            let active_guide = indentation.as_mut().and_then(|indentation| {
                let first = row_views.first()?.line;
                let end = row_views.last()?.line.saturating_add(1);
                indentation.active_guide(editor.buffer().line_of(editor.primary().head()), first..end)
            });
            for row in &row_views {
                let (line, layout) = (row.line, &row.layout);
                let y = rect.min.y + row.row as f32 * row_h;
                let line_start = editor.buffer().line_start(line).unwrap_or(0);
                let line_range = editor.buffer().line_range_with_break(line).unwrap_or(line_start..line_start);
                let text_end = editor.buffer().line_range(line).map_or(line_range.end, |r| r.end);
                // The row's part of the document: a row that is not the line's last ends where the next begins.
                let row_start = line_start + row.bytes.start;
                let row_end = if row.last { line_range.end } else { line_start + row.bytes.end };
                let place = RowPlace { layout: &row.layout, base_x: row.base_x, y, row_height: row_h, column_width: column_w };
                // How the line ends, if this row shows it. (A very long line is laid out in a window: the ending is shown when the
                // window reaches the end of the line.)
                let ending = (show_whitespace && row.last && layout.end_byte() >= text_end.saturating_sub(line_start))
                    .then(|| line_end(editor.buffer(), line))
                    .flatten()
                    // (The `\n` in the buffer of a CR document are CR in the file.)
                    .map(|end| if editor.settings().eol == Eol::Cr && end == Eol::Lf { Eol::Cr } else { end });
                // Under everything else on the row: the guides of the indentation.
                if let Some(indentation) = indentation.as_mut() {
                    let step = indentation.step();
                    let columns = (0..indentation.level(line)).step_by(step);
                    let active = active_guide.as_ref().filter(|(_, lines)| lines.contains(&line)).map(|(column, _)| *column);
                    let tag = ending.map(|end| guides::line_end_span(place, end));
                    guides::indent_guides(&text_painter, place, frame.text_x, columns, active, tag, &colors);
                }
                // Backgrounds the host asked for (search matches): under the selection and the text, and only where the line is laid out.
                let highlights = frame.styler.borrow_mut().as_mut().map(|styler| styler.highlights(editor.buffer(), line)).unwrap_or_default();
                for highlight in highlights {
                    let Some(range) = layout.in_window(&highlight.range) else { continue };
                    let x0 = row.x_of(range.start);
                    let x1 = row.x_of(range.end).max(x0 + column_w * 0.5);
                    text_painter.rect_filled(Rect::from_min_max(pos2(x0, y + 1.0), pos2(x1, y + row_h - 1.0)), 2.0, highlight.color);
                }
                for caret in carets.iter().filter(|c| !c.is_empty()) {
                    let past = if row.last { caret.start() > row_end } else { caret.start() >= row_end };
                    if caret.end() <= row_start || past {
                        continue;
                    }
                    let from = caret.start().max(row_start).saturating_sub(line_start);
                    let to = caret.end().min(text_end).min(row_end).saturating_sub(line_start);
                    let x0 = row.x_of(from);
                    let mut x1 = row.x_of(to);
                    // A selection that takes in the line break shows one more column (on the line's last row).
                    if row.last && caret.end() > text_end && caret.start() <= text_end {
                        x1 += column_w * 0.6;
                    }
                    if x1 > x0 || (caret.start() <= line_start && caret.end() > line_start && to == 0) {
                        let x1 = if x1 > x0 { x1 } else { x0 + column_w * 0.6 };
                        text_painter.rect_filled(Rect::from_min_max(pos2(x0, y), pos2(x1, y + row_h)), 0.0, selection_color);
                    }
                }
                let galley = layout.galley_for_painting(&text_painter);
                let dy = ((row_h - layout.size().y) / 2.0).max(0.0);
                text_painter.galley(pos2(row.base_x + layout.x_origin(), y + dy), galley, colors.text);
                if show_whitespace {
                    guides::blanks(&text_painter, place, font.size, &colors);
                }
                // Where the line's ending has a tag, what follows the line starts after it.
                let line_tail = ending.map(|end| guides::line_end(&text_painter, place, end, &font, &colors));
                let marks = frame.styler.borrow_mut().as_mut().map(|styler| styler.marks(editor.buffer(), line)).unwrap_or_default();
                for mark in marks {
                    let Some(range) = layout.in_window(&mark.range) else { continue };
                    // A mark at the point where one row ends and the next begins is drawn once, at the start of the next.
                    if !row.last && mark.range.is_empty() && range.start == row.bytes.end {
                        continue;
                    }
                    let x0 = row.x_of(range.start);
                    // A problem at a point still shows: at least a character wide.
                    let x1 = row.x_of(range.end).max(x0 + column_w);
                    wavy_underline(&text_painter, x0, x1, y + row_h - 2.0, mark.color);
                }
                // A line that stands for a fold ends in a mark that says so (and opens it when clicked).
                if row.last && editor.hidden_lines_after(line) > 0 {
                    let end = row.x_of(text_end.saturating_sub(line_start));
                    let end = line_tail.map_or(end, |tail: f32| tail.max(end));
                    let mark = Rect::from_min_size(pos2(end + column_w * 0.6, y + 3.0), vec2(column_w * 3.0, (row_h - 6.0).max(1.0)));
                    text_painter.rect_filled(mark, 3.0, colors.fold_mark_background);
                    text_painter.text(mark.center(), Align2::CENTER_CENTER, "…", font.clone(), colors.fold_mark_text);
                    placeholders.push((mark, line));
                }
            }
            view.cache.retain(|_, c| c.frame == view.frame);
            view.rows.retain(|_, c| c.frame == view.frame);
            view.line_data.retain(|_, c| c.frame == view.frame);

            // Carets and the composition.
            // Solid for half a second after the last key or click, then blinking.
            let blink_on = !blink || (((now - view.last_input).max(0.0) * 2.0) as u64).is_multiple_of(2);
            let mut primary_rect: Option<Rect> = None;
            let primary_index = editor.primary_index();
            let upstream = view.upstream_heads(editor);
            for (index, caret) in carets.iter().enumerate() {
                let (line, sub) = caret_row(view, editor.buffer(), caret.head(), upstream.contains(&caret.head()));
                let is_primary = index == primary_index;
                let Some(row) = row_views.iter().find(|r| r.line == line && r.sub == sub) else { continue };
                let line_start = editor.buffer().line_start(line).unwrap_or(0);
                let mut x = row.x_of(caret.head().saturating_sub(line_start));
                if soft_wrap {
                    // In the blanks that hang past the edge of a row the caret stays at the edge, where it can be seen.
                    x = x.min(text_clip.max.x - 2.0);
                }
                let y = rect.min.y + row.row as f32 * row_h;
                let caret_rect = Rect::from_min_max(pos2(x, y + 1.0), pos2(x + 2.0, y + row_h - 1.0));
                if is_primary {
                    primary_rect = Some(caret_rect);
                }
                if has_focus && blink_on && !view.composer.is_composing() {
                    text_painter.rect_filled(caret_rect, 0.0, colors.caret);
                }
            }
            view.caret_rect = primary_rect;
            if let (Some(preedit), Some(caret_rect)) = (view.composer.preedit(), primary_rect) {
                draw_preedit(&text_painter, &preedit, caret_rect, &font, &colors, row_h, column_w);
            }

            // A click on the mark of a fold opens it.
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                && let Some((_, line)) = placeholders.iter().find(|(mark, _)| mark.contains(pos))
            {
                ui.output_mut(|o| o.cursor_icon = CursorIcon::PointingHand);
                if ui.input(|i| i.pointer.primary_clicked()) && response.hovered() {
                    editor.unfold_line(*line);
                    view.last_input = now;
                }
            }

            // The gutter, over the text, fixed to the left of the view.
            if gutter {
                let gutter_rect = Rect::from_min_max(screen_view.min, pos2(screen_view.min.x + gutter_w, screen_view.max.y));
                painter.rect_filled(gutter_rect, 0.0, colors.gutter_background);
                painter.line_segment(
                    [pos2(gutter_rect.max.x - 0.5, gutter_rect.min.y), pos2(gutter_rect.max.x - 0.5, gutter_rect.max.y)],
                    Stroke::new(1.0, colors.gutter_border),
                );
                for row in &row_views {
                    let y = rect.min.y + row.row as f32 * row_h;
                    let number_right = gutter_rect.max.x - FOLD_STRIP - GUTTER_PADDING * 0.5;
                    if row.sub > 0 {
                        // A row that goes on with the line above has no number: a faint mark says it is the same line.
                        wrap_marker(&painter, pos2(number_right - column_w * 0.5, y + row_h / 2.0), column_w, colors.fold_mark);
                        continue;
                    }
                    let color = if caret_lines.contains(&row.line) { colors.gutter_text_current } else { colors.gutter_text };
                    painter.text(pos2(number_right, y + row_h / 2.0), Align2::RIGHT_CENTER, row.line + 1, font.clone(), color);
                    // A bookmark at the left of the gutter; hollow when a bookmarked line is folded away under this one.
                    let hidden = editor.hidden_lines_after(row.line);
                    let marked = editor.is_bookmarked(row.line);
                    if marked || (hidden > 0 && editor.has_bookmark_between(row.line, row.line.saturating_add(hidden))) {
                        bookmark_ribbon(&painter, gutter_rect.min.x, y, row_h, colors.bookmark, marked);
                    }
                    // The mark of a fold (pointing right: it can be opened) or of something that can be folded (pointing down).
                    let folded = hidden > 0;
                    let foldable =
                        folded || frame.styler.borrow_mut().as_mut().is_some_and(|styler| styler.fold_at(editor.buffer(), row.line).is_some());
                    if foldable {
                        let center = pos2(gutter_rect.max.x - FOLD_STRIP / 2.0 - 1.0, y + row_h / 2.0);
                        fold_chevron(&painter, center, folded, if folded { colors.gutter_text_current } else { colors.fold_mark });
                    }
                }
            }

            // Scroll the caret into view when a command asked for it, and tell an input method where to put its window.
            if let Some(caret_rect) = primary_rect {
                if reveal {
                    let margin = vec2(column_w * 3.0 + gutter_w, row_h);
                    ui.scroll_to_rect(Rect::from_min_max(caret_rect.min - margin, caret_rect.max + margin), None);
                }
                if has_focus {
                    // Where the input method puts its candidate window (and, through the composer, that the editor takes text).
                    view.composer.set_caret(ui.ctx(), caret_rect);
                }
            } else if reveal {
                // The caret's row is not laid out (it is off screen): scroll to it, then it will be drawn and revealed.
                let head = editor.primary().head();
                let line = editor.buffer().line_of(head);
                let row = if view.wrap.is_some() {
                    let (_, sub) = caret_row(view, editor.buffer(), head, upstream.contains(&head));
                    view.wrap.as_mut().map_or(0, |index| index.first_row(editor, line)).saturating_add(sub)
                } else {
                    editor.row_of_line(line)
                };
                let y = rect.min.y + row as f32 * row_h;
                ui.scroll_to_rect(Rect::from_min_max(pos2(rect.min.x, y), pos2(rect.min.x + 1.0, y + row_h)), None);
            }
            if has_focus && blink {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            }
            if ui.ctx().accesskit_node_builder(id, |_| ()).is_some() {
                let top = |row: &RowView| rect.min.y + row.row as f32 * row_h;
                told = Some(row_views.iter().map(|row| row.told(editor.buffer(), top(row), row_h)).collect());
            }
            response_slot = Some(response);
        });
        let _ = outer;
        ui.spacing_mut().scroll.fade = fade;
        let response = response_slot.unwrap_or_else(|| ui.interact(ui.min_rect(), id, Sense::hover()));
        response.widget_info(|| WidgetInfo::labeled(Role::MultilineTextInput, true, "XML editor"));
        if let Some(rows) = told {
            let primary = editor.primary().sel;
            a11y::tell(ui.ctx(), id, &rows, primary.anchor, primary.head);
        }
        CodeEditorOutput {
            response,
            changed: editor.version() != version_before,
            selection_changed: editor.selections() != selection_before,
            fold_clicked: view.fold_clicked.take(),
            hover,
            typed: std::mem::take(&mut view.typed),
        }
    }
}

fn gutter_width(line_count: usize, column_w: f32) -> f32 {
    let digits = line_count.max(1).to_string().len().max(3);
    digits as f32 * column_w + GUTTER_PADDING * 1.5 + FOLD_STRIP
}

/// The mark of a bookmark, a ribbon with a notch, in the padding left of the line numbers of the row whose top is `y`.
fn bookmark_ribbon(painter: &egui::Painter, left: f32, y: f32, row_h: f32, color: Color32, filled: bool) {
    let (x, width) = (left + 2.0, 6.0);
    let (top, bottom) = (y + row_h * 0.22, y + row_h * 0.78);
    let notch = pos2(x + width / 2.0, bottom - width * 0.55);
    if filled {
        painter.rect_filled(Rect::from_min_max(pos2(x, top), pos2(x + width, notch.y)), 0.0, color);
        for side in [x, x + width] {
            let points = vec![pos2(side, notch.y), pos2(side, bottom), notch];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
    } else {
        let outline = vec![pos2(x + 0.5, top), pos2(x + width - 0.5, top), pos2(x + width - 0.5, bottom), notch, pos2(x + 0.5, bottom)];
        painter.add(egui::Shape::closed_line(outline, Stroke::new(1.0, color)));
    }
}

/// The mark of a fold in the gutter: a chevron that points right when the lines after it are hidden, down when it can hide them.
fn fold_chevron(painter: &egui::Painter, center: Pos2, folded: bool, color: Color32) {
    let r = 3.5;
    let points = if folded {
        [pos2(center.x - r * 0.6, center.y - r), pos2(center.x + r * 0.6, center.y), pos2(center.x - r * 0.6, center.y + r)]
    } else {
        [pos2(center.x - r, center.y - r * 0.6), pos2(center.x, center.y + r * 0.6), pos2(center.x + r, center.y - r * 0.6)]
    };
    painter.add(egui::Shape::line(points.to_vec(), Stroke::new(1.4, color)));
}

/// Up to this size the first look at a document measures every line in display columns; past it, one pass over the text finds an upper
/// bound (a line counts its bytes, a tab as its width), which is the same for text without tabs and larger for wide characters.
const EXACT_COLUMNS_UP_TO: usize = 8 * 1024 * 1024;

/// Up to this size the first look at a document finds how wide it is (one pass: 30 ms for 100 MB); past it the range grows as the lines
/// the carets are on are seen.
const WIDTH_SCAN_UP_TO: usize = 256 * 1024 * 1024;

/// Make sure the horizontal scroll range covers the widest line, in display columns (a tab is up to `tab_width` of them). The first
/// time (and after a reset) every line is looked at; after that only the lines in the editor's carets and the version are cheap to
/// follow, so the range only grows.
fn update_max_columns(editor: &Editor, view: &mut ViewState) {
    let buffer = editor.buffer();
    let tab = editor.settings().tab_width;
    if view.max_columns_known_for.is_none() && buffer.len() <= WIDTH_SCAN_UP_TO {
        let widest = if buffer.len() <= EXACT_COLUMNS_UP_TO {
            (0..buffer.line_count()).filter_map(|line| buffer.line_range(line)).map(|range| display_column(buffer, range.end, tab)).max().unwrap_or(0)
        } else {
            // One pass over the text, not a question for each of millions of lines: bytes, with a tab counted as its width.
            buffer.widest_line(tab)
        };
        view.max_columns = view.max_columns.max(widest);
    }
    if view.max_columns_known_for != Some(editor.version()) {
        // Lines the carets are on may have grown.
        for caret in editor.carets() {
            if let Some(range) = buffer.line_range(buffer.line_of(caret.head())) {
                view.max_columns = view.max_columns.max(display_column(buffer, range.end, tab));
            }
        }
        view.max_columns_known_for = Some(editor.version());
    }
}

/// Everything the layout and hit-testing of lines need.
struct Frame<'a> {
    painter: &'a egui::Painter,
    font: &'a FontId,
    colors: &'a EditorColors,
    column_w: f32,
    tab_width: usize,
    scroll_x: f32,
    version: u64,
    /// The screen x of the start of the text (after the gutter).
    text_x: f32,
    styler: std::cell::RefCell<Option<&'a mut dyn LineStyler>>,
}

/// The characters of a long line that are laid out: a window around what is scrolled into view.
fn window_for(chars: usize, frame: &Frame<'_>) -> Range<usize> {
    if chars <= MAX_WINDOW {
        return 0..chars;
    }
    let first_visible = (frame.scroll_x / frame.column_w).floor().max(0.0) as usize;
    let start = first_visible.saturating_sub(MAX_WINDOW / 4).min(chars.saturating_sub(MAX_WINDOW));
    // Quantise the start so that scrolling a little does not lay the line out again every frame.
    let start = start / 256 * 256;
    start..(start + MAX_WINDOW).min(chars)
}

/// What a laid-out line or row depends on besides its text.
fn cache_key(view: &ViewState, frame: &Frame<'_>) -> CacheKey {
    CacheKey {
        version: frame.version,
        highlight: view.highlight_version,
        family: {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            frame.font.family.hash(&mut hasher);
            hasher.finish()
        },
        font_size: frame.font.size.to_bits(),
        glyph_width: frame.column_w.to_bits(),
        tab_width: frame.tab_width,
        color: frame.colors.text,
    }
}

fn layout_line(view: &mut ViewState, buffer: &Buffer, line: usize, frame: &Frame<'_>) -> Arc<LineLayout> {
    let key = cache_key(view, frame);
    if let Some(cached) = view.cache.get_mut(&line)
        && cached.key == key
        && (cached.chars <= MAX_WINDOW || window_for(cached.chars, frame).start == cached.layout.first_char())
    {
        cached.frame = view.frame;
        return cached.layout.clone();
    }
    let text = buffer.line_text(line).unwrap_or_default();
    let chars = text.chars().count();
    let window = window_for(chars, frame);
    let spans: Vec<StyleSpan> = frame.styler.borrow_mut().as_mut().map(|styler| styler.style_line(buffer, line, &text)).unwrap_or_default();
    let params = LayoutParams { font: frame.font, color: frame.colors.text, tab_width: frame.tab_width, column_width: frame.column_w, spans: &spans };
    let layout = Arc::new(LineLayout::new(frame.painter, &text, window, &params));
    view.cache.insert(line, Cached { key, layout: layout.clone(), chars, frame: view.frame });
    layout
}

/// A line's text and colours for laying out its rows, read and coloured once while its rows are on screen.
fn line_data(view: &mut ViewState, buffer: &Buffer, line: usize, frame: &Frame<'_>, key: CacheKey) -> (Arc<str>, Arc<[StyleSpan]>) {
    if let Some(data) = view.line_data.get_mut(&line)
        && data.key == key
    {
        data.frame = view.frame;
        return (data.text.clone(), data.spans.clone());
    }
    let text: Arc<str> = Arc::from(buffer.line_text(line).unwrap_or_default());
    let spans: Arc<[StyleSpan]> =
        Arc::from(frame.styler.borrow_mut().as_mut().map(|styler| styler.style_line(buffer, line, &text)).unwrap_or_default());
    view.line_data.insert(line, LineData { key, text: text.clone(), spans: spans.clone(), frame: view.frame });
    (text, spans)
}

/// Row `sub` of a wrapped line, laid out: its bytes `bytes` of the line start at display column `column`.
fn layout_row(
    view: &mut ViewState,
    buffer: &Buffer,
    (line, sub): (usize, usize),
    bytes: Range<usize>,
    column: usize,
    frame: &Frame<'_>,
) -> Arc<LineLayout> {
    let key = cache_key(view, frame);
    if let Some(cached) = view.rows.get_mut(&(line, sub))
        && cached.key == key
        && cached.bytes == bytes
        && cached.column == column
    {
        cached.frame = view.frame;
        return cached.layout.clone();
    }
    let (text, spans) = line_data(view, buffer, line, frame, key);
    let params = LayoutParams { font: frame.font, color: frame.colors.text, tab_width: frame.tab_width, column_width: frame.column_w, spans: &spans };
    let layout = Arc::new(LineLayout::row(frame.painter, &text, bytes.clone(), column, &params));
    view.rows.insert((line, sub), CachedRow { key, bytes, column, layout: layout.clone(), frame: view.frame });
    layout
}

/// Row `row` of the view, which is row `sub` of `line`, laid out and placed.
fn row_view(view: &mut ViewState, buffer: &Buffer, frame: &Frame<'_>, row: usize, line: usize, sub: usize) -> RowView {
    let line_len = buffer.line_range(line).map_or(0, |r| r.len());
    let Some(index) = view.wrap.as_mut() else {
        let layout = layout_line(view, buffer, line, frame);
        return RowView { row, line, sub: 0, last: true, bytes: 0..line_len, layout, base_x: frame.text_x };
    };
    let wrapped = index.wrapped(buffer, line);
    let sub = sub.min(wrapped.rows.len().saturating_sub(1));
    let bytes = wrapped.range(sub, line_len);
    let column = wrapped.rows.get(sub).map_or(0, |r| r.column);
    let indent = if sub > 0 { wrapped.indent as f32 * frame.column_w } else { 0.0 };
    let last = sub + 1 >= wrapped.rows.len();
    let layout = layout_row(view, buffer, (line, sub), bytes.clone(), column, frame);
    // The row is drawn from the text's left edge (plus the line's indent on rows after the first), not from where it is in the line.
    let base_x = frame.text_x + indent - layout.x_origin();
    RowView { row, line, sub, last, bytes, layout, base_x }
}

/// The line `offset` is on and which of its rows it is drawn on: where a row ends and the next begins it is the next one, unless
/// `upstream` (then it is the end of the row before). Row 0 when lines do not wrap.
fn caret_row(view: &mut ViewState, buffer: &Buffer, offset: usize, upstream: bool) -> (usize, usize) {
    let line = buffer.line_of(offset);
    let Some(index) = view.wrap.as_mut() else { return (line, 0) };
    let byte = offset.saturating_sub(buffer.line_start(line).unwrap_or(0));
    let wrapped = index.wrapped(buffer, line);
    let sub = wrapped.row_of(byte);
    let at_row_start = wrapped.rows.get(sub).is_some_and(|r| r.start == byte);
    (line, if upstream && sub > 0 && at_row_start { sub - 1 } else { sub })
}

/// The buffer offset under a point in the screen, snapped to a character boundary, and whether it is the end of a row that is not
/// its line's last (the caret is then drawn there, not at the start of the next row).
fn offset_at(view: &mut ViewState, editor: &Editor, frame: &Frame<'_>, origin: Pos2, row_h: f32, pos: Pos2) -> (usize, bool) {
    let buffer = editor.buffer();
    let rows = view.row_count(editor);
    let row = (((pos.y - origin.y) / row_h).floor().max(0.0) as usize).min(rows.saturating_sub(1));
    let (line, sub) = match view.wrap.as_mut() {
        Some(index) => index.locate(editor, row),
        None => (editor.line_of_row(row), 0),
    };
    let line = line.min(buffer.line_count().saturating_sub(1));
    let row = row_view(view, buffer, frame, row, line, sub);
    let line_start = buffer.line_start(line).unwrap_or(0);
    let line_end = buffer.line_range(line).map_or(line_start, |r| r.end);
    let byte = row.layout.byte_at_x(pos.x - row.base_x).clamp(row.bytes.start, row.bytes.end);
    let offset = (line_start + byte).min(line_end);
    // Inside a cluster (a letter and its accent): the cluster's start.
    let offset = snap_to_cluster(buffer, offset).max(line_start);
    (offset, !row.last && offset == line_start + row.bytes.end)
}

/// The mark in the gutter of a row that goes on with the line above: a small hook pointing right, centred at `center`.
fn wrap_marker(painter: &egui::Painter, center: Pos2, column_w: f32, color: Color32) {
    let w = (column_w * 0.9).max(4.0);
    let h = w * 0.5;
    let (left, right) = (center.x - w / 2.0, center.x + w / 2.0);
    let (top, bottom) = (center.y - h / 2.0, center.y + h / 2.0);
    painter.add(egui::Shape::line(vec![pos2(left, top), pos2(left, bottom), pos2(right, bottom)], Stroke::new(1.2, color)));
    let tip = h * 0.6;
    painter
        .add(egui::Shape::line(vec![pos2(right - tip, bottom - tip), pos2(right, bottom), pos2(right - tip, bottom + tip)], Stroke::new(1.2, color)));
}

#[allow(clippy::too_many_arguments)]
fn handle_pointer(
    ui: &mut Ui,
    response: &Response,
    editor: &mut Editor,
    view: &mut ViewState,
    frame: &Frame<'_>,
    origin: Pos2,
    gutter_w: f32,
    row_h: f32,
    view_rect: Rect,
    read_only: bool,
) {
    let _ = read_only;
    let (pressed, modifiers, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers, i.pointer.interact_pos()));
    let in_gutter = pos.is_some_and(|p| p.x < view_rect.min.x + gutter_w);
    if response.hovered() && !in_gutter {
        ui.output_mut(|o| o.cursor_icon = CursorIcon::Text);
    }
    let Some(pos) = pos else { return };
    let now = ui.input(|i| i.time);
    if !ui.input(|i| i.pointer.primary_down()) {
        view.column_anchor = None;
    }
    if pressed && response.hovered() {
        response.request_focus();
        view.last_input = now;
        editor.break_undo_group();
        let (offset, at_row_end) = offset_at(view, editor, frame, origin, row_h, pos);
        view.column_anchor = None;
        if in_gutter && pos.x >= view_rect.min.x + gutter_w - FOLD_STRIP {
            // The strip at the right of the gutter is for the marks of folds: a click there is not a click on the line.
            let line = editor.buffer().line_of(offset);
            if editor.hidden_lines_after(line) > 0 {
                editor.unfold_line(line);
            } else if frame.styler.borrow_mut().as_mut().is_some_and(|styler| styler.fold_at(editor.buffer(), line).is_some()) {
                view.fold_clicked = Some(line);
            }
        } else if in_gutter {
            editor.select_line_at(offset, modifiers.command);
        } else if modifiers.alt {
            // Alt and a drag: a rectangle of text, a selection on each line.
            view.column_anchor = Some(offset);
            editor.select_columns(offset, offset);
        } else {
            if modifiers.shift {
                editor.extend_selection_to(offset);
            } else {
                editor.place_caret(offset, modifiers.command);
            }
            // A click past the end of a wrapped row puts the caret there, not at the start of the next row.
            view.set_upstream(editor, if at_row_end { vec![offset] } else { Vec::new() });
        }
    } else if response.dragged() {
        view.last_input = now;
        let (offset, at_row_end) = offset_at(view, editor, frame, origin, row_h, pos);
        match view.column_anchor {
            Some(anchor) => editor.select_columns(anchor, offset),
            None => {
                editor.extend_selection_to(offset);
                view.set_upstream(editor, if at_row_end { vec![offset] } else { Vec::new() });
            }
        }
        if !view_rect.contains(pos) {
            // Dragging past the edge scrolls.
            ui.scroll_to_rect(Rect::from_center_size(pos, vec2(1.0, 1.0)), None);
        }
    } else if response.double_clicked() && !in_gutter {
        let (offset, _) = offset_at(view, editor, frame, origin, row_h, pos);
        editor.select_word_at(offset, modifiers.command);
    } else if response.triple_clicked() && !in_gutter {
        let (offset, _) = offset_at(view, editor, frame, origin, row_h, pos);
        editor.select_line_at(offset, modifiers.command);
    }
}

/// The editor's input for one frame. The composer sorts the keyboard, the clipboard and the input method into edits in the order the
/// platform sent them (and takes what the input method used out of the input, so the Enter that confirmed a word does not also break
/// the line); a read-only view takes only keys that move and copy.
#[allow(clippy::too_many_arguments)]
fn handle_events(ui: &mut Ui, editor: &mut Editor, view: &mut ViewState, mac: bool, read_only: bool, page: usize, now: f64, focused: bool) {
    // Text that arrives with or after marked text, or as an input method's commit, is the input method's: typing aids (a quote in a tag
    // is paired) are for the keyboard. (The composer hands a commit with nothing composing over as plain text, so it is looked for here.)
    // Per text: an insertion that is one of this frame's commits is the input method's; a key pressed in the same frame is not.
    let mut commits: Vec<String> = ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                Event::Ime(egui::ImeEvent::Commit(text)) => Some(text.clone()),
                _ => None,
            })
            .collect()
    });
    let mut from_input_method = view.composer.is_composing();
    let edits = view.composer.update(ui.ctx(), focused && !read_only);
    for edit in edits {
        // The kind only: what was typed or pasted is the user's document, and a debug log gets shared.
        log::debug!(
            "editor input: {}",
            match &edit {
                ImeEdit::Preedit { .. } => "input method",
                ImeEdit::Insert(_) => "text",
                ImeEdit::Key { .. } | ImeEdit::LineBreak { .. } => "key",
                ImeEdit::Paste(_) => "paste",
                ImeEdit::Copy => "copy",
                ImeEdit::Cut => "cut",
                ImeEdit::DeleteSurrounding { .. } | ImeEdit::DeleteSurroundingBytes { .. } => "delete",
            }
        );
        match edit {
            ImeEdit::Preedit { .. } => from_input_method = true,
            ImeEdit::Insert(text) => {
                let committed = commits.iter().position(|c| *c == text).map(|i| commits.remove(i)).is_some();
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                if !text.is_empty() {
                    if from_input_method || committed {
                        editor.type_text(&text);
                    } else {
                        editor.type_input(&text);
                    }
                    view.typed = true;
                    view.last_input = now;
                }
            }
            ImeEdit::Key { key, modifiers, .. } => key_command(editor, key, modifiers, mac, page, read_only, view, now),
            ImeEdit::LineBreak { modifiers } => key_command(editor, Key::Enter, modifiers, mac, page, read_only, view, now),
            ImeEdit::Paste(text) => {
                editor.paste(&text);
                view.last_input = now;
            }
            ImeEdit::Copy => ui.ctx().copy_text(editor.copy_text()),
            ImeEdit::Cut => {
                let text = editor.cut();
                ui.ctx().copy_text(text);
                view.last_input = now;
            }
            ImeEdit::DeleteSurrounding { before_chars, after_chars } => {
                editor.delete_surrounding(before_chars, after_chars);
            }
            ImeEdit::DeleteSurroundingBytes { before_bytes, after_bytes } => {
                editor.delete_surrounding_bytes(before_bytes, after_bytes);
            }
        }
    }
    if focused && read_only {
        // Not editing, so the composer sends nothing: the keys that move and select, and copying, from the input itself.
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                Event::Copy | Event::Cut => ui.ctx().copy_text(editor.copy_text()),
                Event::Key { key, pressed: true, modifiers, .. } => key_command(editor, key, modifiers, mac, page, true, view, now),
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn key_command(editor: &mut Editor, key: Key, modifiers: Modifiers, mac: bool, page: usize, read_only: bool, view: &mut ViewState, now: f64) {
    if let Some(command) = command_for(key, modifiers, mac, page) {
        run_command(editor, view, command, read_only);
        view.last_input = now;
    }
}

fn run_command(editor: &mut Editor, view: &mut ViewState, command: Command, read_only: bool) {
    match command {
        Command::Move(motion, extend) => {
            if !move_by_rows(editor, view, motion, extend) {
                editor.move_carets(motion, extend);
            }
        }
        Command::SelectAll => editor.select_all(),
        Command::KeepPrimaryCaret => {
            editor.end_snippet();
            editor.keep_primary_only();
        }
        _ if read_only => {}
        Command::Backspace => drop(editor.backspace()),
        Command::Delete => drop(editor.delete_forward()),
        Command::DeleteWordBackward => drop(editor.delete_word_backward()),
        Command::DeleteWordForward => drop(editor.delete_word_forward()),
        Command::DeleteToLineStart => drop(editor.delete_to_line_start()),
        Command::DeleteToLineEnd => drop(editor.delete_to_line_end()),
        Command::Newline => drop(editor.insert_newline()),
        // (Inside a snippet, Tab and Shift+Tab move between its stops.)
        Command::Indent => {
            if !editor.next_stop() {
                editor.indent();
            }
        }
        Command::Outdent => {
            if !editor.previous_stop() {
                editor.outdent();
            }
        }
        Command::Undo => drop(editor.undo()),
        Command::Redo => drop(editor.redo()),
    }
}

/// Where a caret is among the rows of a wrapped line.
struct RowPosition {
    line_start: usize,
    line_len: usize,
    sub: usize,
    rows: usize,
    /// The row's bytes in the line.
    bytes: Range<usize>,
    /// The display column (of the line) the row starts at.
    column: usize,
    /// How far right the row is drawn (the line's indent on rows after the first), in columns.
    indent: usize,
}

impl RowPosition {
    /// Row `sub` of `line` (clamped to its rows).
    fn of_row(index: &mut WrapIndex, buffer: &Buffer, line: usize, sub: usize) -> Self {
        let line_start = buffer.line_start(line).unwrap_or(0);
        let line_len = buffer.line_range(line).map_or(0, |r| r.len());
        let wrapped = index.wrapped(buffer, line);
        let rows = wrapped.rows.len().max(1);
        let sub = sub.min(rows - 1);
        let column = wrapped.rows.get(sub).map_or(0, |r| r.column);
        let indent = if sub > 0 { wrapped.indent } else { 0 };
        Self { line_start, line_len, sub, rows, bytes: wrapped.range(sub, line_len), column, indent }
    }

    /// The row `offset` is drawn on (see [`caret_row`]).
    fn of_offset(index: &mut WrapIndex, buffer: &Buffer, offset: usize, upstream: bool) -> (usize, Self) {
        let line = buffer.line_of(offset);
        let byte = offset.saturating_sub(buffer.line_start(line).unwrap_or(0));
        let wrapped = index.wrapped(buffer, line);
        let mut sub = wrapped.row_of(byte);
        if upstream && sub > 0 && wrapped.rows.get(sub).is_some_and(|r| r.start == byte) {
            sub -= 1;
        }
        (line, Self::of_row(index, buffer, line, sub))
    }

    fn is_last(&self) -> bool {
        self.sub + 1 >= self.rows
    }

    fn start(&self) -> usize {
        self.line_start + self.bytes.start
    }

    fn end(&self) -> usize {
        self.line_start + self.bytes.end
    }

    fn text(&self, buffer: &Buffer) -> String {
        buffer.slice(self.start()..self.end()).unwrap_or_default()
    }

    /// How far right `offset` (on this row) is drawn, in columns from the text's left edge.
    fn visual_column(&self, buffer: &Buffer, offset: usize, tab_width: usize) -> usize {
        self.indent.saturating_add(column_in_row(&self.text(buffer), self.column, offset.saturating_sub(self.start()), tab_width))
    }

    /// The offset on this row drawn nearest to `goal` columns from the text's left edge, and whether it is the row's end on a row that
    /// is not the line's last.
    fn offset_at_visual_column(&self, buffer: &Buffer, goal: usize, tab_width: usize) -> (usize, bool) {
        let text = self.text(buffer);
        let byte = byte_at_column_in_row(&text, self.column, goal.saturating_sub(self.indent), tab_width);
        (self.start() + byte, byte >= text.len() && !self.is_last())
    }
}

/// Up, Down, Page Up, Page Down, Home and End while long lines wrap: they go by the rows on the screen. Up and Down keep the column
/// on the screen; Home goes to the start of the row, and from there (or on a line's first row) where Home goes on the line; End goes
/// to the end of the row, and from there to the end of the line. Returns `false` for other movements, or when lines do not wrap.
fn move_by_rows(editor: &mut Editor, view: &mut ViewState, motion: Motion, extend: bool) -> bool {
    let rows: Option<isize> = match motion {
        Motion::Up => Some(-1),
        Motion::Down => Some(1),
        Motion::PageUp(n) => Some(-(n.min(isize::MAX as usize) as isize)),
        Motion::PageDown(n) => Some(n.min(isize::MAX as usize) as isize),
        Motion::LineStart | Motion::LineEnd => None,
        _ => return false,
    };
    let upstream = view.upstream_heads(editor);
    let Some(index) = view.wrap.as_mut().filter(|index| index.is_ready()) else { return false };
    index.resync(editor);
    let tab = editor.settings().tab_width;
    let mut new_upstream = Vec::new();
    editor.move_carets_to(extend, |ed, caret| {
        let buffer = ed.buffer();
        let head = caret.head();
        let (line, here) = RowPosition::of_offset(index, buffer, head, upstream.contains(&head));
        match (rows, motion) {
            (Some(delta), _) => {
                let goal = caret.goal.unwrap_or_else(|| here.visual_column(buffer, head, tab));
                let row = index.first_row(ed, line).saturating_add(here.sub);
                let Some(target) = row.checked_add_signed(delta) else { return (0, Some(goal)) };
                if target >= index.total_rows(ed) {
                    return (buffer.len(), Some(goal));
                }
                let (line, sub) = index.locate(ed, target);
                let there = RowPosition::of_row(index, buffer, line, sub);
                let (offset, at_end) = there.offset_at_visual_column(buffer, goal, tab);
                if at_end {
                    new_upstream.push(offset);
                }
                (offset, Some(goal))
            }
            (None, Motion::LineStart) => {
                if here.sub == 0 || head == here.start() {
                    (smart_home(buffer, head), None)
                } else {
                    (here.start(), None)
                }
            }
            _ => {
                let line_end = here.line_start + here.line_len;
                // On a row that is not the line's last: to its end (drawn there), and from there to the end of the line.
                if here.is_last() || (head == here.end() && upstream.contains(&head)) {
                    (line_end, None)
                } else {
                    new_upstream.push(here.end());
                    (here.end(), None)
                }
            }
        }
    });
    view.set_upstream(editor, new_upstream);
    true
}

fn draw_preedit(painter: &egui::Painter, preedit: &Preedit<'_>, caret: Rect, font: &FontId, colors: &EditorColors, row_h: f32, column_w: f32) {
    let galley = painter.layout_no_wrap(preedit.text.to_owned(), font.clone(), colors.text);
    let rect = Rect::from_min_size(pos2(caret.min.x, caret.min.y - 1.0), vec2(galley.size().x.max(column_w), row_h));
    painter.rect_filled(rect, 2.0, colors.preedit_background);
    painter.galley(pos2(rect.min.x, rect.min.y + ((row_h - galley.size().y) / 2.0).max(0.0)), galley.clone(), colors.text);
    // The part the input method is converting is underlined thickly, the rest thinly.
    let underline = |from: usize, to: usize, width: f32| {
        let x0 = rect.min.x + galley.pos_from_cursor(egui::text::CCursor::new(from)).min.x;
        let x1 = rect.min.x + galley.pos_from_cursor(egui::text::CCursor::new(to)).min.x;
        painter.line_segment([pos2(x0, rect.max.y - 2.0), pos2(x1.max(x0 + 1.0), rect.max.y - 2.0)], Stroke::new(width, colors.caret));
    };
    let total = preedit.text.chars().count();
    underline(0, total, 1.0);
    if let Some(active) = preedit.active {
        underline(active.start.min(total), active.end.min(total), 2.0);
    }
}

/// A zigzag line from `x0` to `x1` at height `y`, only as far as the painter's clip rectangle shows.
fn wavy_underline(painter: &egui::Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    let clip = painter.clip_rect();
    let (x0, x1) = (x0.max(clip.min.x), x1.min(clip.max.x));
    if x1 <= x0 || !x0.is_finite() || !x1.is_finite() {
        return;
    }
    const STEP: f32 = 2.5;
    const AMPLITUDE: f32 = 1.4;
    let mut points = Vec::new();
    let (mut x, mut up) = (x0, false);
    while x < x1 {
        points.push(pos2(x, if up { y - AMPLITUDE } else { y + AMPLITUDE }));
        x += STEP;
        up = !up;
    }
    points.push(pos2(x1, if up { y - AMPLITUDE } else { y + AMPLITUDE }));
    painter.add(egui::Shape::line(points, Stroke::new(1.0, color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scroll_range_counts_display_columns_not_bytes() {
        // Forty tabs are forty bytes and a hundred and sixty columns; forty wide characters are a hundred and twenty bytes and eighty columns.
        let mut view = ViewState::new();
        // The caret is on the first line, so the first look at the document is what has to measure the others.
        let editor = Editor::new(&format!("x\n{}\n{}", "\t".repeat(40), "日".repeat(40)));
        update_max_columns(&editor, &mut view);
        assert_eq!(view.max_columns, 160);
    }

    #[test]
    fn a_layout_made_for_another_font_is_not_reused() {
        let ctx = egui::Context::default();
        let buffer = Buffer::from_text("hello");
        let colors = EditorColors::light();
        let mut view = ViewState::new();
        let mut same = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let mut layout_with = |font: &FontId, column_w: f32| {
                let frame = Frame {
                    painter: &painter,
                    font,
                    colors: &colors,
                    column_w,
                    tab_width: 4,
                    scroll_x: 0.0,
                    version: 0,
                    text_x: 0.0,
                    styler: std::cell::RefCell::new(None),
                };
                layout_line(&mut view, &buffer, 0, &frame)
            };
            let mono = FontId::monospace(13.0);
            let first = layout_with(&mono, 8.0);
            let again = layout_with(&mono, 8.0);
            let other_family = layout_with(&FontId::proportional(13.0), 8.0);
            let back = layout_with(&mono, 8.0);
            let other_width = layout_with(&mono, 9.0);
            same = Some((
                Arc::ptr_eq(&first, &again),
                Arc::ptr_eq(&again, &other_family),
                Arc::ptr_eq(&back, &other_family),
                Arc::ptr_eq(&back, &other_width),
            ));
        });
        output.textures_delta.clear();
        assert_eq!(same, Some((true, false, false, false)), "same font reused; another family or glyph width laid out again");
    }

    #[test]
    fn the_range_follows_a_caret_line_that_grows() {
        let mut view = ViewState::new();
        let mut editor = Editor::new("ab");
        update_max_columns(&editor, &mut view);
        assert_eq!(view.max_columns, 2);
        editor.set_selection(2, 2);
        editor.type_text("\t\t\t");
        update_max_columns(&editor, &mut view);
        assert_eq!(view.max_columns, 12, "the tabs go to columns 4, 8 and 12");
    }

    /// A view whose lines wrap at `width` columns, as if it had been drawn that wide (the metric is columns: no fonts needed).
    fn wrapping_view(editor: &Editor, width: usize) -> ViewState {
        let mut view = ViewState::new();
        let mut index = WrapIndex::default();
        index.sync(editor, width, editor.settings().tab_width);
        while index.measure_some(editor.buffer()) {}
        view.wrap = Some(index);
        view
    }

    fn press(editor: &mut Editor, view: &mut ViewState, motion: Motion, extend: bool) {
        run_command(editor, view, Command::Move(motion, extend), false);
    }

    fn head(editor: &Editor) -> usize {
        editor.primary().head()
    }

    // "aaaa bbbb cccc " is 15 columns: at width 16 the next word does not fit after it, so each copy is a row.
    const LINE: &str = "aaaa bbbb cccc aaaa bbbb cccc aaaa bbbb cccc";

    #[test]
    fn up_and_down_go_by_rows_and_keep_the_column() {
        let mut editor = Editor::new(&format!("{LINE}\nshort"));
        let mut view = wrapping_view(&editor, 16);
        // Rows: 0..15, 15..30, 30..44 on line 0; then line 1.
        assert_eq!(view.row_count(&editor), 4);
        editor.set_selection(7, 7); // in the first `bbbb`
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 22, "the same column on the next row of the same line");
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 37);
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 45 + 5, "the next line is shorter: its end, and the column is kept");
        press(&mut editor, &mut view, Motion::Up, false);
        assert_eq!(head(&editor), 37, "back to column 7");
        press(&mut editor, &mut view, Motion::Up, true);
        assert_eq!(editor.primary().sel, Selection { anchor: 37, head: 22 }, "Shift extends");
        press(&mut editor, &mut view, Motion::PageUp(10), false);
        assert_eq!(head(&editor), 0, "past the top: the start");
        press(&mut editor, &mut view, Motion::PageDown(2), false);
        assert_eq!(head(&editor), 37, "two rows down, and still column 7 (the top did not forget it)");
        press(&mut editor, &mut view, Motion::PageDown(10), false);
        assert_eq!(head(&editor), editor.buffer().len(), "past the bottom: the end");
    }

    #[test]
    fn home_and_end_go_to_the_row_then_the_line() {
        let mut editor = Editor::new(&format!("  {LINE}"));
        let mut view = wrapping_view(&editor, 16);
        let wrapped = xmlcraft_editor::wrap::wrap_line(&editor.text(), 16, 4);
        let second = wrapped.rows[1].start;
        let third = wrapped.rows[2].start;
        editor.set_selection(second + 3, second + 3);
        press(&mut editor, &mut view, Motion::LineEnd, false);
        assert_eq!(head(&editor), third, "the end of the row");
        let upstream = view.upstream_heads(&editor).contains(&third);
        assert_eq!(caret_row(&mut view, editor.buffer(), third, upstream), (0, 1), "drawn on the row it ends");
        press(&mut editor, &mut view, Motion::LineEnd, false);
        assert_eq!(head(&editor), editor.buffer().len(), "then the end of the line");
        editor.set_selection(second + 3, second + 3);
        press(&mut editor, &mut view, Motion::LineStart, false);
        assert_eq!(head(&editor), second, "the start of the row");
        press(&mut editor, &mut view, Motion::LineStart, false);
        assert_eq!(head(&editor), 2, "then where Home goes on the line: its first non-blank character");
        press(&mut editor, &mut view, Motion::LineStart, false);
        assert_eq!(head(&editor), 0, "and then its start");
        // Down from the first row to the second keeps the column on the screen: the second row is drawn two columns in.
        editor.set_selection(5, 5);
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), second + 3, "column 5 on the screen is the fourth character of the indented row");
        press(&mut editor, &mut view, Motion::Up, false);
        assert_eq!(head(&editor), 5);
        // From the end of a row (drawn there), Home goes to the start of that row, not of the next.
        editor.set_selection(second + 3, second + 3);
        press(&mut editor, &mut view, Motion::LineEnd, false);
        press(&mut editor, &mut view, Motion::LineStart, false);
        assert_eq!(head(&editor), second);
    }

    #[test]
    fn a_caret_at_the_end_of_a_row_moves_down_from_that_row() {
        let mut editor = Editor::new(LINE);
        let mut view = wrapping_view(&editor, 16);
        editor.set_selection(3, 3);
        press(&mut editor, &mut view, Motion::LineEnd, false);
        assert_eq!(head(&editor), 15);
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 30, "from the end of row 0 to the end of row 1 (column 15, its end)");
        assert_eq!(view.upstream_heads(&editor), [30], "and it is drawn at the end of row 1");
        // Any other change of the carets forgets where they were drawn.
        editor.set_selection(29, 29);
        assert!(view.upstream_heads(&editor).is_empty());
    }

    #[test]
    fn without_wrapping_the_editor_moves_by_lines() {
        let mut editor = Editor::new(&format!("{LINE}\nshort"));
        let mut view = ViewState::new();
        editor.set_selection(7, 7);
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 45 + 5, "the next line");
    }

    #[test]
    fn rows_over_folds_and_wide_characters() {
        // Line 1 is hidden by a fold; the wide characters take two columns each, so eight of them fill a row of 16.
        let wide = "日".repeat(12);
        let mut editor = Editor::new(&format!("{wide}\nhidden\n{wide}"));
        editor.fold_lines(0, 1);
        let mut view = wrapping_view(&editor, 16);
        assert_eq!(view.row_count(&editor), 4, "two rows each for lines 0 and 2; none for line 1");
        editor.set_selection(3 * 3, 3 * 3); // column 6 on row 0
        press(&mut editor, &mut view, Motion::Down, false);
        assert_eq!(head(&editor), 3 * 11, "row 1 has four characters: column 6 is the fourth");
        press(&mut editor, &mut view, Motion::Down, false);
        let line2 = editor.buffer().line_start(2).unwrap_or(0);
        assert_eq!(head(&editor), line2 + 3 * 3, "over the fold to line 2, column 6");
    }
}
