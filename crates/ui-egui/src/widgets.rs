//! Small custom widgets built on the design tokens (the same set PdfCraft uses, so the two apps feel alike). Dialog helpers
//! (`modal`, `begin_dialog`, pill buttons, `radio_value`) are brought over from PdfCraft with the first dialog.

use egui::{Align2, Color32, CornerRadius, Rect, Response, Sense, Stroke, vec2};

use crate::icons;
use crate::theme::{self, Tokens};

pub(crate) fn text_width(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size().x)
}

/// Icon + label, transparent until hovered.
pub fn ghost_button(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    ghost_button_sized(ui, icon, label, 30.0)
}

/// [`ghost_button`] at a given height (the macOS title bar is shorter than the tab strip elsewhere).
pub fn ghost_button_sized(ui: &mut egui::Ui, icon: &str, label: &str, height: f32) -> Response {
    let t = Tokens::get(ui.ctx());
    let font = theme::medium(13.0);
    let w = text_width(ui, label, &font);
    let (rect, resp) = ui.allocate_exact_size(vec2(w + 38.0, height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let press = theme::Press::track(ui, &resp);
    press.wash(ui, rect, 6, false);
    let body = rect.translate(press.offset());
    icons::paint(ui, Rect::from_min_size(body.min + vec2(6.0, (height - 18.0) / 2.0), vec2(18.0, 18.0)), icon, 17.0, t.icon);
    ui.painter().text(body.left_center() + vec2(30.0, 0.0), Align2::LEFT_CENTER, label, font, t.text);
    theme::focus_ring(ui, &resp, rect.shrink(1.0), 6);
    theme::hand(resp)
}

/// Give a widget the accessible name `name`. A text field shows a hint, which assistive technology reads as a placeholder, not as the
/// field's name; this is what a screen reader (and a test) finds the field by.
pub fn name_for_assistive_technology(ui: &egui::Ui, response: &Response, name: &str) {
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(name));
}

/// A search-field lookalike that opens the command palette. `shortcut` is shown at its right edge.
pub fn search_box(ui: &mut egui::Ui, placeholder: &str, shortcut: &str, width: f32) -> Response {
    let t = Tokens::get(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), placeholder));
    let press = theme::Press::track(ui, &resp);
    let fill = press.fill(t.field, t.hover, t.pressed);
    let edge = t.border.lerp_to_gamma(t.text_muted, press.hover * 0.35);
    ui.painter().rect(rect, CornerRadius::same(16), fill, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    icons::paint(ui, Rect::from_min_size(rect.min + vec2(10.0, 8.0), vec2(16.0, 16.0)), "search", 15.0, t.text_muted);
    let shortcut = ui.painter().layout_no_wrap(shortcut.to_owned(), theme::regular(11.5), t.text_faint);
    let shortcut_pos = rect.right_center() - vec2(12.0 + shortcut.size().x, shortcut.size().y * 0.5);
    // Reserve the measured shortcut width; a long placeholder is elided within the remaining space rather than painted
    // underneath the shortcut.
    let text_right = (shortcut_pos.x - 10.0).max(rect.left());
    let text_left = (rect.left() + 34.0).min(text_right);
    let text_rect = Rect::from_min_max(egui::pos2(text_left, rect.top()), egui::pos2(text_right, rect.bottom()));
    let mut job = egui::text::LayoutJob::simple_singleline(placeholder.to_owned(), theme::regular(13.0), t.text_faint);
    job.wrap = egui::text::TextWrapping { max_width: text_rect.width(), max_rows: 1, break_anywhere: true, ..Default::default() };
    let text = ui.fonts_mut(|f| f.layout_job(job));
    let elided = text.elided;
    ui.painter().with_clip_rect(text_rect).galley(egui::pos2(text_left, rect.center().y - text.size().y * 0.5), text, t.text_faint);
    ui.painter().with_clip_rect(rect).galley(shortcut_pos, shortcut, t.text_faint);
    theme::focus_ring(ui, &resp, rect, 16);
    let resp = resp.on_hover_cursor(egui::CursorIcon::Text);
    if elided { resp.on_hover_text(placeholder) } else { resp }
}

/// Corner radius of a checkbox's box. With the widgets' radius (`Tokens::radius`, 6) egui's 14 px box is a circle, the shape of a
/// radio button.
const CHECKBOX_RADIUS: u8 = 3;

/// A checkbox whose box is an outlined rounded square, never mistaken for a radio button. Every checkbox goes through here:
/// clippy.toml disallows `ui.checkbox` and `egui::Checkbox`.
pub fn checkbox<'a>(checked: &'a mut bool, atoms: impl egui::IntoAtoms<'a>) -> impl egui::Widget + 'a {
    #[expect(clippy::disallowed_methods, reason = "the one place that styles the box")]
    let widget = egui::Checkbox::new(checked, atoms);
    toggle(widget, Some(CHECKBOX_RADIUS))
}

/// A radio button with an outline and a fill, like [`checkbox`]. Every radio button goes through here or [`radio_value`]:
/// clippy.toml disallows `ui.radio`, `ui.radio_value` and `egui::RadioButton`.
pub fn radio<'a>(selected: bool, atoms: impl egui::IntoAtoms<'a>) -> impl egui::Widget + 'a {
    #[expect(clippy::disallowed_methods, reason = "the one place that styles the circle")]
    let widget = egui::RadioButton::new(selected, atoms);
    toggle(widget, None)
}

/// The box of a checkbox or the circle of a radio button. egui draws it with the widgets' visuals and has no style of its own for
/// it, so it is set in a scope around the widget, keeping what the caller set:
/// - an outline, darker on hover;
/// - on the light theme, the plain fill (`Tokens::hover`), as dialogs have: the field colour is the panels' white, so the box
///   would vanish;
/// - for a checkbox, a corner radius small enough to keep the box square.
fn toggle<'a>(widget: impl egui::Widget + 'a, radius: Option<u8>) -> impl egui::Widget + 'a {
    move |ui: &mut egui::Ui| {
        ui.scope(|ui| {
            let t = Tokens::get(ui.ctx());
            let w = &mut ui.visuals_mut().widgets;
            if let Some(radius) = radius {
                for v in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                    v.corner_radius = CornerRadius::same(radius);
                }
            }
            if !t.dark() && w.inactive.bg_fill == t.field {
                w.inactive.bg_fill = t.hover;
            }
            if w.inactive.bg_stroke.is_empty() {
                w.inactive.bg_stroke = Stroke::new(1.0, t.border);
            }
            if w.hovered.bg_stroke.is_empty() {
                w.hovered.bg_stroke = Stroke::new(1.0, t.text_muted);
            }
            ui.add(widget)
        })
        .inner
    }
}

/// A single-line field tall enough to read and to click, with room around its text.
pub fn line(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).margin(egui::Margin::symmetric(10, 6)).min_size(vec2(0.0, 30.0))
}

/// A small upper-case section heading inside a pane.
pub fn section_title(ui: &mut egui::Ui, text: &str) {
    section_title_naming(ui, text, "");
}

/// [`section_title`] for a heading that holds a name of the document (`name`, at its last place in `text`), which keeps its own
/// letters: XML names are case-sensitive.
pub fn section_title_naming(ui: &mut egui::Ui, text: &str, name: &str) {
    let t = Tokens::get(ui.ctx());
    ui.add_space(10.0);
    ui.label(egui::RichText::new(upper_but(text, name)).font(theme::semibold(10.5)).color(t.text_faint).extra_letter_spacing(0.6));
    ui.add_space(2.0);
}

/// `text` in capitals but for the last `keep` in it.
fn upper_but(text: &str, keep: &str) -> String {
    match text.rsplit_once(keep).filter(|_| !keep.is_empty()) {
        Some((before, after)) => format!("{}{keep}{}", before.to_uppercase(), after.to_uppercase()),
        None => text.to_uppercase(),
    }
}

/// Centred, muted text for an empty pane: a title and a hint below it, `top` points below the top edge.
pub fn empty_state(ui: &mut egui::Ui, top: f32, title: &str, hint: &str) {
    let t = Tokens::get(ui.ctx());
    ui.add_space(top);
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 0)).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(title).font(theme::medium(13.0)).color(t.text_muted));
            ui.add_space(2.0);
            ui.label(egui::RichText::new(hint).font(theme::regular(12.0)).color(t.text_faint));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heading_is_in_capitals_but_for_the_name_it_holds() {
        assert_eq!(upper_but("Elements in xs:complexType", "xs:complexType"), "ELEMENTS IN xs:complexType");
        assert_eq!(upper_but("Elements in in", "in"), "ELEMENTS IN in", "the name, which comes last");
        assert_eq!(upper_but("Entities", ""), "ENTITIES");
        assert_eq!(upper_but("Entities", "missing"), "ENTITIES");
    }
}
