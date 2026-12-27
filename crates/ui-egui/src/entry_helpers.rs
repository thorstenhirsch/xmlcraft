//! Entry Helpers: what the DTD or XML Schema allows at the caret (the elements that may come, the attributes of the element, the
//! entities), or what HTML does in a page that names neither, and a double click that puts the choice in the text.

use std::sync::Arc;

use egui::{Sense, vec2};
use xmlcraft_complete::{
    AttributeChoice, Choices, Declaration, ElementChoice, EntityChoice, attribute_snippet, choices_at, element_snippet, entity_snippet,
    rng_choices_at, rng_element_snippet, xsd_attribute_snippet, xsd_choices_at, xsd_element_snippet,
};
use xmlcraft_engine::doc_kind::DocKind;
use xmlcraft_engine::hover::Hover;
use xmlcraft_engine::html_choices;
use xmlcraft_engine::json_assist::{Insertion, Offers};
use xmlcraft_engine::language::{JsonFlavor, Language};
use xmlcraft_engine::rng_schemas::{RngAnswer, RngSchema};
use xmlcraft_engine::schema::Schema;
use xmlcraft_engine::xsd_schemas::{XsdAnswer, XsdSchema};
use xmlcraft_grammar::Grammar;
use xmlcraft_text::Edit;

use crate::i18n::tl;
use crate::outline::{MARGIN, TEXT};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, widgets};

/// Documents larger than this get no Entry Helpers: they are worked out from the whole text each time the caret moves.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Rows are as tall as the Outline's.
const ROW: f32 = crate::outline::ROW;
/// How many places' choices are kept.
const CACHED_PLACES: usize = 3;

/// The grammar of a document's DTD (or the XML Schema it names), and the choices worked out from it for one place in one version of the
/// text.
#[derive(Default)]
pub(crate) struct HelperState {
    /// The request the grammar answers (see `xmlcraft_engine::schema::key_of`).
    pub(crate) grammar_key: Option<u64>,
    pub(crate) grammar: Option<Arc<Grammar>>,
    /// The last request for a grammar: not asked again for the same DOCTYPE at the same place.
    pub(crate) requested_key: Option<u64>,
    /// The version of the text a request was last looked for in.
    pub(crate) checked_version: Option<u64>,
    /// The XML Schema the document names (a document with a DOCTYPE is checked against that), loaded; and why there is none, when the
    /// answer to the last request had none.
    pub(crate) xsd: Option<Arc<XsdSchema>>,
    pub(crate) xsd_error: Option<String>,
    /// The request `xsd` or `xsd_error` answers (see `xmlcraft_engine::xsd_schemas::xsd_key`), and the last request made.
    pub(crate) xsd_key: Option<u64>,
    pub(crate) requested_xsd_key: Option<u64>,
    /// How many requests for a schema were made for this document (what tests count).
    pub(crate) xsd_requests: usize,
    /// The RELAX NG schema the document names (or the one that ships for its root element's namespace), compiled; and why there is
    /// none. It answers when there is neither a DTD nor an XML Schema.
    pub(crate) rng: Option<Arc<RngSchema>>,
    pub(crate) rng_error: Option<String>,
    pub(crate) rng_key: Option<u64>,
    pub(crate) requested_rng_key: Option<u64>,
    /// The schema asked for last is one that ships with the app, which the document does not name.
    pub(crate) rng_shipped: bool,
    /// The choices at the last few places (the panel asks about the caret and completion about the `<` just typed: one entry would be
    /// evicted by the other and the text parsed again each time).
    cache: Vec<Cached>,
}

/// The choices at one place of one version of the text, from the grammar and the schema as they were.
struct Cached {
    version: u64,
    offset: usize,
    grammar_key: Option<u64>,
    xsd_key: Option<u64>,
    rng_key: Option<u64>,
    html: bool,
    choices: Option<Choices>,
}

impl HelperState {
    /// Forget what was asked for, so that the grammar and the schema are asked for again (what they are made from may have changed
    /// without the text having changed).
    pub(crate) fn forget_requests(&mut self) {
        self.requested_key = None;
        self.requested_xsd_key = None;
        self.requested_rng_key = None;
        self.checked_version = None;
        // The same key may now answer with other content (a catalog was added, the downloads were deleted).
        self.cache.clear();
    }

    /// Take the answer to a request for a grammar, if it is the answer to the last one asked: a DOCTYPE that was edited meanwhile has been
    /// asked for again, and the old answer would be the wrong grammar.
    pub(crate) fn accept(&mut self, schema: Schema) -> bool {
        if self.requested_key != Some(schema.key) {
            return false;
        }
        self.grammar_key = Some(schema.key);
        self.grammar = schema.grammar;
        // (The same request can be answered anew, when a file it reads was written.)
        self.cache.clear();
        true
    }

    /// Take the answer to a request for a schema, on the same terms.
    pub(crate) fn accept_xsd(&mut self, answer: XsdAnswer) -> bool {
        if self.requested_xsd_key != Some(answer.key) {
            return false;
        }
        self.xsd_key = Some(answer.key);
        self.cache.clear();
        match answer.schema {
            Ok(schema) => {
                self.xsd = Some(schema);
                self.xsd_error = None;
            }
            Err(why) => {
                self.xsd = None;
                self.xsd_error = Some(why);
            }
        }
        true
    }

    /// Take the answer to a request for a RELAX NG schema, on the same terms.
    pub(crate) fn accept_rng(&mut self, answer: RngAnswer) -> bool {
        if self.requested_rng_key != Some(answer.key) {
            return false;
        }
        self.rng_key = Some(answer.key);
        self.cache.clear();
        match answer.schema {
            Ok(schema) => {
                self.rng = Some(schema);
                self.rng_error = None;
            }
            Err(why) => {
                self.rng = None;
                self.rng_error = Some(why);
            }
        }
        true
    }

    /// No RELAX NG schema applies (any more): none is held.
    pub(crate) fn forget_rng(&mut self) {
        self.rng = None;
        self.rng_error = None;
        self.rng_key = None;
        self.requested_rng_key = None;
    }

    /// The document names no schema (any more): none is held.
    pub(crate) fn forget_xsd(&mut self) {
        self.xsd = None;
        self.xsd_error = None;
        self.xsd_key = None;
        self.requested_xsd_key = None;
    }

    /// The choices at `offset` of the text (version `version`), worked out again only when something they depend on changed. A DTD is
    /// what a document with a DOCTYPE is answered from; a schema, when there is none; HTML itself for a page that names neither
    /// (`html`, see [`plain_page`]).
    fn choices(&mut self, version: u64, offset: usize, html: bool, text: impl FnOnce() -> String) -> Option<&Choices> {
        let key = (version, offset, self.grammar_key, self.xsd_key, self.rng_key, html);
        let found = self.cache.iter().position(|c| (c.version, c.offset, c.grammar_key, c.xsd_key, c.rng_key, c.html) == key);
        let index = match found {
            Some(i) => i,
            None => {
                let choices = match (&self.grammar, &self.xsd, &self.rng) {
                    _ if html => {
                        let text = text();
                        (text.len() <= MAX_TEXT_BYTES).then(|| html_choices::choices_at(&text, offset))
                    }
                    (None, None, None) => None,
                    (grammar, xsd, rng) => {
                        let text = text();
                        (text.len() <= MAX_TEXT_BYTES).then(|| {
                            let root = xmlcraft_syntax::parse(&text).syntax();
                            match (grammar, xsd, rng) {
                                (Some(grammar), ..) => choices_at(&root, offset, grammar),
                                (None, Some(schema), _) => xsd_choices_at(&root, offset, schema),
                                (None, None, Some(schema)) => rng_choices_at(&root, offset, schema),
                                (None, None, None) => Choices::default(),
                            }
                        })
                    }
                };
                if self.cache.len() >= CACHED_PLACES {
                    self.cache.remove(0);
                }
                self.cache.push(Cached {
                    version,
                    offset,
                    grammar_key: self.grammar_key,
                    xsd_key: self.xsd_key,
                    rng_key: self.rng_key,
                    html,
                    choices,
                });
                self.cache.len() - 1
            }
        };
        self.cache.get(index).and_then(|c| c.choices.as_ref())
    }
}

impl XmlCraftApp {
    /// What the DTD (or the schema) allows at the caret of the document being shown, if one was read.
    pub(crate) fn helper_choices(&mut self) -> Option<Choices> {
        let caret = self.session.active_document()?.editor().primary().head();
        self.helper_choices_at(caret)
    }

    /// What the grammar allows at `offset` of the document being shown (not only at the caret: completion asks about the place of the `<`
    /// that was typed, which is where the element goes, while the caret is inside what is not yet a tag).
    pub(crate) fn helper_choices_at(&mut self, offset: usize) -> Option<Choices> {
        // (The text of a large document is not copied to find that it is too large.)
        let doc = self.session.active_document().filter(|doc| doc.editor().buffer().len() <= MAX_TEXT_BYTES)?;
        let (id, version) = (doc.id(), doc.editor().version());
        let html = self.views.get(&id).is_some_and(|view| plain_page(doc, view));
        let view = self.views.get_mut(&id)?;
        view.helpers.choices(version, offset, html, || doc.editor().text()).cloned()
    }

    /// What the grammar says of what a choice would put into the text: the same words as resting on it once it is there.
    fn choice_tip(&mut self, ctx: &egui::Context, what: &Insert, scope: &[Declaration]) -> Option<Hover> {
        let (replaced, snippet, name) = match what {
            Insert::Element(choice) => {
                let selection = self.session.active_document()?.editor().primary();
                (selection.start()..selection.end(), self.element_snippet_for(choice, scope)?, &choice.name)
            }
            Insert::Attribute { name, at, first_value, declare } => {
                let snippet = match declare {
                    Some(_) => xsd_attribute_snippet(name, first_value.as_deref(), declare.as_ref()),
                    None => attribute_snippet(name, first_value.as_deref()),
                };
                (*at..*at, snippet, name)
            }
            Insert::Name { text, what, info, also, .. } => {
                let documentation = (!info.is_empty()).then(|| info.clone());
                let mut facts = vec![what.clone()];
                // What else choosing it writes is said before it is chosen.
                if let Some((_, declaration)) = also {
                    facts.push(crate::i18n::fmt(tl!("also adds {what} to the root element"), &[("what", declaration.trim())]));
                }
                return Some(Hover { title: text.clone(), facts, values: Vec::new(), more_values: false, documentation });
            }
            Insert::Data { name, facts, documentation, .. } => {
                return (!facts.is_empty() || documentation.is_some()).then(|| Hover {
                    title: name.clone(),
                    facts: facts.clone(),
                    values: Vec::new(),
                    more_values: false,
                    documentation: documentation.clone(),
                });
            }
            // (An entity and a value are what their row says they are.)
            Insert::Entity(_) | Insert::Value(_) => return None,
        };
        let name_at = snippet.text.find(name.as_str())?;
        self.would_be_hover(ctx, replaced, &snippet.text, name_at)
    }

    /// Write a component's name in place of the one at the caret, with the namespace declaration it needs, as one step.
    fn insert_name(&mut self, replace: std::ops::Range<usize>, name: &str, also: Option<&(usize, String)>) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let editor = doc.editor_mut();
        if replace.start > replace.end || replace.end > editor.buffer().len() {
            return;
        }
        let mut edits = Vec::new();
        let mut added = 0;
        if let Some((at, text)) = also.filter(|(at, _)| *at <= replace.start) {
            edits.push(Edit::insert(*at, text.clone()));
            added = text.len();
        }
        let caret = replace.start + added + name.len();
        edits.push(Edit::replace(replace, name));
        if editor.apply_edits(&edits) {
            editor.set_selection(caret, caret);
            self.focus_editor = true;
        }
    }

    /// Put an element at the caret, with what its declaration requires when the option is on. `scope` are the namespace declarations at
    /// the caret (from the choices), for the names an XML Schema element is written with.
    pub(crate) fn insert_element(&mut self, choice: &ElementChoice, scope: &[Declaration]) {
        let Some(snippet) = self.element_snippet_for(choice, scope) else { return };
        self.insert_at_selection(snippet.text, snippet.caret);
    }

    /// What is written for `choice` at the caret: the element with what its declaration requires when the option is on.
    pub(crate) fn element_snippet_for(&self, choice: &ElementChoice, scope: &[Declaration]) -> Option<xmlcraft_complete::Snippet> {
        if self.on_plain_page() {
            return Some(html_choices::element_snippet(&choice.name));
        }
        match (self.active_grammar(), self.active_xsd()) {
            (Some(grammar), _) => Some(element_snippet(&grammar, &choice.name, self.entry_mandatory)),
            (None, Some(schema)) => Some(xsd_element_snippet(&schema, scope, choice, self.entry_mandatory)),
            (None, None) if self.active_rng().is_some() => Some(rng_element_snippet(&*self.active_rng()?, scope, choice, self.entry_mandatory)),
            (None, None) => None,
        }
    }

    fn on_plain_page(&self) -> bool {
        self.session.active_document().is_some_and(|doc| self.views.get(&doc.id()).is_some_and(|view| plain_page(doc, view)))
    }

    /// Put an entity reference at the caret.
    pub(crate) fn insert_entity(&mut self, name: &str) {
        let snippet = entity_snippet(name);
        self.insert_at_selection(snippet.text, snippet.caret);
    }

    /// Put text (a value the type of the element lists) at the caret, replacing the selection.
    pub(crate) fn insert_value(&mut self, value: &str) {
        let text = value.replace('&', "&amp;").replace('<', "&lt;");
        let caret = text.len();
        self.insert_at_selection(text, caret);
    }

    /// Add an attribute to the start tag of the element at `at` (the end of the name and the attributes already there), with the
    /// namespace declaration its name needs when it has one.
    pub(crate) fn insert_attribute(&mut self, name: &str, at: usize, first_value: Option<&str>, declare: Option<&Declaration>) {
        let html = self.on_plain_page();
        let snippet = match declare {
            Some(_) => xsd_attribute_snippet(name, first_value, declare),
            // (The values HTML lists for an attribute are suggestions: none is written for the person.)
            None if html => html_choices::attribute_snippet(name),
            None => attribute_snippet(name, first_value),
        };
        let Some(doc) = self.session.active_document_mut() else { return };
        let editor = doc.editor_mut();
        if at <= editor.buffer().len() && editor.apply_edits(&[Edit::insert(at, snippet.text)]) {
            let caret = at + snippet.caret;
            editor.set_selection(caret, caret);
            self.focus_editor = true;
        }
    }

    pub(crate) fn active_grammar(&self) -> Option<Arc<Grammar>> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.helpers.grammar.clone()
    }

    fn active_rng(&self) -> Option<Arc<RngSchema>> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.helpers.rng.clone()
    }

    fn active_xsd(&self) -> Option<Arc<XsdSchema>> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.helpers.xsd.clone()
    }

    /// Replace the selection (or insert at the caret) as one undoable step, and put the caret `caret` bytes into the new text.
    fn insert_at_selection(&mut self, text: String, caret: usize) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let editor = doc.editor_mut();
        let selection = editor.primary();
        let start = selection.start();
        if editor.apply_edits(&[Edit::replace(selection.start()..selection.end(), text)]) {
            editor.set_selection(start + caret, start + caret);
            self.focus_editor = true;
        }
    }
}

/// Put into a JSON or YAML document what was chosen of its schema, as one step.
fn insert_data(app: &mut XmlCraftApp, put: &Insertion) {
    let Some(doc) = app.session.active_document_mut() else { return };
    let editor = doc.editor_mut();
    if editor.apply_edits(&put.edits) {
        editor.set_selection(put.caret, put.caret);
        app.focus_editor = true;
    }
}

/// What a JSON Schema offers at the caret, as sections of rows: what the value may be, then what the object it is in may hold.
fn data_groups(offers: &Offers) -> Vec<Group> {
    let mut groups = Vec::new();
    if let Some((name, values)) = &offers.value {
        let title = if name.is_empty() { tl!("Values").to_owned() } else { crate::i18n::fmt(tl!("Values of {name}"), &[("name", name)]) };
        let entries = values
            .iter()
            .map(|v| Entry {
                name: v.label.clone(),
                // (That it is listed goes without saying; that it is the default or only an example does not.)
                detail: match v.source {
                    _ if v.current => Some(tl!("current").to_owned()),
                    "default" => Some(tl!("default").to_owned()),
                    "example" => Some(tl!("example").to_owned()),
                    _ => None,
                },
                mandatory: false,
                used: v.current,
                blocked: false,
                insert: (!v.current).then(|| Insert::Data { put: v.put.clone(), name: v.label.clone(), facts: Vec::new(), documentation: None }),
            })
            .collect();
        groups.push(Group { title, name: name.clone(), note: None, entries });
    }
    if let Some((name, members)) = &offers.object {
        let title = if name.is_empty() { tl!("Properties").to_owned() } else { crate::i18n::fmt(tl!("Properties of {name}"), &[("name", name)]) };
        let entries = members
            .iter()
            .map(|m| {
                let types = m.types.join(" | ");
                let values = m.values.join(" | ");
                let mut facts: Vec<String> = [&types, &values].into_iter().filter(|fact| !fact.is_empty()).cloned().collect();
                if m.deprecated {
                    facts.push(tl!("Deprecated").to_owned());
                }
                Entry {
                    name: m.name.clone(),
                    // (What may be written says more than its type.)
                    detail: if m.deprecated {
                        Some(tl!("Deprecated").to_owned())
                    } else {
                        [values, types].into_iter().find(|detail| !detail.is_empty())
                    },
                    mandatory: m.required,
                    used: m.present,
                    blocked: false,
                    insert: m.add.clone().map(|put| Insert::Data { put, name: m.name.clone(), facts, documentation: m.documentation.clone() }),
                }
            })
            .collect();
        groups.push(Group { title, name: name.clone(), note: nothing_if(members.is_empty()), entries });
    }
    groups
}

/// One row of a list: the name, with a mark for what is required, greyed when it is used already. A double click is what the row is for.
fn row(ui: &mut egui::Ui, entry: &Entry, selected: bool, scroll: bool) -> egui::Response {
    let &Entry { mandatory, used, blocked: faint, .. } = entry;
    let (name, detail) = (entry.name.as_str(), entry.detail.as_deref());
    let t = Tokens::get(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let label = if mandatory { format!("{name} (required)") } else { name.to_owned() };
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, !used, selected, label.clone()));
    if selected {
        ui.painter().rect_filled(rect, 0.0, t.accent_soft);
        if scroll {
            response.scroll_to_me(None);
        }
    } else if response.hovered() && !used {
        ui.painter().rect_filled(rect, 0.0, t.hover);
    }
    let color = if used || faint { t.text_faint } else { t.text };
    if mandatory {
        ui.painter().text(rect.left_center() + vec2(MARGIN + 6.0, 0.0), egui::Align2::CENTER_CENTER, "!", theme::semibold(12.0), t.accent);
    }
    let named = ui.painter().text(rect.left_center() + vec2(MARGIN + 16.0, 0.0), egui::Align2::LEFT_CENTER, name, theme::regular(TEXT), color);
    if let Some(detail) = detail {
        // What the name leaves free: a long list of values is cut short (the tip has it whole).
        let room = rect.right() - MARGIN - named.right() - 10.0;
        if room > 16.0 {
            let mut job = egui::text::LayoutJob::simple_singleline(detail.to_owned(), theme::regular(TEXT), t.text_faint);
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let galley = ui.painter().layout_job(job);
            let at = egui::pos2(rect.right() - MARGIN - galley.size().x, rect.center().y - galley.size().y / 2.0);
            ui.painter().galley(at, galley, t.text_faint);
        }
    }
    theme::focus_ring(ui, &response, rect.shrink(3.0), 4);
    response
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get(ui.ctx());
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 0)).show(ui, |ui| {
        ui.label(egui::RichText::new(text).font(theme::regular(12.0)).color(t.text_faint));
    });
}

/// Whether the interface fonts (Inter, and the icon font) have a glyph for `c`: Basic Latin, Latin-1, Latin Extended, Greek, Cyrillic,
/// the general punctuation of running text and the euro sign. What is not here is not drawn (a box, or a refusal in the tests).
fn drawable(c: char) -> bool {
    c.is_ascii_graphic()
        || c == ' '
        || ('\u{00A1}'..='\u{024F}').contains(&c)
        || ('\u{0370}'..='\u{03FF}').contains(&c)
        || ('\u{0400}'..='\u{04FF}').contains(&c)
        || ('\u{2010}'..='\u{2027}').contains(&c)
        || c == '\u{20AC}'
}

/// The text of an entity as it is shown beside its name: its first 24 characters, or nothing when one of them could not be drawn (the
/// XHTML DTD has some two hundred entities for symbols, which would be boxes).
pub(crate) fn shown_value(value: &str) -> Option<String> {
    let shown: String = value.chars().take(24).collect();
    (!shown.is_empty() && shown.chars().all(drawable)).then_some(shown)
}

/// What a click on a row asks for.
#[derive(Clone)]
enum Insert {
    Element(ElementChoice),
    Attribute {
        name: String,
        at: usize,
        first_value: Option<String>,
        declare: Option<Declaration>,
    },
    Entity(String),
    Value(String),
    /// A member or a value a JSON Schema offers: its edits, and what the tip says of it.
    Data {
        put: Insertion,
        name: String,
        facts: Vec<String>,
        documentation: Option<String>,
    },
    /// What a value of a schema names: written in place of the name there, with the declaration it needs.
    Name {
        replace: std::ops::Range<usize>,
        text: String,
        also: Option<(usize, String)>,
        what: String,
        info: String,
    },
}

/// What the panel says of a JSON or YAML document it has nothing to list for: that its schema is being read or could not be, or how one
/// is named. (Each way named here is one `json_validation` reads; Assign Schema writes the first two.)
fn data_note(ui: &mut egui::Ui, view: &crate::documents::DocView, language: Language, version: u64) {
    if let Some(reference) = view.data_schema.reference_if_current(version) {
        let name = crate::header::schema_label(&reference, None);
        if let Some(why) = &view.data_schema.error {
            widgets::empty_state(ui, 24.0, tl!("The schema could not be read"), why);
        } else if view.data_schema.set.is_none() {
            widgets::empty_state(ui, 24.0, tl!("Reading the schema…"), &name);
        } else {
            // (With a schema read there is a list, unless the text is too long to be read at every place.)
            widgets::empty_state(ui, 12.0, tl!("Nothing to show"), tl!("The document is too large for Entry Helpers."));
        }
        return;
    }
    let how = match language {
        Language::Yaml => tl!(
            "Assign Schema… in the Schema menu adds this comment at the top:\n# yaml-language-server: $schema=…\nCompletion and hover tips in the text then come from that schema."
        ),
        Language::Bson | Language::Json(JsonFlavor::Lines) => {
            tl!("A \"$schema\" member in the first object names a JSON Schema. Completion and hover tips in the text then come from it.")
        }
        _ => tl!(
            "Assign Schema… in the Schema menu adds a \"$schema\" member to the root object. Completion and hover tips in the text then come from that schema."
        ),
    };
    widgets::empty_state(ui, 24.0, tl!("No JSON Schema"), how);
}

/// What the panel has to say when there is nothing to list: the document has no DTD or schema, or it is still being read, or it is of a
/// kind that has neither.
fn waiting(ui: &mut egui::Ui, app: &XmlCraftApp, id: u64) -> bool {
    let Some(view) = app.views.get(&id) else { return true };
    let Some(doc) = app.session.active_document() else { return true };
    let language = doc.language();
    if language.is_data() {
        data_note(ui, view, language, doc.editor().version());
        return true;
    }
    if language == Language::XQuery {
        widgets::empty_state(ui, 24.0, tl!("Nothing to list here"), tl!("A query has no DTD or schema."));
        return true;
    }
    if app.active_doc_kind() == Some(DocKind::Dtd) {
        widgets::empty_state(ui, 24.0, tl!("Nothing to list here"), tl!("A DTD declares what XML documents may hold; this panel lists it in them."));
        return true;
    }
    if plain_page(doc, view) {
        return false;
    }
    let has_doctype = view.analysis.as_ref().is_some_and(|a| a.doctype.is_some());
    let has_hints = view.analysis.as_ref().is_some_and(|a| !a.schema_hints.is_empty());
    let helpers = &view.helpers;
    if has_doctype {
        if helpers.grammar.is_some() {
            return false;
        }
        // The answer to the last request is in, and there is no grammar in it: the DOCTYPE could not be read.
        if helpers.grammar_key.is_some() && helpers.grammar_key == helpers.requested_key {
            widgets::empty_state(ui, 24.0, tl!("No DTD to show"), tl!("The DOCTYPE is too large to be read."));
        } else {
            widgets::empty_state(ui, 24.0, tl!("Reading the DTD…"), "");
        }
        return true;
    }
    // A schema the document does not name but the app knows for its namespace is used, and when there is none it is the same as no schema.
    if helpers.xsd.is_some() {
        return false;
    }
    if has_hints {
        if helpers.xsd_key.is_some() && helpers.xsd_key == helpers.requested_xsd_key {
            widgets::empty_state(ui, 24.0, tl!("No schema to show"), helpers.xsd_error.as_deref().unwrap_or_default());
        } else {
            widgets::empty_state(ui, 24.0, tl!("Reading the schema…"), "");
        }
        return true;
    }
    if helpers.rng.is_some() {
        return false;
    }
    if view.analysis.as_ref().is_some_and(|a| a.relaxng.is_some()) {
        if helpers.rng_key.is_some() && helpers.rng_key == helpers.requested_rng_key {
            widgets::empty_state(ui, 24.0, tl!("No schema to show"), helpers.rng_error.as_deref().unwrap_or_default());
        } else {
            widgets::empty_state(ui, 24.0, tl!("Reading the schema…"), "");
        }
        return true;
    }
    widgets::empty_state(
        ui,
        24.0,
        tl!("No DTD or schema"),
        tl!("Add a DOCTYPE, or name a schema (Assign Schema… in the Schema menu), to see what the document allows."),
    );
    true
}

/// Whether the document is a page that names no DTD and no schema (`<!DOCTYPE html>` names none): HTML itself says what it may hold.
fn plain_page(doc: &xmlcraft_engine::Document, view: &crate::documents::DocView) -> bool {
    let names_a_dtd = || {
        view.analysis
            .as_ref()
            .and_then(|a| a.doctype.as_ref().map(|range| view.styler.shift_for(doc.editor()).map_range(range)))
            .is_some_and(|range| doc.editor().buffer().slice(range).is_ok_and(|text| !crate::header::is_bare_doctype(&text)))
    };
    doc.language().is_html() && !names_a_dtd() && view.analysis.as_ref().is_none_or(|a| a.schema_hints.is_empty())
}

/// One thing the panel offers.
struct Entry {
    name: String,
    detail: Option<String>,
    mandatory: bool,
    used: bool,
    /// Putting it at the caret would leave what follows with no place.
    blocked: bool,
    /// What choosing it does; none for what cannot be chosen (an attribute that is there already).
    insert: Option<Insert>,
}

/// A section of the panel.
struct Group {
    title: String,
    /// The name of the document that the title holds, or empty.
    name: String,
    /// Said under the heading when the grammar offers nothing here (whatever the filter says).
    note: Option<&'static str>,
    entries: Vec<Entry>,
}

/// What the grammar offers at the caret, as sections of rows.
/// In a start tag only the attributes are offered: no element can be written there, and a section that says "Nothing here" about
/// elements of an element the caret is not inside (its name not known as a parent) reads as if the grammar offered nothing at all.
fn groups_of(choices: &Choices) -> Vec<Group> {
    let mut groups = Vec::new();
    // Inside a start tag no element can go: the section is left out rather than headed by an element that is not there.
    if !choices.in_start_tag {
        // Where the root is written already there is no second one to write: said, rather than offered.
        let taken = choices.parent.is_none() && choices.root_written;
        groups.push(Group {
            title: choices
                .parent
                .as_deref()
                .map_or_else(|| tl!("Root element").to_owned(), |name| crate::i18n::fmt(tl!("Elements in {name}"), &[("name", name)])),
            name: choices.parent.clone().unwrap_or_default(),
            note: if taken { Some(tl!("The document has its root element.")) } else { nothing_if(choices.elements.is_empty()) },
            entries: choices
                .elements
                .iter()
                .filter(|_| !taken)
                .map(|c| Entry {
                    name: c.name.clone(),
                    detail: if c.blocked { Some(tl!("does not fit here").to_owned()) } else { c.empty.then(|| "EMPTY".to_owned()) },
                    mandatory: c.mandatory,
                    used: false,
                    blocked: c.blocked,
                    insert: Some(Insert::Element(c.clone())),
                })
                .collect(),
        });
    }
    if let Some(element) = &choices.element {
        groups.push(Group {
            title: crate::i18n::fmt(tl!("Attributes of {name}"), &[("name", element)]),
            name: element.clone(),
            note: nothing_if(choices.attributes.is_empty()),
            entries: choices
                .attributes
                .iter()
                .map(|AttributeChoice { name, mandatory, used, values, declare, .. }| Entry {
                    name: name.clone(),
                    detail: (!values.is_empty()).then(|| values.join(" | ")),
                    mandatory: *mandatory,
                    used: *used,
                    blocked: false,
                    insert: match (used, choices.attribute_at) {
                        (false, Some(at)) => {
                            Some(Insert::Attribute { name: name.clone(), at, first_value: values.first().cloned(), declare: declare.clone() })
                        }
                        _ => None,
                    },
                })
                .collect(),
        });
    }
    if !choices.values.is_empty()
        && let Some(element) = &choices.parent
    {
        groups.push(Group {
            title: crate::i18n::fmt(tl!("Values of {name}"), &[("name", element)]),
            name: element.clone(),
            note: None,
            entries: choices
                .values
                .iter()
                .map(|v| Entry {
                    name: v.clone(),
                    detail: None,
                    mandatory: false,
                    used: false,
                    blocked: false,
                    insert: Some(Insert::Value(v.clone())),
                })
                .collect(),
        });
    }
    if !choices.entities.is_empty() {
        groups.push(Group {
            title: tl!("Entities").to_owned(),
            name: String::new(),
            note: None,
            entries: choices
                .entities
                .iter()
                .map(|EntityChoice { name, value }| Entry {
                    name: format!("&{name};"),
                    detail: value.as_deref().and_then(shown_value),
                    mandatory: false,
                    used: false,
                    blocked: false,
                    insert: Some(Insert::Entity(name.clone())),
                })
                .collect(),
        });
    }
    groups
}

/// Keep what contains `filter` (which is lower case); with no filter, everything.
fn filter_groups(groups: &mut [Group], filter: &str) {
    if !filter.is_empty() {
        for group in groups {
            group.entries.retain(|e| e.name.to_lowercase().contains(filter));
        }
    }
}

/// Where in `groups` the entries that can be chosen are, in the order they are shown.
fn choosable(groups: &[Group]) -> Vec<(usize, usize)> {
    groups
        .iter()
        .enumerate()
        .flat_map(|(g, group)| group.entries.iter().enumerate().filter(|(_, e)| e.insert.is_some() && !e.used).map(move |(i, _)| (g, i)))
        .collect()
}

pub(crate) const FILTER_ID: &str = "xmlcraft-entry-filter";

pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let Some(doc) = app.session.active_document() else {
        hint(ui, tl!("What the DTD or the schema allows at the cursor appears here."));
        return;
    };
    let id = doc.id();
    // A request for the keyboard is for this frame only: when the lists cannot be shown yet it is dropped, not kept for later.
    let focus_filter = std::mem::take(&mut app.entry_focus);
    let data = app.data_offers();
    if data.is_none() && waiting(ui, app, id) {
        return;
    }
    // (A page has no declarations that require content.)
    if data.is_none() && !app.on_plain_page() {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 4)).show(ui, |ui| {
            ui.add(widgets::checkbox(&mut app.entry_mandatory, tl!("Insert required content")));
        });
    }
    // (Said, so that an offer is not taken for a check: nothing is validated against a schema the document does not name.)
    let shipped = app
        .views
        .get(&id)
        .is_some_and(|v| v.helpers.rng.is_some() && v.helpers.rng_shipped && v.helpers.grammar.is_none() && v.helpers.xsd.is_none());
    if shipped {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 2)).show(ui, |ui| {
            let note = tl!("From the schema that ships with XmlCraft. The document names none, so it is not checked against it.");
            ui.add(egui::Label::new(egui::RichText::new(note).small().weak()).wrap());
        });
    }
    let filter = app.entry_filter.trim().to_lowercase();
    let mut scope = Vec::new();
    let mut groups = if let Some(offers) = &data {
        let groups = data_groups(offers);
        if groups.is_empty() {
            let text = tl!("Put the cursor in an object or on a value to see what the schema allows there.");
            widgets::empty_state(ui, 24.0, tl!("Nothing to list here"), text);
            return;
        }
        groups
    } else {
        let Some(choices) = app.helper_choices() else {
            widgets::empty_state(ui, 12.0, tl!("Nothing to show"), tl!("The document is too large for Entry Helpers."));
            return;
        };
        let mut groups = groups_of(&choices);
        scope = choices.scope;
        // In a schema, what the value at the caret may name comes first.
        if let Some(values) = app.reference_values() {
            let entries = values
                .items
                .iter()
                .map(|item| Entry {
                    name: item.text.clone(),
                    detail: Some(item.detail.clone()),
                    mandatory: false,
                    used: false,
                    blocked: false,
                    insert: Some(Insert::Name {
                        replace: values.replace.clone(),
                        text: item.text.clone(),
                        also: item.also.clone(),
                        what: item.detail.clone(),
                        info: item.info.clone(),
                    }),
                })
                .collect();
            let title = crate::i18n::fmt(tl!("Values for {name}"), &[("name", &values.attribute)]);
            groups.insert(0, Group { title, name: values.attribute.clone(), note: nothing_if(values.items.is_empty()), entries });
        }
        groups
    };
    filter_groups(&mut groups, &filter);
    let order = choosable(&groups);
    app.entry_selected = app.entry_selected.min(order.len().saturating_sub(1));
    // The keys of the filter field: up and down choose, Enter inserts the one chosen, Escape clears the filter and goes back to the text.
    let field_id = egui::Id::unique(FILTER_ID);
    let had_focus = ui.memory(|m| m.has_focus(field_id));
    let mut moved = false;
    let mut escape = false;
    if had_focus {
        let (down, up) =
            ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)));
        if down && !order.is_empty() {
            app.entry_selected = (app.entry_selected + 1) % order.len();
            moved = true;
        }
        if up && !order.is_empty() {
            app.entry_selected = (app.entry_selected + order.len() - 1) % order.len();
            moved = true;
        }
    }
    let mut insert = None;
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 0)).show(ui, |ui| {
        let before = app.entry_filter.clone();
        let width = ui.available_width();
        let field = crate::outline::compact_filter(ui, &mut app.entry_filter, field_id, tl!("Filter Entry Helpers"), width);
        if focus_filter {
            field.request_focus();
        }
        if app.entry_filter != before {
            app.entry_selected = 0;
        }
        // A single-line field gives up the keyboard at Escape, in the frame of the key.
        escape = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            insert = order.get(app.entry_selected).and_then(|(g, i)| groups.get(*g)?.entries.get(*i)?.insert.clone());
            if insert.is_some() {
                app.entry_filter.clear();
                app.entry_selected = 0;
            }
        }
    });
    if escape {
        app.entry_filter.clear();
        app.entry_selected = 0;
        app.focus_editor = true;
    }
    let selected = order.get(app.entry_selected).copied();
    let mut clear_filter = false;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (g, group) in groups.iter().enumerate() {
            if !filter.is_empty() && group.entries.is_empty() {
                continue;
            }
            section(ui, &group.title, &group.name, group.note);
            for (i, entry) in group.entries.iter().enumerate() {
                let chosen = selected == Some((g, i)) && had_focus;
                let mut response = row(ui, entry, chosen, moved);
                if response.hovered() {
                    let tip = entry.insert.as_ref().and_then(|what| app.choice_tip(&ui.ctx().clone(), what, &scope));
                    if tip.is_some() || entry.blocked {
                        let blocked = entry.blocked;
                        response = response.on_hover_ui(|ui| {
                            ui.set_max_width(320.0);
                            if let Some(tip) = &tip {
                                crate::hover_help::show(ui, tip);
                            }
                            if blocked {
                                let why = tl!("Put here, what follows would have no place. It can still replace a selection.");
                                ui.label(egui::RichText::new(why).font(theme::regular(12.0)).color(Tokens::get(ui.ctx()).text_muted));
                            }
                        });
                    }
                }
                if response.double_clicked()
                    && let Some(what) = &entry.insert
                {
                    insert = Some(what.clone());
                    clear_filter = true;
                }
            }
        }
        if !filter.is_empty() && groups.iter().all(|g| g.entries.is_empty()) {
            widgets::empty_state(ui, 12.0, tl!("No match"), tl!("Nothing offered here contains that."));
        }
    });
    if clear_filter {
        app.entry_filter.clear();
        app.entry_selected = 0;
    }
    match insert {
        Some(Insert::Element(choice)) => app.insert_element(&choice, &scope),
        Some(Insert::Name { replace, text, also, .. }) => app.insert_name(replace, &text, also.as_ref()),
        Some(Insert::Attribute { name, at, first_value, declare }) => app.insert_attribute(&name, at, first_value.as_deref(), declare.as_ref()),
        Some(Insert::Entity(name)) => app.insert_entity(&name),
        Some(Insert::Value(value)) => app.insert_value(&value),
        Some(Insert::Data { put, .. }) => insert_data(app, &put),
        None => {}
    }
}

fn nothing_if(empty: bool) -> Option<&'static str> {
    empty.then(|| tl!("Nothing here"))
}

/// A section heading, with a note when there is nothing in it.
fn section(ui: &mut egui::Ui, title: &str, name: &str, note: Option<&str>) {
    let t = Tokens::get(ui.ctx());
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 0)).show(ui, |ui| {
        widgets::section_title_naming(ui, title, name);
        if let Some(note) = note {
            ui.label(egui::RichText::new(note).font(theme::regular(TEXT)).color(t.text_muted));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_value_of_an_entity_is_shown_when_it_can_be_drawn() {
        assert_eq!(shown_value("text").as_deref(), Some("text"));
        assert_eq!(shown_value("© 2026 é").as_deref(), Some("© 2026 é"));
        assert_eq!(shown_value("Ωμέγα и €").as_deref(), Some("Ωμέγα и €"));
        assert_eq!(shown_value(&"x".repeat(40)).map(|s| s.len()), Some(24), "the first 24 characters");
        // Not drawn: a symbol outside the fonts, a non-breaking space, a control character, nothing at all.
        for undrawable in ["\u{2118}", "a\u{2211}b", "\u{00A0}", "a\u{0007}", "", "\u{1F600}"] {
            assert_eq!(shown_value(undrawable), None, "{undrawable:?}");
        }
        // The cut is made before the check: a symbol past the 24th character is not looked at.
        assert_eq!(shown_value(&format!("{}\u{2118}", "x".repeat(24))).map(|s| s.len()), Some(24));
    }

    #[test]
    fn in_a_start_tag_only_the_attributes_are_a_section() {
        let attribute = AttributeChoice {
            name: "currencyCodeListVersionID".into(),
            mandatory: false,
            used: false,
            values: Vec::new(),
            list: false,
            declare: None,
        };
        let mut choices = Choices {
            parent: None,
            element: Some("cbc:PayableAmount".into()),
            attributes: vec![attribute],
            in_start_tag: true,
            ..Choices::default()
        };
        let titles = |c: &Choices| groups_of(c).iter().map(|g| (g.title.clone(), g.note.is_some())).collect::<Vec<_>>();
        assert_eq!(titles(&choices), [("Attributes of cbc:PayableAmount".to_owned(), false)]);
        // In the content, what may come there is a section too.
        choices.in_start_tag = false;
        choices.parent = Some("cbc:PayableAmount".into());
        assert_eq!(titles(&choices).first(), Some(&("Elements in cbc:PayableAmount".to_owned(), true)));
    }

    #[test]
    fn the_choices_at_a_few_places_are_kept_so_that_two_askers_do_not_evict_each_other() {
        let mut state = HelperState::default();
        let _ = state.choices(1, 0, false, String::new);
        let _ = state.choices(1, 0, false, String::new);
        assert_eq!(state.cache.len(), 1, "the same place is worked out once");
        let _ = state.choices(1, 5, false, String::new);
        let _ = state.choices(1, 0, false, String::new);
        assert_eq!(state.cache.len(), 2, "two places are both kept");
        for offset in 10..20 {
            let _ = state.choices(1, offset, false, String::new);
        }
        assert_eq!(state.cache.len(), CACHED_PLACES, "and no more than a few");
    }

    #[test]
    fn asking_again_for_a_schema_forgets_the_choices_worked_out_from_the_old_one() {
        let mut state = HelperState::default();
        let _ = state.choices(1, 0, false, String::new);
        assert!(!state.cache.is_empty(), "the choices at this place are kept");
        state.forget_requests();
        assert!(state.cache.is_empty(), "the same key may now stand for other content: they are worked out again");
    }

    #[test]
    fn only_the_answer_to_the_last_request_is_taken() {
        let mut state = HelperState { requested_key: Some(2), ..HelperState::default() };
        let grammar = Some(Arc::new(Grammar::new(xmlcraft_grammar::SchemaKind::Dtd)));
        assert!(!state.accept(Schema { key: 1, grammar: grammar.clone(), consulted: Vec::new() }), "an older request");
        assert!(state.grammar.is_none() && state.grammar_key.is_none());
        assert!(state.accept(Schema { key: 2, grammar, consulted: Vec::new() }));
        assert!(state.grammar.is_some() && state.grammar_key == Some(2));
        // A DOCTYPE that cannot be read replaces the grammar with none.
        state.requested_key = Some(3);
        assert!(state.accept(Schema { key: 3, grammar: None, consulted: Vec::new() }));
        assert!(state.grammar.is_none() && state.grammar_key == Some(3));
    }

    #[test]
    fn only_the_answer_to_the_last_request_for_a_schema_is_taken() {
        let mut state = HelperState { requested_xsd_key: Some(2), ..HelperState::default() };
        let schema = || {
            Ok(Arc::new(
                xmlcraft_xsd::assemble(&xmlcraft_xsd::load(
                    "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"/>",
                    "",
                    &mut xmlcraft_xsd::NoLoader,
                ))
                .schema,
            ))
        };
        assert!(!state.accept_xsd(XsdAnswer { key: 1, schema: schema(), consulted: Vec::new() }), "an older request");
        assert!(state.xsd.is_none() && state.xsd_key.is_none());
        assert!(state.accept_xsd(XsdAnswer { key: 2, schema: schema(), consulted: Vec::new() }));
        assert!(state.xsd.is_some() && state.xsd_key == Some(2) && state.xsd_error.is_none());
        // A schema that cannot be loaded replaces the one there was, and says why.
        state.requested_xsd_key = Some(3);
        assert!(state.accept_xsd(XsdAnswer { key: 3, schema: Err("it is gone".to_owned()), consulted: Vec::new() }));
        assert!(state.xsd.is_none() && state.xsd_key == Some(3) && state.xsd_error.as_deref() == Some("it is gone"));
        // The document stops naming one: nothing is held.
        state.forget_xsd();
        assert!((state.xsd.is_none(), state.xsd_key, state.requested_xsd_key, state.xsd_error.is_none()) == (true, None, None, true));
    }
}
