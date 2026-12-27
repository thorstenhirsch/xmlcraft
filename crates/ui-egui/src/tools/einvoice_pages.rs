//! The pages of an invoice PDF, on the Pages tab of the E-Rechnung tool window: of the hybrid PDF just made, or of the PDF document
//! being shown. A page is drawn on a thread of its own (`xmlcraft_pdf_render`), given up after [`LIMIT`], and shown as a picture of the
//! page over the pasteboard, with previous and next page, fit width and zoom.
//!
//! The state holds the file the page number belongs to (by identity, not by contents: a new file is another `Arc`), so another file
//! starts at its first page, and a page drawn for another file is never shown.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use xmlcraft_pdf_render as render;

use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, icons, widgets};

/// How long a page may take to draw.
const LIMIT: Duration = Duration::from_secs(20);
/// The most drawings that may be running (one that was given up stops at its next step, or goes on if it is stuck).
const MAX_THREADS: usize = 3;
/// How long a changed width is left alone before the page is drawn again, in seconds.
const RESIZE_WAIT: f64 = 0.15;
/// The steps of zoom in and zoom out, as factors of the size on paper.
const ZOOMS: [f32; 12] = [0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0];
/// The logical points of egui to a point of paper at 100 %: 96 to the inch.
const POINT: f32 = 96.0 / 72.0;
/// The size of a page not drawn yet, in points (A4).
const UNKNOWN: (f32, f32) = (595.0, 842.0);
/// The space around the page.
const MARGIN: f32 = 14.0;
/// The space between the controls of the toolbar.
const BETWEEN: f32 = 4.0;

/// How large the page is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Zoom {
    #[default]
    Fit,
    /// A factor of the size on paper.
    Factor(f32),
}

/// Which PDF of the document is shown when there are two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Source {
    /// The hybrid PDF just made from the invoice.
    #[default]
    Made,
    /// The PDF the document was opened from.
    Opened,
}

/// What is to be drawn: of which file, which page, how many pixels wide.
#[derive(Clone)]
struct Want {
    pdf: Arc<Vec<u8>>,
    page: usize,
    width: u32,
}

impl Want {
    fn same_page(&self, other: &Want) -> bool {
        Arc::ptr_eq(&self.pdf, &other.pdf) && self.page == other.page
    }

    fn same(&self, other: &Want) -> bool {
        self.same_page(other) && self.width == other.width
    }
}

/// The picture of a page.
struct Shown {
    want: Want,
    /// Kept until it is uploaded to the graphics card.
    image: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    points: (f32, f32),
    pages: usize,
    limited: bool,
    notes: Vec<render::Note>,
}

/// A drawing under way.
struct Pending {
    serial: u64,
    want: Want,
    cancel: Arc<AtomicBool>,
    deadline: Deadline,
}

/// When a drawing is given up. (The web draws at once, and has no clock of this kind.)
#[derive(Clone, Copy)]
struct Deadline(#[cfg(not(target_arch = "wasm32"))] std::time::Instant);

impl Deadline {
    fn start() -> Self {
        Self(
            #[cfg(not(target_arch = "wasm32"))]
            std::time::Instant::now(),
        )
    }

    /// The time left, `None` when it is up.
    fn left(self, limit: Duration) -> Option<Duration> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            limit.checked_sub(self.0.elapsed()).filter(|d| !d.is_zero())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Some(limit)
        }
    }
}

/// Counts a drawing thread until it ends, however it ends.
struct Running(Arc<AtomicUsize>);

impl Running {
    fn start(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The state of the Pages tab.
#[derive(Default)]
pub(crate) struct Preview {
    /// The page, from 0.
    page: usize,
    zoom: Zoom,
    pub(crate) source: Source,
    /// The file the page number belongs to.
    of: Option<Arc<Vec<u8>>>,
    shown: Option<Shown>,
    pending: Option<Pending>,
    failed: Option<(Want, String)>,
    /// A changed width, and when (egui time) it is drawn.
    due: Option<(Want, f64)>,
    /// A place marked on a page (from 0), in points from the top left, and whether it is still to be scrolled into view.
    mark: Option<(usize, [f32; 4])>,
    reveal: bool,
    running: Arc<AtomicUsize>,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview").field("page", &self.page).field("zoom", &self.zoom).field("source", &self.source).finish_non_exhaustive()
    }
}

/// A click on a page button or a key: what it asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    First,
    Previous,
    Next,
    Last,
}

/// What the Pages tab asked for, to be done by the app after the tab is drawn.
pub(crate) struct Draw {
    want: Want,
    max_side: u32,
}

impl Preview {
    /// For `ui.state`.
    pub(crate) fn state(&self) -> serde_json::Value {
        let pages = self.shown.as_ref().map(|s| s.pages);
        let zoom = match self.zoom {
            Zoom::Fit => serde_json::json!("fit"),
            Zoom::Factor(f) => serde_json::json!((f * 100.0).round()),
        };
        serde_json::json!({
            "page": self.page.saturating_add(1),
            "pages": pages,
            "zoom": zoom,
            "drawing": self.pending.is_some(),
            "drawn": self.shown.as_ref().filter(|s| s.want.page == self.page).map(|s| s.want.width),
            "error": self.failed.as_ref().map(|(_, why)| why),
        })
    }

    /// Whether the drawing `serial` is one this preview asked for.
    pub(crate) fn is_waiting(&self, serial: u64) -> bool {
        self.pending.as_ref().is_some_and(|p| p.serial == serial)
    }

    /// The pages of the file shown, once one was drawn.
    fn pages(&self) -> Option<usize> {
        self.shown.as_ref().map(|s| s.pages)
    }

    fn turn(&mut self, turn: Turn) {
        let last = self.pages().map_or(self.page, |p| p.saturating_sub(1));
        self.page = match turn {
            Turn::First => 0,
            Turn::Previous => self.page.saturating_sub(1),
            Turn::Next => self.page.saturating_add(1).min(last),
            Turn::Last => last,
        };
    }

    /// Show the page of `pdf` with `rect` marked on it.
    pub(crate) fn point_at(&mut self, pdf: &Arc<Vec<u8>>, page: usize, rect: [f32; 4]) {
        self.follow(pdf);
        self.page = page;
        self.mark = Some((page, rect));
        self.reveal = true;
    }

    pub(crate) fn unmark(&mut self) {
        self.mark = None;
        self.reveal = false;
    }

    /// Show `pdf`; another file than before starts at its first page, with nothing of the old one.
    fn follow(&mut self, pdf: &Arc<Vec<u8>>) {
        if self.of.as_ref().is_some_and(|of| Arc::ptr_eq(of, pdf)) {
            return;
        }
        self.of = Some(pdf.clone());
        self.page = 0;
        self.shown = None;
        self.failed = None;
        self.due = None;
        self.unmark();
        self.cancel();
    }

    fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Give a drawing up that has taken longer than `limit`. Returns the time left of one that has not.
    fn give_up_if_late(&mut self, limit: Duration) -> Option<Duration> {
        let pending = self.pending.as_ref()?;
        if let Some(left) = pending.deadline.left(limit) {
            return Some(left);
        }
        let want = pending.want.clone();
        self.cancel();
        let why = fmt(tl!("Drawing the page took more than {seconds} seconds and was given up."), &[("seconds", &limit.as_secs().to_string())]);
        self.failed = Some((want, why));
        None
    }

    /// The answer of a drawing thread, whatever is shown. One of a drawing given up is dropped.
    pub(crate) fn drawn(&mut self, serial: u64, result: Result<render::Page, String>) {
        let Some(pending) = self.pending.take_if(|p| p.serial == serial) else { return };
        let want = pending.want;
        let page = match result {
            Ok(page) => page,
            Err(why) => {
                self.failed = Some((want, why));
                return;
            }
        };
        let size = [page.width as usize, page.height as usize];
        if size[0].checked_mul(size[1]).and_then(|n| n.checked_mul(4)) != Some(page.rgba.len()) || page.rgba.is_empty() {
            self.failed = Some((want, tl!("The picture of the page is not whole.").to_owned()));
            return;
        }
        self.failed = None;
        self.shown = Some(Shown {
            image: Some(egui::ColorImage::from_rgba_premultiplied(size, &page.rgba)),
            // The picture on screen stays until the new one is there, so a new zoom does not flash.
            texture: self.shown.take().filter(|s| s.want.same_page(&want)).and_then(|s| s.texture),
            points: page.points,
            pages: page.pages,
            limited: page.limited,
            notes: page.notes,
            want,
        });
    }
}

impl XmlCraftApp {
    /// The state of the E-Rechnung tool's Pages tab, as `ui.state` reports it: the page (from 1), how many there are, the zoom, whether a
    /// page is being drawn, the pixels of the page shown, and why the last one was not drawn.
    pub fn pdf_pages_state(&self) -> serde_json::Value {
        self.einvoice.preview.state()
    }

    /// Draw a page for the Pages tab on a thread.
    pub(crate) fn draw_pdf_page(&mut self, draw: Draw) {
        self.start_drawing(draw, false);
    }

    /// Draw a page of the preview on the PDF tab.
    pub(crate) fn draw_preview_page(&mut self, draw: Draw) {
        self.start_drawing(draw, true);
    }

    fn pages_of(&mut self, live: bool) -> &mut Preview {
        if live { &mut self.einvoice.live_pages } else { &mut self.einvoice.preview }
    }

    fn start_drawing(&mut self, draw: Draw, live: bool) {
        let Draw { want, max_side } = draw;
        let preview = self.pages_of(live);
        preview.cancel();
        preview.due = None;
        if preview.running.load(Ordering::Relaxed) >= MAX_THREADS {
            preview.failed = Some((want, tl!("The renderer is still busy with earlier pages.").to_owned()));
            return;
        }
        let running = Running::start(&preview.running);
        let serial = self.next_http_serial();
        let cancel = Arc::new(AtomicBool::new(false));
        let (bytes, stop) = (want.pdf.clone(), cancel.clone());
        let request = render::Request { page: want.page, scale: render::Scale::Width(want.width), max_side };
        let started = self.spawn_worker("pdf-render", Some(render::STACK_BYTES), move || {
            let _running = running;
            let result = render::render(bytes, &request, stop).map_err(|e| e.to_string());
            Outcome::PdfPage { serial, result: Box::new(result) }
        });
        let preview = self.pages_of(live);
        match started {
            Ok(()) => {
                preview.failed = None;
                preview.pending = Some(Pending { serial, want, cancel, deadline: Deadline::start() });
            }
            Err(why) => preview.failed = Some((want, why)),
        }
    }
}

/// The factor a page of `points` is shown at: what fits `width` logical points, or the zoom chosen.
fn factor(zoom: Zoom, points: (f32, f32), width: f32) -> f32 {
    match zoom {
        Zoom::Fit => (width / (points.0.max(1.0) * POINT)).clamp(0.02, 8.0),
        Zoom::Factor(f) => f.clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]),
    }
}

/// The next step of zoom above (`up`) or below the factor shown.
fn step(current: f32, up: bool) -> f32 {
    let next = if up { ZOOMS.iter().copied().find(|z| *z > current * 1.01) } else { ZOOMS.iter().rev().copied().find(|z| *z < current * 0.99) };
    next.unwrap_or(if up { ZOOMS[ZOOMS.len() - 1] } else { ZOOMS[0] })
}

/// The pixels to draw a page of `logical` points across at, in steps of 8 so a small change of the window draws nothing again.
fn pixels(logical: f32, pixels_per_point: f32) -> u32 {
    let wanted = (logical * pixels_per_point).clamp(16.0, render::MAX_SIDE as f32);
    ((wanted / 8.0).ceil() as u32).saturating_mul(8).min(render::MAX_SIDE)
}

/// What a note about a picture says.
fn note_text(note: render::Note) -> &'static str {
    match note {
        render::Note::ImageMissing => tl!("An image could not be decoded and is missing."),
        render::Note::FontUnsupported => tl!("A font could not be used, so some text may be missing."),
        render::Note::ContentCut => tl!("A part of the page's content is missing."),
        render::Note::CutOff => tl!("The file has no end marker: it seems cut off."),
    }
}

/// The toolbar and the page of `pdf`, filling the rest of the panel. Returns the drawing to start, if one is needed.
pub(crate) fn show(ui: &mut egui::Ui, preview: &mut Preview, pdf: &Arc<Vec<u8>>) -> Option<Draw> {
    preview.follow(pdf);
    if let Some(left) = preview.give_up_if_late(LIMIT) {
        ui.ctx().request_repaint_after(left.min(Duration::from_millis(500)));
    }
    let current = preview.shown.as_ref().filter(|s| s.want.page == preview.page);
    let points = current.map_or_else(|| preview.shown.as_ref().map_or(UNKNOWN, |s| s.points), |s| s.points);
    // The room for the page: less the margins and the scroll bar.
    let room = (ui.available_width() - 2.0 * MARGIN - 8.0).max(40.0);
    let shown_factor = factor(preview.zoom, points, room);
    toolbar(ui, preview, shown_factor);
    let notes = preview.shown.as_ref().filter(|s| s.want.page == preview.page).map(|s| (s.limited, s.notes.clone()));
    if let Some((limited, notes)) = notes {
        if limited && matches!(preview.zoom, Zoom::Factor(_)) {
            kit::help(ui, tl!("Shown at a lower resolution than this zoom asks for."));
        }
        for note in notes {
            kit::help(ui, note_text(note));
        }
    }
    ui.add_space(4.0);

    let size = egui::vec2(points.0 * POINT * shown_factor, points.1 * POINT * shown_factor);
    let ppp = ui.ctx().pixels_per_point();
    let want = Want { pdf: pdf.clone(), page: preview.page, width: pixels(size.x, ppp) };
    let max_side = u32::try_from(ui.input(|i| i.max_texture_side)).unwrap_or(render::MAX_SIDE).min(render::MAX_SIDE);

    upload(ui.ctx(), preview);
    canvas(ui, preview, &want, size);

    // Draw what is wanted, unless it is there, under way or has failed.
    let have = |w: &Want| w.same(&want);
    if preview.shown.as_ref().is_some_and(|s| have(&s.want)) {
        preview.due = None;
        return None;
    }
    if preview.pending.as_ref().is_some_and(|p| have(&p.want)) || preview.failed.as_ref().is_some_and(|(w, _)| have(w)) {
        return None;
    }
    // Only the width changed (the window is being resized): wait until it stands still.
    let resized =
        preview.shown.as_ref().is_some_and(|s| s.want.same_page(&want)) || preview.pending.as_ref().is_some_and(|p| p.want.same_page(&want));
    if resized {
        let now = ui.input(|i| i.time);
        match &preview.due {
            Some((w, at)) if have(w) => {
                if now < *at {
                    ui.ctx().request_repaint_after(Duration::from_secs_f64((*at - now).max(0.0)));
                    return None;
                }
            }
            _ => {
                preview.due = Some((want, now + RESIZE_WAIT));
                ui.ctx().request_repaint_after(Duration::from_secs_f64(RESIZE_WAIT));
                return None;
            }
        }
    }
    Some(Draw { want, max_side })
}

/// The picture that arrived goes to the graphics card.
fn upload(ctx: &egui::Context, preview: &mut Preview) {
    let Some(shown) = preview.shown.as_mut() else { return };
    if let Some(image) = shown.image.take() {
        shown.texture = Some(ctx.load_texture("xmlcraft-invoice-page", image, egui::TextureOptions::LINEAR));
    }
}

/// Previous and next page, then zoom: on one row when there is room, else the zoom below.
fn toolbar(ui: &mut egui::Ui, preview: &mut Preview, shown_factor: f32) {
    let font = theme::medium(12.5);
    let number = preview.page.saturating_add(1).to_string();
    let label = match preview.pages() {
        Some(p) => fmt(tl!("Page {page} of {pages}"), &[("page", &number), ("pages", &p.to_string())]),
        None => fmt(tl!("Page {page}"), &[("page", &number)]),
    };
    let percent = |factor: f32| fmt(tl!("{percent}%"), &[("percent", &((factor * 100.0).round() as u32).to_string())]);
    // Five buttons, the two texts (the zoom at its widest) and what is between them.
    let widest = widgets::text_width(ui, &percent(ZOOMS[ZOOMS.len() - 1]), &font);
    let needed = 5.0 * kit::TOOL_CONTROL + widgets::text_width(ui, &label, &font) + widest + kit::GAP_GROUP + 7.0 * BETWEEN;
    if ui.available_width() >= needed {
        ui.horizontal(|ui| {
            turn_controls(ui, preview, &label);
            ui.add_space(kit::GAP_GROUP);
            zoom_controls(ui, preview, shown_factor, &percent(shown_factor));
        });
    } else {
        ui.horizontal(|ui| turn_controls(ui, preview, &label));
        ui.horizontal(|ui| zoom_controls(ui, preview, shown_factor, &percent(shown_factor)));
    }
}

/// An icon button of the toolbar, greyed out when it can do nothing.
fn tool_button(ui: &mut egui::Ui, enabled: bool, icon: &str, selected: bool, name: &str) -> bool {
    ui.add_enabled_ui(enabled, |ui| icons::button(ui, icon, kit::TOOL_CONTROL, selected, name)).inner.clicked()
}

fn turn_controls(ui: &mut egui::Ui, preview: &mut Preview, label: &str) {
    ui.spacing_mut().item_spacing.x = BETWEEN;
    let t = Tokens::get(ui.ctx());
    let next = preview.pages().is_some_and(|p| preview.page.saturating_add(1) < p);
    if tool_button(ui, preview.page > 0, "chevron-left", false, tl!("Previous page")) {
        preview.turn(Turn::Previous);
    }
    ui.label(egui::RichText::new(label).font(theme::medium(12.5)).color(t.text));
    if tool_button(ui, next, "chevron-right", false, tl!("Next page")) {
        preview.turn(Turn::Next);
    }
}

fn zoom_controls(ui: &mut egui::Ui, preview: &mut Preview, shown_factor: f32, percent: &str) {
    ui.spacing_mut().item_spacing.x = BETWEEN;
    let t = Tokens::get(ui.ctx());
    if tool_button(ui, shown_factor > ZOOMS[0], "minus", false, tl!("Zoom out")) {
        preview.zoom = Zoom::Factor(step(shown_factor, false));
    }
    ui.label(egui::RichText::new(percent).font(theme::medium(12.5)).color(t.text));
    if tool_button(ui, shown_factor < ZOOMS[ZOOMS.len() - 1], "plus", false, tl!("Zoom in")) {
        preview.zoom = Zoom::Factor(step(shown_factor, true));
    }
    if tool_button(ui, true, "arrow-left-right", preview.zoom == Zoom::Fit, tl!("Fit width")) {
        preview.zoom = Zoom::Fit;
    }
}

/// The pasteboard with the page on it. It takes the keyboard when clicked: arrows and Page Up and Down turn pages, `+`, `-` and `0`
/// zoom, and the wheel with Ctrl (Cmd) zooms.
fn canvas(ui: &mut egui::Ui, preview: &mut Preview, want: &Want, size: egui::Vec2) {
    let t = Tokens::get(ui.ctx());
    let area = ui.available_rect_before_wrap();
    if area.width() < 1.0 || area.height() < 1.0 {
        return;
    }
    ui.painter().rect_filled(area, 6.0, t.pasteboard);
    let shown_here = preview.shown.as_ref().filter(|s| s.want.same_page(want));
    let failure = preview.failed.as_ref().filter(|(w, _)| w.same_page(want)).map(|(_, why)| why.clone());
    let label = match shown_here {
        Some(s) => {
            fmt(tl!("Page {page} of {pages}, picture"), &[("page", &want.page.saturating_add(1).to_string()), ("pages", &s.pages.to_string())])
        }
        None => fmt(tl!("Page {page}, not drawn yet"), &[("page", &want.page.saturating_add(1).to_string())]),
    };
    let texture = shown_here.and_then(|s| s.texture.as_ref()).map(egui::TextureHandle::id);
    let mut retry = false;
    let mark = preview.mark.filter(|(page, _)| *page == want.page).zip(shown_here.map(|s| s.points));
    let reveal = preview.reveal;
    let mut revealed = false;
    let response = egui::ScrollArea::both()
        .id_salt("xmlcraft-einvoice-pages")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let room = ui.available_size();
            let content = egui::vec2((size.x + 2.0 * MARGIN).max(room.x), (size.y + 2.0 * MARGIN).max(room.y));
            let (rect, response) = ui.allocate_exact_size(content, egui::Sense::click());
            if let Some(texture) = texture {
                let page = egui::Rect::from_min_size(egui::pos2((rect.center().x - size.x / 2.0).floor(), rect.top() + MARGIN), size);
                ui.painter().rect_filled(page.translate(egui::vec2(0.0, 2.0)).expand(1.0), 1.0, t.page_shadow);
                ui.painter().image(texture, page, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                ui.painter().rect_stroke(page, 0.0, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Outside);
                if let Some(((_, at), points)) = mark {
                    let scale = size.x / points.0.max(1.0);
                    let marked = egui::Rect::from_min_max(page.min + egui::vec2(at[0], at[1]) * scale, page.min + egui::vec2(at[2], at[3]) * scale)
                        .expand(3.0);
                    ui.painter().rect_filled(marked, 3.0, t.accent.gamma_multiply(0.18));
                    ui.painter().rect_stroke(marked, 3.0, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Outside);
                    if reveal {
                        ui.scroll_to_rect(marked, Some(egui::Align::Center));
                        revealed = true;
                    }
                }
            }
            response
        })
        .inner;
    if revealed {
        preview.reveal = false;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
    if response.clicked() {
        response.request_focus();
    }
    if response.has_focus() {
        ui.painter().rect_stroke(area, 6.0, egui::Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        keys(ui, preview, &response, size);
    }
    if response.contains_pointer() {
        let zoom = ui.input(|i| i.zoom_delta());
        if zoom != 1.0 && zoom.is_finite() {
            let now = factor(preview.zoom, shown_here_points(preview, want), area.width() - 2.0 * MARGIN - 8.0);
            preview.zoom = Zoom::Factor((now * zoom).clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]));
        }
    }

    // Over the page: what is going on.
    let waiting = preview.pending.as_ref().is_some_and(|p| p.want.same_page(want));
    if let Some(why) = failure {
        overlay(ui, area, |ui| {
            kit::banner(ui, Tone::Bad, &fmt(tl!("The page was not drawn: {why}"), &[("why", &why)]));
            if kit::pill_sized(ui, kit::PillKind::Secondary, None, tl!("Try again"), kit::TOOL_CONTROL).clicked() {
                retry = true;
            }
        });
    } else if texture.is_none() {
        overlay(ui, area, |ui| {
            ui.spinner();
            ui.label(fmt(tl!("Drawing page {page}…"), &[("page", &want.page.saturating_add(1).to_string())]));
        });
    } else if waiting {
        let corner = egui::Rect::from_min_size(area.right_top() + egui::vec2(-32.0, 8.0), egui::vec2(20.0, 20.0));
        ui.put(corner, egui::Spinner::new());
    }
    if retry {
        preview.failed = None;
    }
}

fn shown_here_points(preview: &Preview, want: &Want) -> (f32, f32) {
    preview.shown.as_ref().filter(|s| s.want.same_page(want)).map_or(UNKNOWN, |s| s.points)
}

/// A centred column over `area`.
fn overlay(ui: &mut egui::Ui, area: egui::Rect, add: impl FnOnce(&mut egui::Ui)) {
    let width = (area.width() - 40.0).clamp(80.0, 360.0);
    let rect = egui::Rect::from_center_size(area.center(), egui::vec2(width, area.height().min(160.0)));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)), add);
}

/// The keys of the focused page.
fn keys(ui: &mut egui::Ui, preview: &mut Preview, response: &egui::Response, size: egui::Vec2) {
    let filter = egui::EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: true, escape: false };
    ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
    let pressed =
        |ui: &mut egui::Ui, keys: &[egui::Key]| ui.input_mut(|i| keys.iter().fold(false, |any, k| i.consume_key(egui::Modifiers::NONE, *k) | any));
    use egui::Key;
    if pressed(ui, &[Key::ArrowLeft, Key::PageUp]) {
        preview.turn(Turn::Previous);
    }
    if pressed(ui, &[Key::ArrowRight, Key::PageDown]) {
        preview.turn(Turn::Next);
    }
    if pressed(ui, &[Key::Home]) {
        preview.turn(Turn::First);
    }
    if pressed(ui, &[Key::End]) {
        preview.turn(Turn::Last);
    }
    let shown = preview.shown.as_ref().map_or(UNKNOWN, |s| s.points);
    let now = size.x / (shown.0.max(1.0) * POINT);
    if pressed(ui, &[Key::Plus, Key::Equals]) {
        preview.zoom = Zoom::Factor(step(now, true));
    }
    if pressed(ui, &[Key::Minus]) {
        preview.zoom = Zoom::Factor(step(now, false));
    }
    if pressed(ui, &[Key::Num0]) {
        preview.zoom = Zoom::Fit;
    }
    // Up and down move the page under the view.
    if pressed(ui, &[Key::ArrowUp]) {
        ui.scroll_with_delta(egui::vec2(0.0, 40.0));
    }
    if pressed(ui, &[Key::ArrowDown]) {
        ui.scroll_with_delta(egui::vec2(0.0, -40.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_go_up_and_down_and_stop_at_the_ends() {
        assert_eq!(step(1.0, true), 1.25);
        assert_eq!(step(1.0, false), 0.75);
        assert_eq!(step(0.57, true), 0.67, "from what fit width shows");
        assert_eq!(step(4.0, true), 4.0);
        assert_eq!(step(0.25, false), 0.25);
        assert_eq!(factor(Zoom::Factor(100.0), (595.0, 842.0), 300.0), 4.0);
        let fit = factor(Zoom::Fit, (595.0, 842.0), 397.0);
        assert!((fit - 0.5).abs() < 0.01, "{fit}");
    }

    #[test]
    fn a_picture_is_drawn_in_steps_of_eight_pixels_within_the_limit() {
        assert_eq!(pixels(397.0, 1.0), 400);
        assert_eq!(pixels(400.0, 2.0), 800);
        assert_eq!(pixels(0.0, 1.0), 16);
        assert_eq!(pixels(f32::INFINITY, 2.0), render::MAX_SIDE);
        assert_eq!(pixels(1.0e9, 2.0), render::MAX_SIDE);
    }

    fn want() -> Want {
        Want { pdf: Arc::new(b"%PDF-".to_vec()), page: 0, width: 400 }
    }

    #[test]
    fn a_drawing_that_takes_too_long_is_given_up_and_its_late_answer_is_dropped() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut preview =
            Preview { pending: Some(Pending { serial: 7, want: want(), cancel: cancel.clone(), deadline: Deadline::start() }), ..Preview::default() };
        assert!(preview.give_up_if_late(Duration::from_secs(60)).is_some(), "not yet");
        assert!(preview.pending.is_some());
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(preview.give_up_if_late(Duration::from_millis(1)), None);
        assert!(preview.pending.is_none() && cancel.load(Ordering::Relaxed), "told to stop");
        assert!(preview.failed.as_ref().is_some_and(|(_, why)| why.contains("given up")));
        preview.drawn(7, Err("late".to_owned()));
        assert!(preview.failed.as_ref().is_some_and(|(_, why)| why.contains("given up")), "the late answer changes nothing");
    }

    #[test]
    fn another_file_starts_at_its_first_page_and_stops_the_old_drawing() {
        let cancel = Arc::new(AtomicBool::new(false));
        let first = Arc::new(vec![1]);
        let mut preview = Preview::default();
        preview.follow(&first);
        preview.page = 3;
        preview.follow(&first);
        assert_eq!(preview.page, 3, "the same file keeps its page");
        preview.pending = Some(Pending { serial: 1, want: want(), cancel: cancel.clone(), deadline: Deadline::start() });
        preview.follow(&Arc::new(vec![1]));
        assert_eq!((preview.page, preview.pending.is_none(), cancel.load(Ordering::Relaxed)), (0, true, true));
    }
}
