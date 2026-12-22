//! The query fields of the Query tool (the XPath expression, the XQuery query): completion while typing, in the editor's popup
//! under the caret, with [`xmlcraft_engine::xquery_assist`]. ↑/↓ choose, Enter and Tab write the choice, Escape closes the popup
//! and leaves the keyboard in the field; ⌘/Ctrl+Enter is never the popup's. Edit ▸ Complete asks for the list in a field too.
//!
//! Each field also has its history: what was run from it, newest first, kept with the preferences. It is chosen from the History
//! menu, or gone through with ↑ at the start of a one-line field (and ↓ back). Only what was written in the field is kept, never
//! anything of a document.

use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_engine::xquery::ResolverModules;
use xmlcraft_engine::xquery_assist::{MAX_TEXT, PathIndex, complete_xpath, complete_xquery_field, read_imports};

use crate::XmlCraftApp;
use crate::completion::{Item, PopupKey, popup, popup_keys};
use crate::i18n::tl;
use crate::xquery_assist::popup_item;

/// The most expressions kept of a field, and the longest one kept (in bytes).
const MAX_HISTORY: usize = 50;
const MAX_ENTRY: usize = 8 * 1024;
/// The most characters of an expression shown in the History menu.
const IN_MENU: usize = 60;

/// What was run from a field, newest first.
#[derive(Default)]
pub(crate) struct History {
    entries: Vec<String>,
    /// The entry gone to with ↑/↓, where its caret was put, and what the field held before.
    at: Option<(usize, usize)>,
    draft: String,
}

impl History {
    /// The history that was saved, within the limits whatever the file says.
    pub(crate) fn new(saved: &[String]) -> Self {
        let mut entries: Vec<String> = Vec::new();
        for e in saved.iter().filter(|e| !e.trim().is_empty() && e.len() <= MAX_ENTRY) {
            if entries.len() < MAX_HISTORY && !entries.contains(e) {
                entries.push(e.clone());
            }
        }
        Self { entries, ..Self::default() }
    }

    pub(crate) fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Keep an expression that was run: the newest, once. (A blank one and one longer than the limit are not kept: cut, it
    /// would be another expression.)
    pub(crate) fn push(&mut self, expression: &str) {
        if expression.trim().is_empty() || expression.len() > MAX_ENTRY {
            return;
        }
        self.entries.retain(|e| e != expression);
        self.entries.insert(0, expression.to_owned());
        self.entries.truncate(MAX_HISTORY);
        self.at = None;
    }

    /// The entry that `shown` is, when it was gone to and has not been edited.
    fn browsing(&self, shown: &str) -> Option<(usize, usize)> {
        self.at.filter(|(i, _)| self.entries.get(*i).is_some_and(|e| e == shown))
    }

    /// The expression before the one shown.
    fn older(&mut self, shown: &str) -> Option<usize> {
        let next = match self.browsing(shown) {
            Some((i, _)) => i + 1,
            // (What is shown is what was just run: the one before it.)
            None => usize::from(self.entries.first().is_some_and(|e| e == shown)),
        };
        if next >= self.entries.len() {
            return None;
        }
        if self.browsing(shown).is_none() {
            shown.clone_into(&mut self.draft);
        }
        Some(next)
    }

    /// Go by ↑ (`older`) or ↓ from the text `shown` with its caret at `caret`: the text to show and where its caret goes. ↑ at
    /// the start of a one-line field, ↓ back from there; `None` when the key is the field's own.
    fn go(&mut self, older: bool, shown: &str, caret: usize) -> Option<(String, usize)> {
        let browsing = self.browsing(shown);
        // (Right after a recall the caret has not moved: the arrows go on.)
        let unmoved = browsing.is_some_and(|(_, put)| put == caret);
        let one_line = !shown.contains('\n');
        let (to, text) = if older {
            if !(unmoved || caret == 0 && (one_line || browsing.is_some())) {
                return None;
            }
            let to = self.older(shown)?;
            (Some(to), self.entries.get(to)?.clone())
        } else {
            let (i, _) = browsing?;
            if !(unmoved || caret == shown.len()) {
                return None;
            }
            match i.checked_sub(1) {
                Some(to) => (Some(to), self.entries.get(to)?.clone()),
                None => (None, self.draft.clone()),
            }
        };
        // At the end; of several lines gone back to, at the start, so that ↑ goes on.
        let put = if older && text.contains('\n') { 0 } else { text.len() };
        self.at = to.map(|i| (i, put));
        Some((text, put))
    }
}

/// An expression as one line of the menu.
fn menu_line(expression: &str) -> String {
    let flat: String = expression.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut line: String = flat.chars().take(IN_MENU).collect();
    if flat.chars().count() > IN_MENU {
        line.push('…');
    }
    line
}

/// Which field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    XPath,
    XQuery,
}

impl FieldKind {
    /// The id of its text field.
    pub(crate) fn id(self) -> egui::Id {
        egui::Id::unique(match self {
            FieldKind::XPath => "xmlcraft-xpath-field",
            FieldKind::XQuery => "xmlcraft-xquery-field",
        })
    }
}

/// An open list: what it replaces in the text it was worked out for.
struct Popup {
    text: String,
    start: usize,
    end: usize,
    caret: usize,
    items: Vec<Item>,
    selected: usize,
    /// Where it was drawn (a click on it is not a click away from the field).
    rect: egui::Rect,
}

/// What is kept about one field.
#[derive(Default)]
pub(crate) struct QueryField {
    popup: Option<Popup>,
    /// Work out the list once the field is drawn: `true` when it was asked for.
    wanted: Option<bool>,
    /// The caret (a byte offset), and where under it a list goes, as the field was last drawn.
    caret: usize,
    at: egui::Pos2,
    pub(crate) history: History,
    /// Give the field the keyboard once it is drawn (not before: it takes the click on the menu for one elsewhere).
    refocus: bool,
}

/// Put the caret of the text field `id` before character `at`.
fn set_caret(ctx: &egui::Context, id: egui::Id, at: usize) {
    let mut state = egui::widgets::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
    state.store(ctx, id);
}

impl QueryField {
    /// A row of a query tab: what `modes` draws at the left and History (of `text`, where the tab has its own) at the right edge, or on
    /// a row of its own where the two would overlap.
    pub(crate) fn mode_row(&mut self, ui: &mut egui::Ui, id: egui::Id, text: Option<&mut String>, modes: impl FnOnce(&mut egui::Ui)) {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let button = crate::widgets::text_width(ui, tl!("History"), &font) + 2.0 * ui.spacing().button_padding.x;
        let mut below = None;
        ui.horizontal(|ui| {
            modes(ui);
            match text {
                Some(text) if ui.available_width() >= button => {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.history_menu(ui, id, text));
                }
                other => below = other,
            }
        });
        if let Some(text) = below {
            ui.horizontal(|ui| self.history_menu(ui, id, text));
        }
    }

    /// The History button and its menu: a choice is written into the field, which gets the keyboard.
    pub(crate) fn history_menu(&mut self, ui: &mut egui::Ui, id: egui::Id, text: &mut String) {
        let mut chosen = None;
        let mut clear = false;
        let button = ui.menu_button(tl!("History"), |ui| {
            ui.set_min_width(280.0);
            if self.history.entries.is_empty() {
                ui.add_enabled(false, egui::Button::new(tl!("Nothing has been run yet.")));
                return;
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for e in &self.history.entries {
                    let line = egui::RichText::new(menu_line(e)).font(crate::theme::mono(12.0));
                    let button = ui.add(egui::Button::new(line).wrap_mode(egui::TextWrapMode::Extend));
                    let button = if e.len() > IN_MENU || e.contains('\n') { button.on_hover_text(e) } else { button };
                    if button.clicked() {
                        chosen = Some(e.clone());
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button(tl!("Clear history")).clicked() {
                clear = true;
                ui.close();
            }
        });
        button.response.on_hover_text(tl!("What was run from this field. ↑ at the start of the field goes back through it."));
        if clear {
            self.history = History::default();
        }
        if let Some(chosen) = chosen {
            (self.popup, self.history.at) = (None, None);
            self.caret = chosen.len();
            set_caret(ui.ctx(), id, chosen.chars().count());
            self.refocus = true;
            *text = chosen;
        }
    }

    /// ↑ and ↓ through the history, when they are not the field's own.
    fn recall(&mut self, ui: &mut egui::Ui, id: egui::Id, text: &mut String) {
        use egui::{Key, Modifiers};
        for (key, older) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] {
            if !ui.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                continue;
            }
            if let Some((recalled, caret)) = self.history.go(older, text, self.caret) {
                ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
                self.caret = caret;
                set_caret(ui.ctx(), id, recalled.get(..caret).map_or(0, |s| s.chars().count()));
                *text = recalled;
            }
        }
    }

    /// Before the field is drawn: the keys of its open list or of its history, so that the field does not also act on them.
    pub(crate) fn keys(&mut self, ui: &mut egui::Ui, id: egui::Id, text: &mut String) {
        if !ui.memory(|m| m.has_focus(id)) {
            return;
        }
        let Some(p) = self.popup.as_mut().filter(|p| p.text == *text) else {
            self.recall(ui, id, text);
            return;
        };
        match popup_keys(ui, &mut p.selected, p.items.len()) {
            Some(PopupKey::Close) => self.popup = None,
            Some(PopupKey::Accept) => self.accept(ui.ctx(), id, text),
            None => {}
        }
    }

    /// After the field is drawn: where its caret is, and whether there is a list to work out or to close.
    pub(crate) fn follow(&mut self, ui: &egui::Ui, response: &egui::Response, output: &egui::widgets::text_edit::TextEditOutput, text: &str) {
        if let Some(range) = output.cursor_range {
            self.caret = text.char_indices().nth(range.primary.index.0).map_or(text.len(), |(b, _)| b);
            self.at = output.galley_pos + output.galley.pos_from_cursor(range.primary).left_bottom().to_vec2() + egui::vec2(0.0, 2.0);
        }
        if std::mem::take(&mut self.refocus) {
            response.request_focus();
            ui.ctx().request_repaint();
            return;
        }
        if !response.has_focus() {
            self.wanted = None;
            if !self.pointer_on_popup(ui.ctx()) {
                self.popup = None;
            }
            return;
        }
        // (The query is run: the list is in the way of nothing.)
        if ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
            (self.popup, self.wanted) = (None, None);
        } else if response.changed() {
            self.wanted = Some(false);
        } else if self.popup.as_ref().is_some_and(|p| p.caret != self.caret || p.text != text) {
            self.popup = None;
        }
    }

    fn pointer_on_popup(&self, ctx: &egui::Context) -> bool {
        self.popup.as_ref().is_some_and(|p| ctx.input(|i| i.pointer.interact_pos().is_some_and(|q| p.rect.contains(q))))
    }

    /// Write the chosen item in place of what was typed.
    fn accept(&mut self, ctx: &egui::Context, id: egui::Id, text: &mut String) {
        let Some(p) = self.popup.take() else { return };
        let Some(item) = p.items.get(p.selected) else { return };
        if p.text != *text || p.start > p.end {
            return;
        }
        let (Some(head), Some(tail)) = (text.get(..p.start), text.get(p.end..)) else { return };
        let inside = item.text.get(..item.caret).unwrap_or(&item.text);
        let caret = head.chars().count() + inside.chars().count();
        self.caret = p.start + inside.len();
        *text = format!("{head}{}{tail}", item.text);
        set_caret(ctx, id, caret);
        ctx.memory_mut(|m| m.request_focus(id));
    }
}

/// The query fields, and the document their names come from.
#[derive(Default)]
pub(crate) struct Assist {
    pub(crate) xpath: QueryField,
    pub(crate) xquery: QueryField,
    /// The element tree of a document, and the document and version it was read from.
    index: Option<((u64, u64), Arc<PathIndex>)>,
}

impl Assist {
    /// The fields with the histories that were saved.
    pub(crate) fn new(xpath_history: &[String], xquery_history: &[String]) -> Self {
        let field = |saved| QueryField { history: History::new(saved), ..QueryField::default() };
        Self { xpath: field(xpath_history), xquery: field(xquery_history), index: None }
    }

    fn field(&mut self, kind: FieldKind) -> &mut QueryField {
        match kind {
            FieldKind::XPath => &mut self.xpath,
            FieldKind::XQuery => &mut self.xquery,
        }
    }

    /// Whether a list is open (Escape is its own then).
    pub(crate) fn is_open(&self) -> bool {
        self.xpath.popup.is_some() || self.xquery.popup.is_some()
    }

    /// Close the list of a field that no longer has the keyboard (it may not be drawn any more). Every frame.
    pub(crate) fn retire(&mut self, ctx: &egui::Context) {
        for kind in [FieldKind::XPath, FieldKind::XQuery] {
            let field = self.field(kind);
            if field.popup.is_some() && !ctx.memory(|m| m.has_focus(kind.id())) && !field.pointer_on_popup(ctx) {
                field.popup = None;
            }
        }
    }
}

impl XmlCraftApp {
    /// Edit ▸ Complete while a query field has the keyboard: list what fits at its caret. False when no query field has it.
    pub(crate) fn complete_query_field(&mut self) -> bool {
        let Some(ctx) = &self.ctx else { return false };
        let Some(kind) = [FieldKind::XPath, FieldKind::XQuery].into_iter().find(|k| ctx.memory(|m| m.has_focus(k.id()))) else { return false };
        ctx.request_repaint();
        self.query_assist.field(kind).wanted = Some(true);
        true
    }

    /// The element tree of the document shown, for the names of a path (read again only when the document changed).
    fn path_index(&mut self) -> Option<Arc<PathIndex>> {
        let doc = self.session.active_document().filter(|d| d.language().is_xml() && d.editor().buffer().len() <= MAX_TEXT)?;
        let of = (doc.id(), doc.editor().version());
        if let Some((cached, index)) = &self.query_assist.index
            && *cached == of
        {
            return Some(index.clone());
        }
        let index = Arc::new(PathIndex::new(&doc.editor().text()));
        self.query_assist.index = Some((of, index.clone()));
        Some(index)
    }

    /// Work out what to offer at the caret of a query field.
    fn offer_in_field(&mut self, kind: FieldKind, explicit: bool) {
        let text = match kind {
            FieldKind::XPath => self.query.expression.clone(),
            FieldKind::XQuery => self.query.xquery.query.clone(),
        };
        let caret = self.query_assist.field(kind).caret;
        let index = self.path_index();
        let found = match kind {
            FieldKind::XPath => complete_xpath(&text, caret, explicit, index.as_deref()),
            FieldKind::XQuery => {
                // (Modules named in the query, read without downloading: typing does not wait for the web.)
                let modules = if text.contains("import") {
                    let resolver = self.network.local_resolver(Arc::new(OpenDocuments::new(self.open_documents())));
                    read_imports(&text, "", &ResolverModules::new(resolver))
                } else {
                    Vec::new()
                };
                complete_xquery_field(&text, caret, explicit, &modules, index.as_deref())
            }
        };
        if explicit && found.is_none() {
            self.status = tl!("Nothing to complete here.").to_owned();
        }
        self.query_assist.field(kind).popup = found.map(|f| Popup {
            start: f.replace.start,
            end: f.replace.end.max(caret),
            caret,
            items: f.items.into_iter().map(popup_item).collect(),
            selected: 0,
            rect: egui::Rect::NOTHING,
            text,
        });
    }

    /// After a query field was drawn: work out its list and draw it.
    pub(crate) fn query_field_popup(&mut self, ctx: &egui::Context, kind: FieldKind) {
        if let Some(explicit) = self.query_assist.field(kind).wanted.take() {
            self.offer_in_field(kind, explicit);
        }
        let text = match kind {
            FieldKind::XPath => &mut self.query.expression,
            FieldKind::XQuery => &mut self.query.xquery.query,
        };
        let field = match kind {
            FieldKind::XPath => &mut self.query_assist.xpath,
            FieldKind::XQuery => &mut self.query_assist.xquery,
        };
        let at = field.at;
        let Some(p) = field.popup.as_mut() else { return };
        let id = kind.id();
        // Escape is the popup's while it is open: it does not take the keyboard from the field.
        let filter = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        ctx.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let (picked, rect) = popup(ctx, id.with("completion"), at, &p.items, p.selected, false);
        p.rect = rect;
        if let Some(i) = picked {
            p.selected = i;
            field.accept(ctx, id, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(h: &History) -> Vec<&str> {
        h.entries().iter().map(String::as_str).collect()
    }

    #[test]
    fn the_history_keeps_each_expression_once_newest_first_within_its_limits() {
        let mut h = History::default();
        for e in ["//a", "//b", "//a", "   ", &"x".repeat(MAX_ENTRY + 1)] {
            h.push(e);
        }
        assert_eq!(kept(&h), ["//a", "//b"]);
        for i in 0..MAX_HISTORY + 10 {
            h.push(&format!("//n{i}"));
        }
        assert_eq!(h.entries().len(), MAX_HISTORY);
        assert_eq!(h.entries()[0], format!("//n{}", MAX_HISTORY + 9));
        // A saved file is held to the same limits.
        let saved: Vec<String> =
            ["".into(), "y".repeat(MAX_ENTRY + 1)].into_iter().chain((0..200).map(|i| format!("//s{i}"))).chain(["//s0".into()]).collect();
        let read = History::new(&saved);
        assert_eq!((read.entries().len(), read.entries()[0].as_str()), (MAX_HISTORY, "//s0"));
    }

    #[test]
    fn up_and_down_go_through_the_history_only_where_they_are_not_the_field_s_own() {
        let mut h = History::default();
        h.push("//one");
        h.push("for $x in //two\nreturn $x");
        h.push("//three");
        // In the middle of the text the arrows move the caret; at its start ↑ goes back.
        assert_eq!(h.go(true, "//draft", 3), None);
        assert_eq!(h.go(false, "//draft", 7), None, "there is nothing to come back from");
        assert_eq!(h.go(true, "//draft", 0), Some(("//three".into(), 7)));
        // Right after a recall it goes on, wherever the caret was put; several lines are shown with the caret at their start.
        assert_eq!(h.go(true, "//three", 7), Some(("for $x in //two\nreturn $x".into(), 0)));
        assert_eq!(h.go(true, "for $x in //two\nreturn $x", 0), Some(("//one".into(), 5)));
        assert_eq!(h.go(true, "//one", 5), None, "the oldest");
        assert_eq!(h.go(false, "//one", 5).map(|(t, _)| t), Some("for $x in //two\nreturn $x".into()));
        let long = "for $x in //two\nreturn $x";
        assert_eq!(h.go(false, long, 4), None, "the caret was moved into the text: ↓ moves it on");
        assert_eq!(h.go(false, long, long.len()).map(|(t, _)| t), Some("//three".into()));
        assert_eq!(h.go(false, "//three", 7).map(|(t, _)| t), Some("//draft".into()), "what was being written is back");
        // A text of several lines being written is left alone, and so is an edited entry unless the caret is at the start.
        assert_eq!(h.go(true, "a\nb", 0), None);
        assert_eq!(h.go(true, "//three/x", 4), None);
        assert_eq!(h.go(true, "//three", 0).map(|(t, _)| t), Some("for $x in //two\nreturn $x".into()), "what was just run is skipped");
    }
}
