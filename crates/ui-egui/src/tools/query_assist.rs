//! The query fields of the Query tool (the XPath expression, the XQuery query): completion while typing, in the editor's popup
//! under the caret, with [`xmlcraft_engine::xquery_assist`]. ↑/↓ choose, Enter and Tab write the choice, Escape closes the popup
//! and leaves the keyboard in the field; ⌘/Ctrl+Enter is never the popup's. Edit ▸ Complete asks for the list in a field too.

use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_engine::xquery::ResolverModules;
use xmlcraft_engine::xquery_assist::{MAX_TEXT, PathIndex, complete_xpath, complete_xquery_field, read_imports};

use crate::XmlCraftApp;
use crate::completion::{Item, PopupKey, popup, popup_keys};
use crate::i18n::tl;
use crate::xquery_assist::popup_item;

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
}

/// Put the caret of the text field `id` before character `at`.
fn set_caret(ctx: &egui::Context, id: egui::Id, at: usize) {
    let mut state = egui::widgets::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
    state.store(ctx, id);
}

impl QueryField {
    /// Before the field is drawn: the keys of its open list, so that the field does not also act on them.
    pub(crate) fn keys(&mut self, ui: &mut egui::Ui, id: egui::Id, text: &mut String) {
        if !ui.memory(|m| m.has_focus(id)) {
            return;
        }
        let Some(p) = self.popup.as_mut().filter(|p| p.text == *text) else { return };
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
        let (picked, rect) = popup(ctx, id.with("completion"), at, &p.items, p.selected);
        p.rect = rect;
        if let Some(i) = picked {
            p.selected = i;
            field.accept(ctx, id, text);
        }
    }
}
