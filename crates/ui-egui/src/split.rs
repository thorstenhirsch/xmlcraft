//! View ▸ Split Editor: the editor area in two panes, side by side or stacked, each showing an open document (the same one or two).
//!
//! The panes share the documents, so an edit shows in both; each keeps its own carets, selections, folds, scroll and grid view (the
//! editor's views and the [`crate::documents::DocView`]'s pane states). The document the tabs show is the one of the pane with the
//! keyboard: the Outline, the Problems, the status bar and the commands are about it. Closing the split keeps what the focused pane
//! had and loses nothing.

use egui::{CursorIcon, Rect, Sense, Stroke, UiBuilder, pos2, vec2};
use serde_json::{Value, json};
use xmlcraft_engine::Document;

use crate::i18n::{fmt, tl};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, icons};

/// The strip between the panes that is dragged to size them, in points.
const DIVIDER: f32 = 7.0;
/// Panes narrower than this are stacked instead of standing side by side.
const MIN_SIDE: f32 = 260.0;
/// The height of the line over a pane that says what it shows.
const HEADER: f32 = 30.0;
/// The part of the area the first pane can have.
const RATIOS: (f32, f32) = (0.15, 0.85);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Orientation {
    SideBySide,
    Stacked,
}

impl Orientation {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SideBySide => "side_by_side",
            Self::Stacked => "stacked",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Split {
    pub(crate) orientation: Orientation,
    ratio: f32,
    /// The document each pane shows.
    pub(crate) docs: [u64; 2],
    /// Which pane has the keyboard (0 or 1).
    pub(crate) focused: usize,
    /// Whether the panes were drawn one above the other in the last frame (a narrow window stacks a side by side split).
    pub(crate) stacked: bool,
}

/// What a pane's header asks for.
enum PaneAct {
    Focus,
    Close,
    Show(u64),
}

impl XmlCraftApp {
    /// Split the editor area as `orientation` says; asked again for the split that is there, close it.
    pub(crate) fn split_editor(&mut self, orientation: Orientation) {
        if let Some(split) = self.split.as_mut() {
            if split.orientation == orientation {
                self.close_split();
            } else {
                split.orientation = orientation;
                self.status = split_status(orientation);
            }
            return;
        }
        let Some(id) = self.session.active_document().map(Document::id) else { return };
        // The new pane starts where the first one is.
        let top = self.views.get(&id).and_then(|v| v.view.top_line());
        self.split = Some(Split { orientation, ratio: 0.5, docs: [id, id], focused: 1, stacked: orientation == Orientation::Stacked });
        self.sync_split();
        if let (Some(view), Some(top)) = (self.views.get_mut(&id), top) {
            view.view.scroll_to_line(top);
        }
        self.focus_editor = true;
        self.completion = None;
        self.status = split_status(orientation);
    }

    /// Back to one editor, with what the focused pane had. `false` when there was no split.
    pub(crate) fn close_split(&mut self) -> bool {
        let Some(split) = self.split.take() else { return false };
        for index in 0..self.session.documents().len() {
            let Some(doc) = self.session.document_mut(index) else { continue };
            let id = doc.id();
            doc.editor_mut().keep_only_view(pane_view(split.focused));
            if let Some(view) = self.views.get_mut(&id) {
                view.keep_pane(split.focused);
            }
        }
        self.focus_editor = true;
        self.completion = None;
        self.status = tl!("Closed the split").to_owned();
        true
    }

    /// Give the keyboard to pane `pane` (0 is the left or top one). `false` without a split.
    pub(crate) fn focus_pane(&mut self, pane: usize) -> bool {
        if !self.move_to_pane(pane) {
            return false;
        }
        self.focus_editor = true;
        true
    }

    /// Make `pane` the focused one, without saying anything about egui's focus (a click has it already).
    pub(crate) fn move_to_pane(&mut self, pane: usize) -> bool {
        let Some(split) = self.split.as_ref() else { return false };
        let Some(&id) = split.docs.get(pane) else { return false };
        if split.focused != pane {
            // Typing in one view never joins the undo step of typing in the other.
            if let Some(doc) = self.session.active_document_mut() {
                doc.editor_mut().break_undo_group();
            }
            self.completion = None;
        }
        if let Some(split) = self.split.as_mut() {
            split.focused = pane;
        }
        self.session.set_active(self.session.position_of(id));
        if let Some(doc) = self.session.active_document_mut() {
            doc.editor_mut().break_undo_group();
        }
        self.sync_split();
        true
    }

    /// The next open document in the tab order (in the focused pane, when split).
    pub(crate) fn show_next_document(&mut self) -> bool {
        let count = self.session.documents().len();
        let Some(active) = self.session.active() else { return false };
        if count < 2 {
            return false;
        }
        self.session.set_active(Some(active.saturating_add(1) % count));
        self.sync_split();
        self.focus_editor = true;
        true
    }

    /// Keep the split in step with the tabs: the focused pane shows the document the tabs show, a pane whose document was closed shows
    /// that one too, and the editor of the document being shown is in the view of the focused pane.
    pub(crate) fn sync_split(&mut self) {
        if self.split.is_none() {
            return;
        }
        if self.session.documents().is_empty() {
            self.split = None;
            return;
        }
        let Some(active) = self.session.active_document().map(Document::id) else { return };
        let open: Vec<u64> = self.session.documents().iter().map(Document::id).collect();
        let Some(split) = self.split.as_mut() else { return };
        for id in &mut split.docs {
            if !open.contains(id) {
                *id = active;
            }
        }
        let pane = split.focused.min(1);
        split.focused = pane;
        if let Some(shown) = split.docs.get_mut(pane) {
            *shown = active;
        }
        self.show_in_pane(active, pane);
    }

    /// Make the editor and the view of document `id` those of pane `pane`.
    pub(crate) fn show_in_pane(&mut self, id: u64, pane: usize) {
        let Some(index) = self.session.position_of(id) else { return };
        if let Some(doc) = self.session.document_mut(index) {
            // (There are never more views than panes, so this does not fail.)
            doc.editor_mut().switch_view(pane_view(pane));
        }
        let kind = self.applied.unwrap_or(crate::theme::ThemeKind::Light);
        self.views.entry(id).or_insert_with(|| crate::documents::DocView::new(kind)).show_pane(pane);
    }

    /// The split as the control channel says it; null without one.
    pub(crate) fn split_state(&self) -> Value {
        let Some(split) = &self.split else { return Value::Null };
        let panes: Vec<Value> = split
            .docs
            .iter()
            .enumerate()
            .map(|(pane, &id)| {
                let doc = self.session.documents().iter().find(|d| d.id() == id);
                let caret = doc.and_then(|d| {
                    let head = d.editor().view_selections(pane_view(pane))?.pop()?.head;
                    let at = d.editor().buffer().position(head);
                    Some(json!({ "line": at.line + 1, "column": at.col + 1 }))
                });
                let top = self.views.get(&id).and_then(|v| v.view_of(pane)).and_then(|v| v.top_line());
                json!({ "document": id, "name": doc.map(Document::name), "caret": caret, "top_line": top.map(|line| line + 1) })
            })
            .collect();
        json!({ "orientation": split.orientation.name(), "stacked": split.stacked, "focused": split.focused, "panes": panes })
    }

    /// The two panes, the divider between them and what is in them.
    pub(crate) fn split_panes(&mut self, ui: &mut egui::Ui) {
        let Some(split) = self.split.clone() else { return };
        let t = Tokens::get(ui.ctx());
        let full = ui.available_rect_before_wrap();
        let stacked = split.orientation == Orientation::Stacked || full.width() < 2.0 * MIN_SIDE + DIVIDER;
        let total = ((if stacked { full.height() } else { full.width() }) - DIVIDER).max(0.0);
        let first = (total * split.ratio).round().clamp(0.0, total);
        let (one, strip, two) = if stacked {
            let y = full.min.y + first;
            (
                Rect::from_min_max(full.min, pos2(full.max.x, y)),
                Rect::from_min_max(pos2(full.min.x, y), pos2(full.max.x, y + DIVIDER)),
                Rect::from_min_max(pos2(full.min.x, y + DIVIDER), full.max),
            )
        } else {
            let x = full.min.x + first;
            (
                Rect::from_min_max(full.min, pos2(x, full.max.y)),
                Rect::from_min_max(pos2(x, full.min.y), pos2(x + DIVIDER, full.max.y)),
                Rect::from_min_max(pos2(x + DIVIDER, full.min.y), full.max),
            )
        };
        let panes = [one, two];
        let focused = split.focused.min(1);
        let mut moved: Option<(usize, bool)> = None;
        let mut close = None;
        // Always in the same order, so that the ids of the widgets in the panes do not change when the keyboard moves.
        for pane in [0, 1] {
            let (Some(&rect), Some(&id)) = (panes.get(pane), split.docs.get(pane)) else { continue };
            let has_keys = pane == focused;
            // A press in the other pane (on its text, its header, its grid) takes the keyboard there.
            if !has_keys && ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.any_pressed()) {
                moved = Some((pane, false));
            }
            self.show_in_pane(id, pane);
            let mut child = ui.new_child(UiBuilder::new().id_salt(("xmlcraft-pane", pane)).max_rect(rect));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            child.ctx().data_mut(|d| d.insert_temp(pane_salt_id(), pane));
            match self.pane_header(&mut child, pane, id, has_keys, stacked) {
                Some(PaneAct::Focus) => moved = Some((pane, true)),
                Some(PaneAct::Close) => close = Some(pane),
                Some(PaneAct::Show(other)) => {
                    if let Some(split) = self.split.as_mut()
                        && let Some(shown) = split.docs.get_mut(pane)
                    {
                        *shown = other;
                    }
                    moved = Some((pane, true));
                }
                None => {
                    // (Focus moved by the keyboard, Tab say, is followed; a command that asks for it has the say in its own frame.)
                    if let Some(index) = self.session.position_of(id)
                        && self.editor_pane(&mut child, index, pane, has_keys)
                        && !has_keys
                        && !self.focus_editor
                    {
                        moved = moved.or(Some((pane, false)));
                    }
                }
            }
        }
        ui.ctx().data_mut(|d| d.remove::<usize>(pane_salt_id()));
        // The editor and the view of the document being shown are left as the focused pane's (the other pane may show it too).
        if let Some(&id) = split.docs.get(focused) {
            self.show_in_pane(id, focused);
        }
        // The divider: dragged to size the panes, double-clicked to halve them.
        let response = ui.interact(strip, ui.make_persistent_id("xmlcraft-split-divider"), Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, tl!("Divider between the panes")));
        let cursor = if stacked { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal };
        let response = response.on_hover_cursor(cursor).on_hover_text(tl!("Drag to resize, double-click to halve"));
        let active = response.hovered() || response.dragged();
        let line = if active { Stroke::new(2.0, t.accent) } else { Stroke::new(1.0, t.divider) };
        let ends = if stacked { [strip.left_center(), strip.right_center()] } else { [strip.center_top(), strip.center_bottom()] };
        ui.painter().line_segment(ends, line);
        let mut ratio = None;
        if response.dragged()
            && total > 0.0
            && let Some(pos) = response.interact_pointer_pos()
        {
            let at = if stacked { pos.y - full.min.y } else { pos.x - full.min.x };
            ratio = Some(((at - DIVIDER / 2.0) / total).clamp(RATIOS.0, RATIOS.1));
        }
        if response.double_clicked() {
            ratio = Some(0.5);
        }
        ui.advance_cursor_after_rect(full);
        if let Some(split) = self.split.as_mut() {
            split.stacked = stacked;
            if let Some(ratio) = ratio {
                split.ratio = ratio;
            }
        }
        if let Some(pane) = close {
            // The pane that is closed goes; what the other one had is left.
            self.move_to_pane(1usize.saturating_sub(pane));
            self.close_split();
            ui.ctx().request_repaint();
        } else if let Some((pane, take_keys)) = moved {
            self.move_to_pane(pane);
            self.focus_editor |= take_keys;
            ui.ctx().request_repaint();
        }
    }

    /// The line over a pane: what it shows (and a menu to show another document there), and the button that closes the split.
    fn pane_header(&mut self, ui: &mut egui::Ui, pane: usize, id: u64, focused: bool, stacked: bool) -> Option<PaneAct> {
        let t = Tokens::get(ui.ctx());
        let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER), Sense::click());
        ui.painter().rect_filled(rect, 0.0, if focused { t.card } else { t.panel });
        let underline = if focused { Stroke::new(2.0, t.accent) } else { Stroke::new(1.0, t.divider) };
        ui.painter().line_segment(
            [pos2(rect.left(), rect.bottom() - underline.width / 2.0), pos2(rect.right(), rect.bottom() - underline.width / 2.0)],
            underline,
        );
        let which = match (stacked, pane) {
            (false, 0) => tl!("Left pane"),
            (false, _) => tl!("Right pane"),
            (true, 0) => tl!("Top pane"),
            (true, _) => tl!("Bottom pane"),
        };
        let (name, dirty) =
            self.session.documents().iter().find(|d| d.id() == id).map_or((String::new(), false), |d| (d.name().to_owned(), d.is_dirty()));
        let mid = rect.center().y;
        let mut act = None;
        let close = Rect::from_center_size(pos2(rect.right() - 15.0, mid), vec2(22.0, 22.0));
        // The document's name, a button that lists the open documents.
        let title = if dirty { format!("{name} •") } else { name.clone() };
        let color = if focused { t.text } else { t.text_muted };
        let mut job = egui::text::LayoutJob::simple_singleline(title, theme::medium(12.5), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((close.left() - rect.left() - 56.0).max(0.0));
        let galley = ui.painter().layout_job(job);
        let button = Rect::from_min_size(pos2(rect.left() + 6.0, mid - 11.0), vec2(galley.size().x + 40.0, 22.0)).intersect(rect);
        let response = ui.interact(button, row.id.with("document"), Sense::click());
        let label = fmt(tl!("{pane}: {name}. Choose a document"), &[("pane", which), ("name", &name)]);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(button, 6.0, t.hover);
        }
        icons::paint(
            ui,
            Rect::from_center_size(pos2(button.left() + 12.0, mid), vec2(14.0, 14.0)),
            "file-code",
            13.0,
            if focused { t.accent_text } else { t.text_faint },
        );
        ui.painter().galley(pos2(button.left() + 23.0, mid - galley.size().y / 2.0), galley, color);
        icons::paint(ui, Rect::from_center_size(pos2(button.right() - 10.0, mid), vec2(12.0, 12.0)), "chevron-down", 11.0, t.text_faint);
        let response = theme::hand(response);
        egui::Popup::menu(&response).show(|ui| {
            ui.set_min_width(200.0);
            for doc in self.session.documents() {
                let mark = if doc.is_dirty() { format!("{} •", doc.name()) } else { doc.name().to_owned() };
                if ui.add(egui::Button::new(mark).selected(doc.id() == id)).clicked() {
                    act = Some(PaneAct::Show(doc.id()));
                    ui.close();
                }
            }
        });
        let mut x = ui.new_child(UiBuilder::new().id_salt("close").max_rect(close));
        let close_label = match (stacked, pane) {
            (false, 0) => tl!("Close the left pane"),
            (false, _) => tl!("Close the right pane"),
            (true, 0) => tl!("Close the top pane"),
            (true, _) => tl!("Close the bottom pane"),
        };
        if icons::button(&mut x, "x", 22.0, false, close_label).clicked() {
            act = Some(PaneAct::Close);
        }
        if act.is_none() && !focused && row.clicked() {
            act = Some(PaneAct::Focus);
        }
        act
    }
}

/// The editor view (see `xmlcraft_editor`) of pane `pane`.
fn pane_view(pane: usize) -> u32 {
    u32::from(pane != 0)
}

/// Where the number of the pane being drawn is kept: widgets with ids of their own (the grid's) tell the panes apart by it.
fn pane_salt_id() -> egui::Id {
    egui::Id::unique("xmlcraft-pane-being-drawn")
}

/// The number of the pane being drawn, 0 when the editor is not split.
pub(crate) fn pane_salt(ui: &egui::Ui) -> usize {
    ui.ctx().data(|d| d.get_temp::<usize>(pane_salt_id())).unwrap_or(0)
}

fn split_status(orientation: Orientation) -> String {
    match orientation {
        Orientation::SideBySide => tl!("Split side by side").to_owned(),
        Orientation::Stacked => tl!("Split stacked").to_owned(),
    }
}
