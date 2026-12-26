//! Completion while typing: after `<` the elements the grammar allows, after `&` its entities, a few letters into an attribute name the
//! attributes, inside the quotes of an attribute the values of its type. The list is a popup at the caret; the arrow keys choose, Enter or
//! Tab writes the choice (one undoable step), Escape or moving away closes it. It is the Entry Helpers' answer where the caret is, so it
//! needs the DTD or the schema the helpers read; without one, element names already used in the document are offered after `<`.

use xmlcraft_complete::{Choices, attribute_snippet, entity_snippet};
use xmlcraft_engine::quickfix::QuickFix;
use xmlcraft_engine::xml_complete::{DocumentChoices, Kind, context_in, document_choices};
use xmlcraft_text::Edit;

use crate::XmlCraftApp;
use crate::i18n::tl;
use crate::theme::{self, Tokens};

/// The height of the area under the list that says more of the chosen item.
const INFO_HEIGHT: f32 = 64.0;
/// The largest document whose whole text is read for completion: for the names it uses, or for the components a schema declares.
const MAX_READ_BYTES: usize = 4 * 1024 * 1024;
/// How many rows the popup shows at most.
const MAX_ROWS: usize = 8;

/// One row of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub label: String,
    pub detail: String,
    /// What is written in place of what was typed, and where the caret goes in it.
    pub text: String,
    pub caret: usize,
    /// More about it, shown under the list while it is chosen (the signature and what a function does); often empty.
    pub info: String,
    /// What has to be written elsewhere, before the place, for the choice to mean what it says: a namespace declaration.
    pub also: Option<(usize, String)>,
}

/// The document, version and caret that [`ReferenceValues`] were looked for at, and what was found.
pub(crate) type ReferenceCache = Option<((u64, u64, usize), Option<std::sync::Arc<ReferenceValues>>)>;

/// What the value of the attribute at the caret may name, in a schema document.
pub(crate) struct ReferenceValues {
    pub attribute: String,
    /// The name at the caret, which a choice replaces.
    pub replace: std::ops::Range<usize>,
    pub items: Vec<Item>,
}

/// The popup that is open.
pub(crate) struct Completion {
    /// The document it is for, and the version of its text it was worked out for.
    pub doc: u64,
    pub version: u64,
    /// The offset in the document where what is written replaces, and the caret (where it ends).
    pub start: usize,
    pub caret: usize,
    /// The end of what the choice replaces: the caret, or, in a JSON string that goes on after it, the end of the string.
    pub end: usize,
    pub items: Vec<Item>,
    pub selected: usize,
    /// When this is the menu of the quick fixes rather than a completion: the fix of each item.
    pub fixes: Vec<QuickFix>,
}

/// Keep the items that fit what was typed: those that start with it, then those that contain it (any case); all of them when nothing
/// was typed.
fn narrowed(items: Vec<Item>, partial: &str) -> Vec<Item> {
    if partial.is_empty() {
        return items;
    }
    let p = partial.to_lowercase();
    let (mut starts, mut contains) = (Vec::new(), Vec::new());
    for item in items {
        let l = item.label.trim_start_matches(['<', '&']).to_lowercase();
        if l.starts_with(&p) {
            starts.push(item);
        } else if l.contains(&p) {
            contains.push(item);
        }
    }
    starts.extend(contains);
    starts
}

impl XmlCraftApp {
    /// The items for `kind` from what the grammar allows at the caret.
    fn completion_items(&mut self, kind: &Kind, choices: Option<&Choices>, partial: &str) -> Vec<Item> {
        match (kind, choices) {
            (Kind::Element, Some(choices)) => choices
                .elements
                .iter()
                // (While typing, only what leaves room for what follows is offered.)
                .filter(|c| !c.blocked)
                .filter_map(|c| {
                    let snippet = self.element_snippet_for(c, &choices.scope)?;
                    Some(Item {
                        also: None,
                        info: String::new(),
                        label: c.name.clone(),
                        detail: if c.mandatory {
                            tl!("required").to_owned()
                        } else if c.empty {
                            "EMPTY".to_owned()
                        } else {
                            String::new()
                        },
                        text: snippet.text,
                        caret: snippet.caret,
                    })
                })
                .collect(),
            (Kind::Element, None) => self.names_in_the_document(false),
            (Kind::EndTag, _) => self.names_in_the_document(true),
            (Kind::Attribute, Some(choices)) => choices
                .attributes
                .iter()
                .filter(|a| !a.used)
                .map(|a| {
                    // (An attribute of another namespace brings the declaration of its prefix.)
                    let snippet = match &a.declare {
                        Some(_) => xmlcraft_complete::xsd_attribute_snippet(&a.name, a.values.first().map(String::as_str), a.declare.as_ref()),
                        None => attribute_snippet(&a.name, a.values.first().map(String::as_str)),
                    };
                    // The text starts with the space that separates attributes: there is one before the word already.
                    Item {
                        also: None,
                        info: String::new(),
                        label: a.name.clone(),
                        detail: if a.mandatory { tl!("required").to_owned() } else { String::new() },
                        text: snippet.text.trim_start().to_owned(),
                        caret: snippet.caret.saturating_sub(1),
                    }
                })
                .collect(),
            (Kind::Attribute, None) => {
                let choices = self.document_choices();
                choices
                    .attributes
                    .iter()
                    .filter(|name| name.as_str() != partial)
                    .map(|name| {
                        let snippet = attribute_snippet(name, None);
                        Item {
                            also: None,
                            info: String::new(),
                            label: name.clone(),
                            detail: tl!("used in this document").to_owned(),
                            text: snippet.text.trim_start().to_owned(),
                            caret: snippet.caret.saturating_sub(1),
                        }
                    })
                    .collect()
            }
            (Kind::Value(name), Some(choices)) => {
                let Some(attribute) = choices.attributes.iter().find(|a| &a.name == name) else { return Vec::new() };
                if !attribute.list {
                    return attribute
                        .values
                        .iter()
                        .map(|v| Item { also: None, info: String::new(), label: v.clone(), detail: String::new(), text: v.clone(), caret: v.len() })
                        .collect();
                }
                // A list (IDREFS): what is typed is one of its values, and a choice adds to the ones before it.
                let token_start = partial
                    .rfind(char::is_whitespace)
                    .map_or(0, |i| i.saturating_add(partial.get(i..).and_then(|rest| rest.chars().next()).map_or(0, char::len_utf8)));
                let before = partial.get(..token_start).unwrap_or_default();
                let used: Vec<&str> = before.split_whitespace().collect();
                attribute
                    .values
                    .iter()
                    .filter(|v| !used.contains(&v.as_str()))
                    .map(|v| {
                        let text = format!("{before}{v}");
                        Item { also: None, info: String::new(), label: text.clone(), detail: String::new(), caret: text.len(), text }
                    })
                    .collect()
            }
            (Kind::Value(name), None) => {
                let choices = self.document_choices();
                choices
                    .values
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(|value| Item {
                        also: None,
                        info: String::new(),
                        label: value.clone(),
                        detail: tl!("used in this document").to_owned(),
                        text: value.clone(),
                        caret: value.len(),
                    })
                    .collect()
            }
            (Kind::Entity, Some(choices)) => {
                // Inside the start tag (an attribute value) the choices list none: the grammar's own entities are what a value may refer to.
                let entities = match (choices.entities.is_empty(), self.active_grammar()) {
                    // (An attribute value cannot refer to an external entity or to one whose text holds `<`.)
                    (true, Some(grammar)) => {
                        xmlcraft_complete::entities(&grammar).into_iter().filter(|e| e.value.as_deref().is_some_and(|v| !v.contains('<'))).collect()
                    }
                    _ => choices.entities.clone(),
                };
                entities
                    .iter()
                    .map(|e| {
                        let snippet = entity_snippet(&e.name);
                        Item {
                            also: None,
                            info: String::new(),
                            label: format!("&{};", e.name),
                            detail: e.value.as_deref().and_then(crate::entry_helpers::shown_value).unwrap_or_default(),
                            text: snippet.text,
                            caret: snippet.caret,
                        }
                    })
                    .collect()
            }
            (Kind::Entity, None) => self
                .document_choices()
                .entities
                .iter()
                .map(|name| {
                    let snippet = entity_snippet(name);
                    Item {
                        also: None,
                        info: String::new(),
                        label: format!("&{name};"),
                        detail: tl!("used in this document").to_owned(),
                        text: snippet.text,
                        caret: snippet.caret,
                    }
                })
                .collect(),
        }
    }

    /// What the value at the caret may name, when the document is a schema and the caret is in a value that names components. Kept
    /// for the text and caret it was found for (finding it reads what the schema includes and imports).
    pub(crate) fn reference_values(&mut self) -> Option<std::sync::Arc<ReferenceValues>> {
        let doc = self.session.active_document().filter(|d| d.language().is_xml() && d.editor().buffer().len() <= MAX_READ_BYTES)?;
        let caret = doc.editor().primary().head();
        let key = (doc.id(), doc.editor().version(), caret);
        if let Some((seen, found)) = &self.reference_cache
            && *seen == key
        {
            return found.clone();
        }
        let found = self.find_reference_values(caret).map(std::sync::Arc::new);
        self.reference_cache = Some((key, found.clone()));
        found
    }

    fn find_reference_values(&self, caret: usize) -> Option<ReferenceValues> {
        let doc = self.session.active_document()?;
        let context = xmlcraft_engine::xml_complete::context_in(doc.editor().buffer(), caret, true)?;
        let xmlcraft_engine::xml_complete::Kind::Value(attribute) = context.kind else { return None };
        if !xmlcraft_engine::xsd_complete::is_reference(&attribute) {
            return None;
        }
        let items = self.schema_references(context.start, &attribute, "")?;
        let text = doc.editor().text();
        // The name at the caret, in a list (`memberTypes`) one of its names.
        let typed = text.get(context.start..caret)?;
        let start = context.start + typed.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
        let quote = text.get(..context.start)?.chars().next_back().filter(|c| matches!(c, '"' | '\''));
        let rest = text.get(caret..)?;
        let end = caret + rest.find(|c: char| c.is_whitespace() || Some(c) == quote || matches!(c, '/' | '<' | '>')).unwrap_or(0);
        Some(ReferenceValues { attribute, replace: start..end, items })
    }

    /// The components that the value of `attribute`, which starts at `start`, may name, when the document is a schema and the attribute
    /// is one that names them. What it includes and imports is read from this computer only, never from the web.
    fn schema_references(&self, start: usize, attribute: &str, partial: &str) -> Option<Vec<Item>> {
        let doc = self.session.active_document().filter(|d| d.language().is_xml() && d.editor().buffer().len() <= MAX_READ_BYTES)?;
        let text = doc.editor().text();
        let base = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut resolver = None;
        let mut load = |location: &str, from: &str| {
            let resolver = resolver.get_or_insert_with(|| {
                self.network.resolver(std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents())))
            });
            let found =
                resolver.resolve(&xmlcraft_resolve::Request::uri(location, from).local_only(), &mut xmlcraft_resolve::Budget::default()).ok()?;
            let decoded = xmlcraft_text::encoding::decode(&found.bytes, &xmlcraft_text::encoding::sniff(&found.bytes));
            Some((found.location, decoded.text))
        };
        let offers = xmlcraft_engine::xsd_complete::references(&text, start, attribute, &base, &mut load)?;
        // `memberTypes` is a list: what is typed is one of its names, and a choice adds to the ones before it.
        let before = match (attribute, partial.rfind(char::is_whitespace)) {
            ("memberTypes", Some(at)) => {
                let space = partial.get(at..).and_then(|rest| rest.chars().next()).map_or(0, char::len_utf8);
                partial.get(..at.saturating_add(space)).unwrap_or_default()
            }
            _ => "",
        };
        Some(
            offers
                .into_iter()
                .map(|offer| {
                    let text = format!("{before}{}", offer.value);
                    let also = offer.declare.map(|d| (d.at, d.text));
                    Item { also, label: text.clone(), detail: tl!(offer.detail).to_owned(), caret: text.len(), text, info: offer.info }
                })
                .collect(),
        )
    }

    /// Without a grammar: the element names this document uses, written as a start tag and an end tag, or as the name an end tag needs.
    fn names_in_the_document(&self, end_tag: bool) -> Vec<Item> {
        let Some(analysis) = self.active_analysis() else { return Vec::new() };
        let mut names: Vec<&str> = analysis.outline.iter().map(|i| i.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        names
            .into_iter()
            .take(xmlcraft_engine::xml_complete::MAX_NAMES)
            .map(|n| {
                let (text, caret) = if end_tag { (format!("{n}>"), n.len() + 1) } else { (format!("<{n}></{n}>"), n.len() + 2) };
                Item { also: None, info: String::new(), label: n.to_owned(), detail: tl!("used in this document").to_owned(), text, caret }
            })
            .collect()
    }

    /// The names the document being shown uses.
    fn document_choices(&self) -> DocumentChoices {
        self.session
            .active_document()
            .filter(|doc| doc.editor().buffer().len() <= MAX_READ_BYTES)
            .map(|doc| document_choices(&doc.editor().text()))
            .unwrap_or_default()
    }

    /// After typing in an HTML document: open the popup with the elements, attributes or values that fit where the caret is, or close it.
    /// Returns false when the document is not HTML.
    fn update_html_completion(&mut self) -> bool {
        let Some(doc) = self.session.active_document() else { return false };
        if !doc.language().is_html() {
            return false;
        }
        self.completion = None;
        let editor = doc.editor();
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() || editor.buffer().len() > 2 * 1024 * 1024 {
            return true;
        }
        let (id, version, head) = (doc.id(), editor.version(), caret.head());
        let explicit = self.completion_explicit;
        let Some(found) = xmlcraft_engine::html_complete::complete_at(&editor.text(), head, explicit) else { return true };
        if found.items.is_empty() {
            return true;
        }
        let items: Vec<Item> = found
            .items
            .into_iter()
            .map(|i| Item { also: None, info: String::new(), label: i.label, detail: i.detail, text: i.insert, caret: i.cursor })
            .collect();
        self.completion = Some(Completion {
            doc: id,
            version,
            start: found.replace.start,
            caret: head,
            end: found.replace.end.max(head),
            items,
            selected: 0,
            fixes: Vec::new(),
        });
        true
    }

    /// After typing in an XSLT stylesheet: open the popup with the `xsl:` elements, attributes, values or XPath functions that fit where the
    /// caret is. Returns true when it did; otherwise the other kinds of completion go on (a literal result element has names of its own).
    fn update_xslt_completion(&mut self) -> bool {
        let Some(doc) = self.session.active_document() else { return false };
        if !doc.language().is_xml() {
            return false;
        }
        let editor = doc.editor();
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() || editor.buffer().len() > 2 * 1024 * 1024 {
            return false;
        }
        let (id, version, head) = (doc.id(), editor.version(), caret.head());
        let Some(found) = xmlcraft_engine::xslt_complete::complete(&editor.text(), head, self.completion_explicit) else { return false };
        let items: Vec<Item> = found
            .items
            .into_iter()
            .map(|i| Item { also: None, info: String::new(), label: i.label, detail: i.detail, text: i.insert, caret: i.cursor })
            .collect();
        self.completion = Some(Completion {
            doc: id,
            version,
            start: found.replace.start,
            caret: head,
            end: found.replace.end.max(head),
            items,
            selected: 0,
            fixes: Vec::new(),
        });
        true
    }

    /// After typing in a DTD file: open the popup with the names, keywords or references that fit the declaration the caret is in, or
    /// close it. Returns false when the document is not a DTD file.
    fn update_dtd_completion(&mut self) -> bool {
        let Some(doc) = self.session.active_document() else { return false };
        if doc.language() != xmlcraft_engine::language::Language::Dtd {
            return false;
        }
        self.completion = None;
        let editor = doc.editor();
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() || editor.buffer().len() > 2 * 1024 * 1024 {
            return true;
        }
        let (id, version, head) = (doc.id(), editor.version(), caret.head());
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let resolver = self.network.resolver(std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents())));
        let Some(found) = xmlcraft_engine::dtd_assist::complete(&editor.text(), &location, head, self.completion_explicit, &resolver) else {
            return true;
        };
        let items: Vec<Item> = found
            .items
            .into_iter()
            .map(|i| Item { also: None, info: String::new(), label: i.label, detail: i.detail, text: i.insert, caret: i.cursor })
            .collect();
        let (start, end) = (found.replace.start, found.replace.end.max(head));
        self.completion = Some(Completion { doc: id, version, start, caret: head, end, items, selected: 0, fixes: Vec::new() });
        true
    }

    /// Edit ▸ Complete: open the popup at the caret whether or not anything has been typed (between names, after a colon). Without
    /// anything to offer there it says so.
    pub(crate) fn complete_at_caret(&mut self) {
        // (With the keyboard in a query field of the Query tool, it is that field's.)
        if self.complete_query_field() {
            return;
        }
        self.completion_explicit = true;
        self.update_completion();
        self.completion_explicit = false;
        if self.completion.is_none() {
            self.status = tl!("Nothing to complete here.").to_owned();
        } else {
            self.focus_editor = true;
        }
    }

    /// Work out what to offer at the caret after the frame's typing, and open or close the popup.
    pub(crate) fn update_completion(&mut self) {
        // JSON and YAML documents are completed from their JSON Schema.
        if self.update_data_completion()
            || self.update_dtd_completion()
            || self.update_html_completion()
            || self.update_xquery_completion()
            || self.update_xslt_completion()
        {
            return;
        }
        let Some(doc) = self.session.active_document_mut() else {
            self.completion = None;
            return;
        };
        let id = doc.id();
        let editor = doc.editor_mut();
        let version = editor.version();
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() {
            self.completion = None;
            return;
        }
        let head = caret.head();
        let explicit = self.completion_explicit;
        let Some(ctx) = context_in(editor.buffer(), head, explicit) else {
            self.completion = None;
            return;
        };
        // In a schema, what names a component is offered the components; its own grammar (the schema for schemas) knows none of them.
        let named = match &ctx.kind {
            Kind::Value(name) => self.schema_references(ctx.start, name, &ctx.partial),
            _ => None,
        };
        let offered = match named {
            Some(items) => items,
            None => {
                // An element goes where the `<` is (what is typed is not a tag yet); the rest is about the place of the caret.
                let mut choices = if ctx.kind == Kind::Element { self.helper_choices_at(ctx.start) } else { self.helper_choices() };
                // Asked at the root's `<` with nothing typed: what is there is the root, and there is no second one.
                if ctx.kind == Kind::Element
                    && ctx.start == head
                    && let Some(choices) = choices.as_mut().filter(|c| c.root_written)
                {
                    choices.elements.clear();
                }
                self.completion_items(&ctx.kind, choices.as_ref(), &ctx.partial)
            }
        };
        let mut items = narrowed(offered, &ctx.partial);
        if items.is_empty() {
            self.completion = None;
            return;
        }
        items.truncate(200);
        self.completion = Some(Completion { doc: id, version, start: ctx.start, caret: head, end: head, items, selected: 0, fixes: Vec::new() });
    }

    /// Whether the popup that is open is about the text as it is in the document being shown.
    fn completion_is_current(&self) -> bool {
        let Some(c) = &self.completion else { return false };
        self.session.active_document().is_some_and(|d| d.id() == c.doc && d.editor().version() == c.version && d.editor().primary().head() == c.caret)
    }

    /// Before the editor is drawn: the keys of the popup. Arrow keys choose, Enter and Tab write the choice, Escape closes it; they are
    /// taken from the frame's input so that the editor does not also act on them.
    pub(crate) fn completion_keys(&mut self, ui: &mut egui::Ui) {
        // The keys are the editor's: with the keyboard in the find bar, the palette or a dialog the popup is not theirs to take them.
        // (While the editor is about to be given the keyboard, as after a command from a menu, it is as good as there.)
        if self.completion.is_some() && (!self.completion_is_current() || !(self.editor_has_focus || self.focus_editor)) {
            self.completion = None;
        }
        let Some(c) = &mut self.completion else { return };
        match popup_keys(ui, &mut c.selected, c.items.len()) {
            Some(PopupKey::Close) => self.completion = None,
            Some(PopupKey::Accept) => self.accept_completion(),
            None => {}
        }
    }

    /// Write the chosen item in place of what was typed.
    pub(crate) fn accept_completion(&mut self) {
        let Some(c) = self.completion.take() else { return };
        if !c.fixes.is_empty() {
            if let Some(fix) = c.fixes.get(c.selected) {
                self.apply_quick_fix(fix);
            }
            return;
        }
        let Some(item) = c.items.get(c.selected) else { return };
        let Some(doc) = self.session.active_document_mut() else { return };
        let editor = doc.editor_mut();
        if c.end > editor.buffer().len() || c.start > c.caret || c.caret > c.end {
            return;
        }
        let mut edits = Vec::new();
        let mut added = 0;
        if let Some((at, text)) = item.also.as_ref().filter(|(at, _)| *at <= c.start) {
            edits.push(Edit::insert(*at, text.clone()));
            added = text.len();
        }
        edits.push(Edit::replace(c.start..c.end, item.text.clone()));
        if editor.apply_edits(&edits) {
            let at = (c.start + added + item.caret).min(editor.buffer().len());
            editor.set_selection(at, at);
            self.focus_editor = true;
        }
    }

    /// Draw the popup under the caret.
    pub(crate) fn show_completion(&mut self, ctx: &egui::Context) {
        if !self.completion_is_current() {
            self.completion = None;
            return;
        }
        let (Some(c), Some(geometry), Some(doc)) = (&self.completion, self.editor_geometry(), self.session.active_document()) else { return };
        let editor = doc.editor();
        let buffer = editor.buffer();
        // Under the caret as it was drawn (right with soft wrap, wide characters and tabs); worked out from its row and column (the
        // wrapped row with soft wrap) when the caret was not drawn or is not where the completion is.
        let view = self.views.get_mut(&doc.id());
        let drawn = view.as_ref().and_then(|v| v.view.caret_rect()).filter(|_| editor.primary().head() == c.caret);
        let at = match (drawn, view) {
            (Some(rect), _) => egui::pos2(rect.min.x, rect.max.y + 1.0),
            (None, Some(v)) => {
                let (row, column) = v.view.row_and_column_of(editor, c.caret);
                geometry.point(row + 1, column)
            }
            (None, None) => {
                let column = xmlcraft_editor::motion::display_column(buffer, c.caret, editor.settings().tab_width);
                geometry.point(editor.row_of_line(buffer.line_of(c.caret)) + 1, column)
            }
        };
        let menu = !c.fixes.is_empty();
        let (picked, _) = popup(ctx, egui::Id::unique("xmlcraft-completion"), at + egui::vec2(0.0, 2.0), &c.items, c.selected, menu);
        // A click on a row writes it.
        if let Some(i) = picked {
            if let Some(c) = &mut self.completion {
                c.selected = i;
            }
            self.accept_completion();
        }
    }
}

/// What a key asks of an open popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PopupKey {
    Accept,
    Close,
}

/// The keys of an open popup, taken from the frame's input so that what has the keyboard does not also act on them: the arrows
/// choose, Enter and Tab write the choice, Escape closes. (With ⌘/Ctrl they are not the popup's: ⌘+Enter runs a query.)
pub(crate) fn popup_keys(ui: &mut egui::Ui, selected: &mut usize, len: usize) -> Option<PopupKey> {
    use egui::{Key, Modifiers};
    let (down, up, accept, tab, escape) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let n = len.max(1);
    if down {
        *selected = (*selected + 1) % n;
    }
    if up {
        *selected = (*selected + n - 1) % n;
    }
    if escape { Some(PopupKey::Close) } else { (accept || tab).then_some(PopupKey::Accept) }
}

/// Draw the list of a completion popup at `at`; with `menu`, the rows are things to do (the quick fixes of a place), written out in
/// full. Returns the row clicked, if one was, and where the popup is.
pub(crate) fn popup(ctx: &egui::Context, id: egui::Id, at: egui::Pos2, items: &[Item], selected: usize, menu: bool) -> (Option<usize>, egui::Rect) {
    let t = Tokens::get(ctx);
    let shown = items.len().min(MAX_ROWS);
    let first = selected.saturating_sub(MAX_ROWS - 1).min(items.len().saturating_sub(shown));
    let mut picked: Option<usize> = None;
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
        egui::Frame::NONE
            .fill(t.card)
            .stroke(egui::Stroke::new(1.0, t.border))
            .corner_radius(egui::CornerRadius::same(8))
            .shadow(ctx.global_style().visuals.popup_shadow)
            .inner_margin(egui::Margin::symmetric(4, 4))
            .show(ui, |ui| {
                // (Wider when the items say more of themselves: a function's signature and what it does.)
                let wide = items.iter().any(|i| !i.info.is_empty());
                ui.set_width(if menu {
                    // As wide as the longest title, within reason.
                    let longest = items.iter().map(|i| ui.painter().layout_no_wrap(i.label.clone(), theme::regular(12.5), t.text).size().x);
                    longest.fold(200.0_f32, f32::max).min(460.0) + 16.0
                } else if wide {
                    360.0
                } else {
                    280.0
                });
                for (i, item) in items.iter().enumerate().skip(first).take(shown) {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
                    let chosen = i == selected;
                    if response.clicked() {
                        picked = Some(i);
                    }
                    response.widget_info(|| {
                        let what = if menu { "Apply" } else { "Complete" };
                        egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, chosen, format!("{what} {}", item.label))
                    });
                    if chosen {
                        ui.painter().rect_filled(rect, 5.0, t.accent_soft);
                    }
                    ui.painter().with_clip_rect(rect).text(
                        rect.left_center() + egui::vec2(8.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        &item.label,
                        if menu { theme::regular(12.5) } else { theme::mono(12.5) },
                        if chosen { t.accent_text } else { t.text },
                    );
                    if !item.detail.is_empty() {
                        ui.painter().text(
                            rect.right_center() - egui::vec2(8.0, 0.0),
                            egui::Align2::RIGHT_CENTER,
                            &item.detail,
                            theme::regular(11.0),
                            t.text_faint,
                        );
                    }
                }
                // (The area is there, at one height, whenever a row in view has something to say: the popup's edge does not jump
                // while the selection moves among them, and a list of names has no empty box under it; a longer text scrolls.)
                if items.iter().skip(first).take(shown).any(|i| !i.info.is_empty()) {
                    ui.separator();
                    let info = items.get(selected).map_or("", |i| i.info.as_str());
                    egui::ScrollArea::vertical().id_salt("xmlcraft-completion-info").max_height(INFO_HEIGHT).auto_shrink([false, true]).show(
                        ui,
                        |ui| {
                            ui.set_min_height(INFO_HEIGHT);
                            let mut lines = info.lines();
                            if let Some(first) = lines.next() {
                                ui.add(egui::Label::new(egui::RichText::new(first).font(theme::mono(12.0)).color(t.text)).wrap());
                            }
                            let rest: Vec<&str> = lines.collect();
                            if !rest.is_empty() {
                                ui.add(egui::Label::new(egui::RichText::new(rest.join("\n")).font(theme::regular(11.5)).color(t.text_faint)).wrap());
                            }
                        },
                    );
                }
            });
    });
    (picked, area.response.rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_narrows_the_items_prefix_first() {
        let item = |l: &str| Item { also: None, info: String::new(), label: l.to_owned(), detail: String::new(), text: l.to_owned(), caret: l.len() };
        let items = vec![item("book"), item("notebook"), item("Boat"), item("title")];
        let labels = |v: Vec<Item>| v.into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(narrowed(items.clone(), "")), ["book", "notebook", "Boat", "title"]);
        assert_eq!(labels(narrowed(items.clone(), "bo")), ["book", "Boat", "notebook"], "prefixes first, then what contains it; any case");
        assert!(narrowed(items, "zz").is_empty());
    }
}
