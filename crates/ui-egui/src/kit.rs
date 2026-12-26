//! The design kit: the controls the shell and the dialogs are made of, on the design tokens. Pill buttons (the one that matters most in
//! a view is the primary one), status chips, a segmented control, the dialog frame with its form rows, and cards. A control here
//! always reads the tokens, eases its hover and press through [`theme::Press`] and says what it is to assistive technology.

use egui::{Align, Align2, Color32, CornerRadius, Layout, Rect, Response, Sense, Stroke, StrokeKind, vec2};

use crate::editor_view::SyntaxTokens;
use crate::i18n::tl;
use crate::icons;
use crate::theme::{self, Tokens};
use crate::widgets;

/// The height of a pill button and of a field in a dialog.
pub const PILL_HEIGHT: f32 = 30.0;
/// The one spacing scale: gaps between related controls, between groups, and between sections.
pub const GAP: f32 = 8.0;
pub const GAP_GROUP: f32 = 14.0;
pub const GAP_SECTION: f32 = 22.0;

// --- pill buttons --------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillKind {
    /// The action that matters: accent fill.
    Primary,
    /// Any other action: card fill and an outline.
    Secondary,
    /// Quiet: nothing until hovered.
    Ghost,
    /// Throws something away: outlined and lettered in the error colour.
    Danger,
}

/// A pill: an optional icon and a label. `kind` says how much it matters.
pub fn pill(ui: &mut egui::Ui, kind: PillKind, icon: Option<&str>, label: &str) -> Response {
    pill_sized(ui, kind, icon, label, PILL_HEIGHT)
}

pub fn pill_sized(ui: &mut egui::Ui, kind: PillKind, icon: Option<&str>, label: &str, height: f32) -> Response {
    let t = Tokens::get(ui.ctx());
    let font = theme::medium(12.5);
    let enabled = ui.is_enabled();
    let danger = SyntaxTokens::for_kind(t.kind).error;
    let text = match (kind, enabled) {
        (PillKind::Primary, true) => Color32::WHITE,
        (PillKind::Danger, true) => danger,
        (_, true) => t.text,
        (_, false) => t.text_faint,
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let width = galley.size().x + icon_w + 2.0 * 14.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let press = theme::Press::track(ui, &resp);
    let radius = CornerRadius::same((height / 2.0) as u8);
    match kind {
        PillKind::Primary => {
            let fill = if enabled {
                press.fill(t.accent, t.accent_text, t.accent.lerp_to_gamma(Color32::BLACK, 0.22))
            } else {
                t.accent.gamma_multiply(0.4)
            };
            ui.painter().rect_filled(rect, radius, fill);
        }
        PillKind::Secondary => {
            let fill = press.fill(t.card, t.hover, t.pressed);
            let edge = t.border.lerp_to_gamma(t.text_muted, press.hover * 0.35);
            ui.painter().rect(rect, radius, fill, Stroke::new(1.0, edge), StrokeKind::Inside);
        }
        PillKind::Ghost => press.wash(ui, rect, radius, false),
        PillKind::Danger => {
            let fill = press.fill(t.card, danger.gamma_multiply(0.10), danger.gamma_multiply(0.18));
            ui.painter().rect(rect, radius, fill, Stroke::new(1.0, danger.gamma_multiply(0.55)), StrokeKind::Inside);
        }
    }
    let body = rect.translate(press.offset());
    let mut x = body.left() + 14.0;
    if let Some(icon) = icon {
        let tint = if kind == PillKind::Primary { Color32::WHITE } else { t.icon };
        icons::paint(
            ui,
            Rect::from_min_size(egui::pos2(x - 1.0, body.center().y - 8.0), vec2(16.0, 16.0)),
            icon,
            15.0,
            if enabled { tint } else { t.text_faint },
        );
        x += icon_w;
    }
    ui.painter().galley(egui::pos2(x, body.center().y - galley.size().y / 2.0), galley, text);
    theme::focus_ring(ui, &resp, rect, radius);
    theme::hand(resp)
}

/// A pill with a second, narrow part for the choices that go with it (Generate ▾). Returns the main part's and the arrow's responses.
pub fn split_pill(ui: &mut egui::Ui, icon: Option<&str>, label: &str, more: &str) -> (Response, Response) {
    let t = Tokens::get(ui.ctx());
    let height = PILL_HEIGHT;
    let font = theme::medium(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, t.text);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let main_w = galley.size().x + icon_w + 2.0 * 14.0 - 2.0;
    let arrow_w = 28.0;
    let (rect, _) = ui.allocate_exact_size(vec2(main_w + arrow_w, height), Sense::hover());
    let main_rect = Rect::from_min_size(rect.min, vec2(main_w, height));
    let arrow_rect = Rect::from_min_size(rect.min + vec2(main_w, 0.0), vec2(arrow_w, height));
    let main = ui.interact(main_rect, ui.next_auto_id().with("split-main"), Sense::click());
    let arrow = ui.interact(arrow_rect, ui.next_auto_id().with("split-more"), Sense::click());
    main.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, more));
    let (pm, pa) = (theme::Press::track(ui, &main), theme::Press::track(ui, &arrow));
    let radius = (height / 2.0) as u8;
    let left = CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 };
    let right = CornerRadius { nw: 0, sw: 0, ne: radius, se: radius };
    ui.painter().rect_filled(main_rect, left, pm.fill(t.card, t.hover, t.pressed));
    ui.painter().rect_filled(arrow_rect, right, pa.fill(t.card, t.hover, t.pressed));
    ui.painter().rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.0, t.border), StrokeKind::Inside);
    ui.painter().vline(arrow_rect.left(), rect.y_range().shrink(7.0), Stroke::new(1.0, t.border));
    let mut x = main_rect.left() + 14.0;
    if let Some(icon) = icon {
        icons::paint(ui, Rect::from_min_size(egui::pos2(x - 1.0, main_rect.center().y - 8.0), vec2(16.0, 16.0)), icon, 15.0, t.icon);
        x += icon_w;
    }
    ui.painter().galley(egui::pos2(x, main_rect.center().y - galley.size().y / 2.0), galley, t.text);
    icons::paint(ui, Rect::from_center_size(arrow_rect.center(), vec2(14.0, 14.0)), "chevron-down", 13.0, t.icon);
    theme::focus_ring(ui, &main, main_rect, left);
    theme::focus_ring(ui, &arrow, arrow_rect, right);
    (theme::hand(main), theme::hand(arrow))
}

// --- chips ---------------------------------------------------------------------------------------------------------------------

/// What a chip says about its subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Good,
    Warn,
    Bad,
}

/// The text colour and the fill of a tone.
pub fn tone_colors(t: &Tokens, tone: Tone) -> (Color32, Color32) {
    let syntax = SyntaxTokens::for_kind(t.kind);
    let good = if t.dark() { Color32::from_rgb(0x6C, 0xD0, 0x8A) } else { Color32::from_rgb(0x1C, 0x7C, 0x3A) };
    let tint = |c: Color32| c.gamma_multiply(if t.dark() { 0.22 } else { 0.12 });
    match tone {
        Tone::Neutral => (t.text_muted, t.hover),
        Tone::Accent => (t.accent_text, t.accent_soft),
        Tone::Good => (good, tint(good)),
        Tone::Warn => (syntax.warning, tint(syntax.warning)),
        Tone::Bad => (syntax.error, tint(syntax.error)),
    }
}

/// The room a chip takes besides its text: the padding at both ends, and the icon's place.
const CHIP_PADDING: f32 = 20.0;
const CHIP_ICON: f32 = 18.0;
/// The least room for the text of a chip that has an icon; with less, the icon stands alone.
const CHIP_MIN_TEXT: f32 = 20.0;
/// The width of a chip that is its icon alone.
pub const CHIP_ICON_ONLY: f32 = 34.0;

/// The width [`chip`] gives `label` when nothing limits it.
pub fn chip_width(ui: &egui::Ui, has_icon: bool, label: &str) -> f32 {
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::medium(11.5), Color32::WHITE).size().x;
    text + if has_icon { CHIP_ICON } else { 0.0 } + CHIP_PADDING
}

/// A small status capsule with an optional icon: what a document is (valid, three problems, a DTD), at a glance. Clickable when it
/// has something to open.
pub fn chip(ui: &mut egui::Ui, tone: Tone, icon: Option<&str>, label: &str, clickable: bool) -> Response {
    chip_within(ui, tone, icon, label, clickable, f32::INFINITY).0
}

/// [`chip`] in at most `max_width` points: a label that does not fit ends in "…", and with no room for any of it a chip with an icon is
/// the icon alone. The accessible name is always the whole label. Returns also whether text was cut, so that the caller can show all of
/// it on hover.
pub fn chip_within(ui: &mut egui::Ui, tone: Tone, icon: Option<&str>, label: &str, clickable: bool, max_width: f32) -> (Response, bool) {
    let t = Tokens::get(ui.ctx());
    let (fg, bg) = tone_colors(&t, tone);
    let icon_w = if icon.is_some() { CHIP_ICON } else { 0.0 };
    let room = max_width - icon_w - CHIP_PADDING;
    let icon_only = icon.is_some() && room < CHIP_MIN_TEXT;
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), theme::medium(11.5), fg);
    // (Half a point over, so that a label given its own width is not cut by the rounding of the sum.)
    job.wrap = egui::text::TextWrapping { max_width: room.max(0.0) + 0.5, max_rows: 1, break_anywhere: true, ..Default::default() };
    let galley = ui.painter().layout_job(job);
    let cut = icon_only || galley.elided;
    let width = if icon_only { CHIP_ICON_ONLY } else { galley.size().x + icon_w + CHIP_PADDING };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), if clickable { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(if clickable { egui::Role::Button } else { egui::Role::Label }, true, label));
    let press = theme::Press::track(ui, &resp);
    let fill = if clickable { bg.lerp_to_gamma(fg.gamma_multiply(0.35), press.hover * 0.5 + press.down * 0.3) } else { bg };
    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    let mut x = rect.left() + 10.0;
    if let Some(icon) = icon {
        let at = if icon_only { rect.center().x - 7.0 } else { x - 1.0 };
        icons::paint(ui, Rect::from_min_size(egui::pos2(at, rect.center().y - 7.0), vec2(14.0, 14.0)), icon, 13.0, fg);
        x += icon_w;
    }
    if !icon_only {
        ui.painter().galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    theme::focus_ring(ui, &resp, rect, CornerRadius::same(12));
    (if clickable { theme::hand(resp) } else { resp }, cut)
}

/// A chip that is a switch: filled with the accent when `selected`, outlined otherwise. For filters.
pub fn toggle_chip(ui: &mut egui::Ui, selected: bool, label: &str) -> Response {
    let t = Tokens::get(ui.ctx());
    let font = theme::medium(11.5);
    let color = if selected { Color32::WHITE } else { t.text_muted };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 22.0, 24.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let press = theme::Press::track(ui, &resp);
    if selected {
        ui.painter().rect_filled(rect, CornerRadius::same(12), t.accent.lerp_to_gamma(t.accent_text, press.hover * 0.5));
    } else {
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            press.fill(Color32::TRANSPARENT, t.hover, t.pressed),
            Stroke::new(1.0, t.border),
            StrokeKind::Inside,
        );
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0 + press.offset(), galley, color);
    theme::focus_ring(ui, &resp, rect, CornerRadius::same(12));
    theme::hand(resp)
}

// --- a segmented control -------------------------------------------------------------------------------------------------------

/// Exclusive choices side by side: the chosen one is filled. Each segment is a labelled button. True when the choice changed.
pub fn segmented<T: Copy + PartialEq>(ui: &mut egui::Ui, current: &mut T, options: &[(T, &str)]) -> bool {
    segments(ui, current, options, SEGMENT_PADDING)
}

/// [`segmented`] that draws its segments closer together when the width left is too small for them.
pub fn segmented_fit<T: Copy + PartialEq>(ui: &mut egui::Ui, current: &mut T, options: &[(T, &str)]) -> bool {
    let font = theme::medium(12.5);
    let text: f32 = options.iter().map(|(_, label)| widgets::text_width(ui, label, &font)).sum();
    let padding = ((ui.available_width() - 6.0 - text) / options.len().max(1) as f32).floor().clamp(8.0, SEGMENT_PADDING);
    segments(ui, current, options, padding)
}

/// The room beside the label of a segment.
const SEGMENT_PADDING: f32 = 28.0;

fn segments<T: Copy + PartialEq>(ui: &mut egui::Ui, current: &mut T, options: &[(T, &str)], padding: f32) -> bool {
    let t = Tokens::get(ui.ctx());
    let font = theme::medium(12.5);
    let widths: Vec<f32> = options.iter().map(|(_, label)| widgets::text_width(ui, label, &font) + padding).collect();
    let total: f32 = widths.iter().sum::<f32>() + 6.0;
    let (track, _) = ui.allocate_exact_size(vec2(total, PILL_HEIGHT + 2.0), Sense::hover());
    ui.painter().rect(track, CornerRadius::same(((PILL_HEIGHT + 2.0) / 2.0) as u8), t.field, Stroke::new(1.0, t.border), StrokeKind::Inside);
    let mut changed = false;
    let mut x = track.left() + 3.0;
    for ((value, label), width) in options.iter().zip(widths) {
        let rect = Rect::from_min_size(egui::pos2(x, track.top() + 3.0), vec2(width, PILL_HEIGHT - 4.0));
        x += width;
        let resp = ui.interact(rect, ui.next_auto_id().with(("segment", *label)), Sense::click());
        let selected = *current == *value;
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, *label));
        let press = theme::Press::track(ui, &resp);
        let radius = CornerRadius::same(((PILL_HEIGHT - 4.0) / 2.0) as u8);
        if selected {
            ui.painter().rect_filled(rect, radius, t.accent);
        } else {
            press.wash(ui, rect, radius, false);
        }
        let color = if selected { Color32::WHITE } else { t.text };
        ui.painter().text(rect.translate(press.offset()).center(), Align2::CENTER_CENTER, label, font.clone(), color);
        theme::focus_ring(ui, &resp, rect, radius);
        if theme::hand(resp).clicked() && !selected {
            *current = *value;
            changed = true;
        }
    }
    changed
}

// --- cards ---------------------------------------------------------------------------------------------------------------------

/// A surface that groups related controls: the card fill, an outline, 10-point corners. `selected` draws the accent outline.
pub fn card<R>(ui: &mut egui::Ui, selected: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let t = Tokens::get(ui.ctx());
    let stroke = if selected { Stroke::new(1.5, t.accent) } else { Stroke::new(1.0, t.border) };
    egui::Frame::NONE
        .fill(t.card)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

// --- dialogs -------------------------------------------------------------------------------------------------------------------

/// What a dialog's footer was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Footer {
    Nothing,
    Cancel,
    Primary,
}

/// What a dialog needs of the window's height besides its header and body: its own margins and outline, and a strip of the window
/// around it.
const DIALOG_CHROME: f32 = 64.0;
/// The body of a dialog is never made lower than this, however low the window.
const DIALOG_MIN_BODY: f32 = 120.0;
/// The height [`footer`] and [`close_footer`] take, for a body that keeps them in sight under a part that scrolls.
pub const FOOTER_HEIGHT: f32 = GAP_SECTION + GAP_GROUP + PILL_HEIGHT + 3.0 * GAP;

fn dialog_room_id() -> egui::Id {
    egui::Id::unique("xmlcraft-dialog-room")
}

/// Keep a thin handle on the scroll areas drawn after this while they have more than they show: a floating bar is otherwise seen only
/// under the pointer, and what is cut off at a window's edge would look like the end.
pub fn show_overflow(ui: &mut egui::Ui) {
    ui.spacing_mut().scroll.dormant_handle_opacity = 0.6;
}

/// Where the body of the dialog being drawn ended when it was at its tallest, and the space its footer added to stay there.
fn dialog_bottom_id() -> egui::Id {
    egui::Id::unique("xmlcraft-dialog-bottom")
}

fn dialog_pushed_id() -> egui::Id {
    egui::Id::unique("xmlcraft-dialog-pushed")
}

/// A dialog keeps the height it has had while it is open, so that it does not move under the pointer when what is in it gets shorter
/// (a list filtered, an option that hides others): its footer stays at the bottom. Call before drawing the footer.
fn keep_footer_down(ui: &mut egui::Ui) {
    let Some(bottom) = ui.data(|d| d.get_temp::<f32>(dialog_bottom_id())) else { return };
    let push = (bottom - ui.cursor().top() - (GAP_SECTION + GAP_GROUP + PILL_HEIGHT)).max(0.0);
    ui.add_space(push);
    ui.data_mut(|d| d.insert_temp(dialog_pushed_id(), push));
}

/// The height the body of the dialog being drawn has before it scrolls.
pub fn dialog_room(ui: &egui::Ui) -> f32 {
    ui.data(|d| d.get_temp(dialog_room_id())).unwrap_or(f32::INFINITY)
}

/// The frame every dialog shares: a header (a tinted icon, the title, a line saying what the dialog does, and a close button), a body
/// the caller fills, and the footer the caller asks for with [`footer`]. A body higher than the window leaves room for scrolls, so that
/// nothing of a dialog is ever out of reach. Returns what `body` returned and whether the dialog asked to close (Escape, a click
/// outside, the close button).
pub fn dialog<R>(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    icon: &str,
    title: &str,
    subtitle: &str,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let t = Tokens::get(ctx);
    let frame = egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin { left: 24, right: 24, top: 20, bottom: 18 })
        .shadow(ctx.global_style().visuals.window_shadow);
    let response = egui::Modal::new(egui::Id::unique(id)).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        begin_dialog(ui);
        let mut close = false;
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            ui.painter().rect_filled(badge, CornerRadius::same(10), t.accent_soft);
            icons::paint(ui, Rect::from_center_size(badge.center(), vec2(20.0, 20.0)), icon, 18.0, t.accent_text);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new(title).font(theme::semibold(17.0)).color(t.text));
                if !subtitle.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(subtitle).font(theme::regular(12.5)).color(t.text_muted)).wrap());
                }
            });
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                if icons::button(ui, "x", 26.0, false, tl!("Close")).clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(GAP_GROUP);
        ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, t.divider));
        ui.add_space(GAP_GROUP);
        let used = ui.cursor().top() - ui.min_rect().top();
        let room = (ctx.content_rect().height() - used - DIALOG_CHROME).max(DIALOG_MIN_BODY);
        ui.data_mut(|d| d.insert_temp(dialog_room_id(), room));
        // The tallest the body has been since the dialog opened (a frame without it forgets that).
        let memory = egui::Id::unique(id).with("height");
        let frame_number = ui.ctx().cumulative_frame_nr();
        let (tallest, seen) = ui.data(|d| d.get_temp::<(f32, u64)>(memory)).unwrap_or_default();
        let tallest = if frame_number > seen.saturating_add(1) { 0.0 } else { tallest };
        show_overflow(ui);
        let scroll = egui::ScrollArea::vertical().id_salt("dialog-body").max_height(room).min_scrolled_height(room).auto_shrink([false, true]);
        let shown = scroll.show(ui, |ui| {
            let top = ui.cursor().top();
            ui.data_mut(|d| {
                d.insert_temp(dialog_bottom_id(), top + tallest.min(room));
                d.insert_temp(dialog_pushed_id(), 0.0_f32);
            });
            let result = body(ui);
            let pushed = ui.data(|d| d.get_temp::<f32>(dialog_pushed_id())).unwrap_or_default();
            let height = ui.min_rect().bottom() - top - pushed;
            ui.data_mut(|d| {
                d.insert_temp(memory, (tallest.max(height), frame_number));
                d.remove::<f32>(dialog_bottom_id());
            });
            result
        });
        (shown.inner, close)
    });
    let escaped = response.should_close();
    let (inner, close) = response.inner;
    (inner, close || escaped)
}

/// Outlined controls at a shared height, with a focus stroke and 4-point corners. Dialog fills match the theme's field colour, so radio
/// buttons, check boxes, combo boxes and number fields need the outline or they vanish into the card.
fn begin_dialog(ui: &mut egui::Ui) {
    outlined_controls(ui, PILL_HEIGHT, vec2(GAP, GAP - 2.0));
}

/// The outlined controls of [`begin_dialog`] at `height`, with `spacing` between items.
fn outlined_controls(ui: &mut egui::Ui, height: f32, spacing: egui::Vec2) {
    let t = Tokens::get(ui.ctx());
    let w = &mut ui.visuals_mut().widgets;
    w.inactive.bg_stroke = Stroke::new(1.0, t.border);
    w.inactive.weak_bg_fill = t.field;
    // Slider rails and check-box interiors use the plain fill.
    w.inactive.bg_fill = t.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.text_muted);
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        state.corner_radius = CornerRadius::same(6);
    }
    ui.visuals_mut().selection.stroke = Stroke::new(1.5, t.accent);
    ui.spacing_mut().interact_size.y = height;
    ui.spacing_mut().item_spacing = spacing;
}

// --- tool windows ----------------------------------------------------------------------------------------------------------------

/// The padding inside a tool window.
pub const TOOL_PADDING: f32 = 10.0;
/// The height of a tool window's fields and of the pill of its footer.
pub const TOOL_CONTROL: f32 = 28.0;
/// Narrower than this, a tool window's form puts its labels above the fields.
pub const NARROW: f32 = 420.0;

/// Whether a tool window is narrow (a side column): its form stacks, labels above the fields.
pub fn narrow(ui: &egui::Ui) -> bool {
    ui.available_width() < NARROW
}

/// The frame of a tool window (a dock panel that is not the editor), the non-modal sibling of [`dialog`]: the rest of the panel with
/// [`TOOL_PADDING`] around it, compact outlined controls, and, when `scroll` is on, a vertical scroll area of its own. A footer
/// ([`tool_footer`]) is drawn before it, on the panel's own `ui`.
pub fn tool_body<R>(ui: &mut egui::Ui, scroll: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let rect = ui.available_rect_before_wrap();
    let inner = rect.shrink(TOOL_PADDING);
    let out = ui
        .scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), |ui| {
            outlined_controls(ui, TOOL_CONTROL, vec2(6.0, 6.0));
            if scroll { egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, add).inner } else { add(ui) }
        })
        .inner;
    // The whole panel is the tool's, whatever it drew.
    ui.allocate_rect(rect, Sense::hover());
    out
}

/// The footer of a tool window: a row across the bottom of the panel with a hairline above and the primary action at the right, a
/// [`TOOL_CONTROL`]-high pill. `enabled` false greys it, and `why_not` (when not empty) says why on hover. Draw it first, on the
/// panel's `ui`: it takes its row from the bottom, and [`tool_body`] fills what is left. True when the action was clicked.
pub fn tool_footer(ui: &mut egui::Ui, primary: &str, primary_icon: Option<&str>, enabled: bool, why_not: &str) -> bool {
    let action = FooterAction { label: primary, icon: primary_icon, kind: PillKind::Primary, enabled, why_not };
    tool_footer_actions(ui, &[action]) == Some(0)
}

/// One action of [`tool_footer_actions`].
#[derive(Clone, Copy, Debug)]
pub struct FooterAction<'a> {
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub kind: PillKind,
    pub enabled: bool,
    /// Why it is greyed (shown on hover; nothing when empty).
    pub why_not: &'a str,
}

/// [`tool_footer`] with several actions, the first at the far right and the others to its left. Returns the one clicked.
pub fn tool_footer_actions(ui: &mut egui::Ui, actions: &[FooterAction<'_>]) -> Option<usize> {
    let t = Tokens::get(ui.ctx());
    let margin = TOOL_PADDING as i8;
    let frame = egui::Frame::NONE.inner_margin(egui::Margin { left: margin, right: margin, top: 0, bottom: 0 });
    let clicked = egui::Panel::bottom(ui.scope_id().with("tool-footer"))
        .exact_size(TOOL_CONTROL + 2.0 * GAP)
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            let full = ui.max_rect().expand2(vec2(TOOL_PADDING, 0.0));
            ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, t.divider));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut clicked = None;
                for (index, action) in actions.iter().enumerate() {
                    let pill = ui.add_enabled_ui(action.enabled, |ui| pill_sized(ui, action.kind, action.icon, action.label, TOOL_CONTROL)).inner;
                    let pill = if !action.enabled && !action.why_not.is_empty() { pill.on_disabled_hover_text(action.why_not) } else { pill };
                    if pill.clicked() && action.enabled {
                        clicked = Some(index);
                    }
                }
                clicked
            })
            .inner
        })
        .inner;
    crate::tools::past_footer(ui);
    clicked
}

/// A form section: a small caps title and the rows under it, with the space above that separates sections.
pub fn section<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let t = Tokens::get(ui.ctx());
    ui.add_space(GAP_GROUP);
    ui.label(egui::RichText::new(title.to_uppercase()).font(theme::semibold(10.5)).color(t.text_faint).extra_letter_spacing(0.6));
    ui.add_space(6.0);
    add(ui)
}

/// The width of the label column of a form.
pub const LABEL_WIDTH: f32 = 148.0;

/// One form row: the label at the left in a column of its own, the control after it, and a help line under the control. Everything
/// aligns on the label column, whatever the control is.
pub fn row<R>(ui: &mut egui::Ui, label: &str, help: &str, control: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let t = Tokens::get(ui.ctx());
    let out = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP_GROUP;
            let (cell, _) = ui.allocate_exact_size(vec2(LABEL_WIDTH, PILL_HEIGHT), Sense::hover());
            ui.painter().text(cell.left_center(), Align2::LEFT_CENTER, label, theme::medium(12.5), t.text);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                let out = control(ui);
                if !help.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(help).font(theme::regular(11.5)).color(t.text_faint)).wrap());
                }
                out
            })
            .inner
        })
        .inner;
    ui.add_space(6.0);
    out
}

/// A line of help under a control, or an explanation under a section title.
pub fn help(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get(ui.ctx());
    let text = platform_keys(text, crate::commands::mac_shortcuts(ui.ctx()));
    ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(11.5)).color(t.text_faint)).wrap());
}

/// `text` with each key written for both platforms (`Ctrl/⌘+Enter`) written for this one, as the shortcuts are elsewhere: `⌘Enter`
/// on macOS, `Ctrl+Enter` on the others.
pub(crate) fn platform_keys(text: &str, mac: bool) -> String {
    text.replace("Ctrl/⌘+", if mac { "⌘" } else { "Ctrl+" })
}

/// A problem found in the dialog's input: an outlined strip with an icon, under the form, above the footer.
pub fn banner(ui: &mut egui::Ui, tone: Tone, text: &str) {
    let t = Tokens::get(ui.ctx());
    let (fg, bg) = tone_colors(&t, tone);
    egui::Frame::NONE.fill(bg).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let icon = match tone {
                Tone::Bad => "circle-x",
                Tone::Warn => "triangle-alert",
                Tone::Good => "circle-check",
                _ => "info",
            };
            icons::paint(ui, Rect::from_min_size(ui.cursor().min + vec2(0.0, 1.0), vec2(16.0, 16.0)), icon, 15.0, fg);
            ui.add_space(22.0);
            ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(12.5)).color(t.text)).wrap());
        });
    });
}

/// A row of a dialog's buttons, from the right edge. It takes the height of a button and no more: a layout that centres in all the height
/// that is left would push the buttons down and stretch the dialog.
fn button_row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), PILL_HEIGHT), Layout::right_to_left(Align::Center), add).inner
}

/// The footer of a dialog: the secondary action, then the primary at the far right, Cancel to its left. `primary_enabled` false greys the
/// primary and `why_not` (when not empty) says why on hover. Escape takes Cancel (the dialog frame does); a dialog with a field answers Enter itself.
pub fn footer(ui: &mut egui::Ui, cancel: &str, primary: &str, primary_icon: Option<&str>, primary_enabled: bool, why_not: &str) -> Footer {
    let t = Tokens::get(ui.ctx());
    keep_footer_down(ui);
    ui.add_space(GAP_SECTION);
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, t.divider));
    ui.add_space(GAP_GROUP);
    let mut action = Footer::Nothing;
    button_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        let ok = ui.add_enabled_ui(primary_enabled, |ui| pill(ui, PillKind::Primary, primary_icon, primary)).inner;
        let ok = if !primary_enabled && !why_not.is_empty() { ok.on_disabled_hover_text(why_not) } else { ok };
        if ok.clicked() {
            action = Footer::Primary;
        }
        if pill(ui, PillKind::Secondary, None, cancel).clicked() {
            action = Footer::Cancel;
        }
    });
    action
}

/// A footer with one action, at the far right: for a dialog that only shows something. True when it was clicked.
pub fn close_footer(ui: &mut egui::Ui, label: &str) -> bool {
    let t = Tokens::get(ui.ctx());
    keep_footer_down(ui);
    ui.add_space(GAP_SECTION);
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, t.divider));
    ui.add_space(GAP_GROUP);
    button_row(ui, |ui| pill(ui, PillKind::Primary, None, label).clicked())
}

/// A small dialog that asks something: a tinted icon, the question, a line under it, what the caller puts in `body` (a field, say), and the
/// answers, which the caller draws with [`actions`]. Returns what `body` returned and whether Escape or a click outside asked to close.
#[allow(clippy::too_many_arguments)]
pub fn question<R>(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    icon: &str,
    tone: Tone,
    title: &str,
    text: &str,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let t = Tokens::get(ctx);
    let (fg, bg) = tone_colors(&t, tone);
    let frame = egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin { left: 22, right: 22, top: 20, bottom: 18 })
        .shadow(ctx.global_style().visuals.window_shadow);
    let response = egui::Modal::new(egui::Id::unique(id)).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        begin_dialog(ui);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (badge, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            ui.painter().rect_filled(badge, CornerRadius::same(18), bg);
            icons::paint(ui, Rect::from_center_size(badge.center(), vec2(20.0, 20.0)), icon, 18.0, fg);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(egui::Label::new(egui::RichText::new(title).font(theme::semibold(15.0)).color(t.text)).wrap());
                if !text.is_empty() {
                    // A long text (the lookups of a modular DTD) scrolls, so that the answers stay on the screen.
                    let height = (ui.ctx().content_rect().height() - 220.0).max(120.0);
                    egui::ScrollArea::vertical().id_salt("question-text").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(12.5)).color(t.text_muted)).wrap());
                    });
                }
            });
        });
        body(ui)
    });
    let escaped = response.should_close();
    (response.inner, escaped)
}

/// The answers to a question, the first being the default: drawn from the right edge, so the default is at the far right with the others
/// to its left. Returns the one clicked.
pub fn actions(ui: &mut egui::Ui, answers: &[(&str, PillKind)]) -> Option<usize> {
    ui.add_space(GAP_SECTION);
    let mut clicked = None;
    button_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (index, (label, kind)) in answers.iter().enumerate() {
            if pill(ui, *kind, None, label).clicked() {
                clicked = Some(index);
            }
        }
    });
    clicked
}

/// A small square toggle with a short mark ("Aa", "W", ".*"): the search options. Filled with the accent tint while on.
pub fn mark_toggle(ui: &mut egui::Ui, on: &mut bool, mark: &str, name: &str) -> Response {
    let t = Tokens::get(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, name));
    let press = theme::Press::track(ui, &resp);
    press.wash(ui, rect, 6, *on);
    if *on {
        ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, t.accent.gamma_multiply(0.6)), StrokeKind::Inside);
    }
    ui.painter().text(
        rect.translate(press.offset()).center(),
        Align2::CENTER_CENTER,
        mark,
        theme::mono(12.0),
        if *on { t.accent_text } else { t.text_muted },
    );
    let resp = theme::hand(resp).on_hover_text(name);
    if resp.clicked() {
        *on = !*on;
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_for_both_platforms_is_written_for_the_one_it_is_shown_on() {
        let hint = "Ctrl/⌘+B (or F9) sets a breakpoint. Ctrl/⌘+Enter starts debugging.";
        assert_eq!(platform_keys(hint, true), "⌘B (or F9) sets a breakpoint. ⌘Enter starts debugging.");
        assert_eq!(platform_keys(hint, false), "Ctrl+B (or F9) sets a breakpoint. Ctrl+Enter starts debugging.");
        assert_eq!(platform_keys("No keys here.", true), "No keys here.");
    }
}
