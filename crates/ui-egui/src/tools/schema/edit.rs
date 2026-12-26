//! Changing the schema from its diagram: the row of controls under the canvas, the menu of a node and the keys of the tree. Each
//! change is a minimal edit (`xmlcraft_engine::xsd_edit`) of the schema document the node is written in, which is opened if it is
//! not, shown, and left unsaved.

use std::path::Path;

use xmlcraft_engine::schema_view::SchemaModel;
use xmlcraft_engine::xsd_edit::{self, Change, Compositor, Offers, Refusal};
use xmlcraft_schema_view::{ComponentKind, Expansion, Node, NodeKind, Place};

use super::{Asked, SchemaTool, same_location};
use crate::XmlCraftApp;
use crate::i18n::{fmt, tl};
use crate::kit::{self, PillKind};
use crate::widgets;

/// The height of the controls of the diagram.
const CONTROL: f32 = 28.0;

/// What can be done with a node, read from the schema as it was drawn.
#[derive(Clone, Debug, Default)]
pub(super) struct NodeOffers {
    offers: Offers,
    rename: bool,
}

impl NodeOffers {
    fn any(&self) -> bool {
        let o = &self.offers;
        o.occurs.is_some()
            || o.required.is_some()
            || o.compositor.is_some()
            || o.type_of.is_some()
            || o.add_element
            || o.add_attribute
            || o.add_compositor
            || o.remove
            || o.up
            || o.down
            || self.rename
    }
}

/// What a name is being typed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Added {
    Element,
    Attribute,
    /// An element of the schema itself.
    GlobalElement,
    /// A complex type of the schema.
    Type,
}

impl Added {
    fn label(self) -> &'static str {
        match self {
            Added::Element => tl!("Name of the new element"),
            Added::Attribute => tl!("Name of the new attribute"),
            Added::GlobalElement => tl!("Name of the new element of the schema"),
            Added::Type => tl!("Name of the new type"),
        }
    }

    fn change(self, name: String) -> Change {
        match self {
            Added::Element | Added::GlobalElement => Change::AddElement { name },
            Added::Attribute => Change::AddAttribute { name },
            Added::Type => Change::AddType { name },
        }
    }
}

/// The name being typed for something new, of the node `key` or (none) of the schema.
pub(super) struct Adding {
    key: Option<String>,
    what: Added,
    name: String,
    /// The keyboard goes to the field once, when it appears, and again after a name that was refused.
    focus: bool,
}

impl Adding {
    pub(super) fn new(key: Option<String>, what: Added) -> Self {
        Self { key, what, name: String::new(), focus: true }
    }

    pub(super) fn of_the_schema(&self) -> bool {
        self.key.is_none()
    }
}

/// The built-in types the type picker offers, the common ones first.
const BUILT_IN: [&str; 18] = [
    "string",
    "boolean",
    "decimal",
    "integer",
    "int",
    "long",
    "double",
    "date",
    "dateTime",
    "time",
    "anyURI",
    "token",
    "ID",
    "IDREF",
    "positiveInteger",
    "nonNegativeInteger",
    "base64Binary",
    "hexBinary",
];
const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";
/// The most types of the schema the picker offers.
const MAX_TYPES: usize = 500;

/// Another type for the element or attribute `node`: the built-in ones and those of the schema.
fn type_picker(ui: &mut egui::Ui, model: &SchemaModel, node: &Node, asked: &mut Asked) {
    let attribute = node.kind == NodeKind::Attribute;
    let now = node.type_label.clone().unwrap_or_else(|| "anyType".to_owned());
    choose(ui, tl!("Type"), &now, |ui| {
        let mut entry = |ui: &mut egui::Ui, label: &str, namespace: Option<String>, name: &str| {
            if ui.selectable_label(label == now, label).clicked() && label != now {
                asked.edit = Some((node.key.clone(), Change::SetType { namespace, name: name.to_owned() }));
            }
        };
        // Those of the schema first: they are what a person made them for. An attribute holds a value: a simple type.
        let kinds: &[ComponentKind] = if attribute { &[ComponentKind::SimpleType] } else { &[ComponentKind::ComplexType, ComponentKind::SimpleType] };
        for kind in kinds {
            for (_, component) in model.set.of_kind(*kind).take(MAX_TYPES) {
                let name = component.name.local.as_str();
                entry(ui, name, component.name.namespace.clone(), name);
            }
        }
        for name in BUILT_IN {
            entry(ui, &format!("xs:{name}"), Some(XSD_NAMESPACE.to_owned()), name);
        }
    });
}

/// Whether the schema document of `place` is one that can be written: the document itself, or a file.
fn writable(model: &SchemaModel, place: &Place) -> bool {
    model
        .locations
        .get(place.document)
        .is_some_and(|location| (model.own && place.document == 0) || !(location.starts_with("bundled:") || location.contains("://")))
}

/// Where a change of the content of `node` is made (its declaration), or of its use (where it is written in what holds it).
fn place_for(node: &Node, content: bool) -> Option<&Place> {
    if content { node.declaration.as_ref().or(node.used_at.as_ref()) } else { node.used_at.as_ref().or(node.declaration.as_ref()) }
}

fn offers_of(model: &SchemaModel, node: &Node) -> NodeOffers {
    let read = |content: bool| {
        let place = place_for(node, content).filter(|p| writable(model, p))?;
        let text = model.texts.get(place.document)?;
        xmlcraft_engine::guard(|| xsd_edit::offers(text, place.start)).ok()?.ok()
    };
    let usage = read(false).unwrap_or_default();
    let content = read(true).unwrap_or_default();
    NodeOffers {
        offers: Offers {
            add_element: content.add_element,
            add_attribute: content.add_attribute,
            add_compositor: content.add_compositor,
            type_of: content.type_of,
            ..usage
        },
        rename: !node.name.is_empty() && node.declaration.as_ref().is_some_and(|p| writable(model, p)),
    }
}

impl SchemaTool {
    /// What can be done with the selected node, kept while the schema and the selection stay.
    pub(super) fn offers_of_selected(&mut self) -> Option<NodeOffers> {
        let shown = self.shown.as_ref()?.key;
        let key = self.selected.clone()?;
        if let Some((of, at, offers)) = &self.offers
            && *of == shown
            && *at == key
        {
            return Some(offers.clone());
        }
        let model = self.model()?.clone();
        let offers = offers_of(&model, self.selected_node()?);
        self.offers = Some((shown, key, offers.clone()));
        Some(offers)
    }
}

fn words(why: &Refusal) -> String {
    match why {
        Refusal::TooLarge => tl!("The schema is too large to be changed this way.").to_owned(),
        Refusal::NotWellFormed => tl!("The schema is not well-formed XML. Correct it first.").to_owned(),
        Refusal::NotHere => tl!("That cannot be done with what is selected.").to_owned(),
        Refusal::Global => tl!("This is a component of its own: it has no number of occurrences and is not removed or moved here.").to_owned(),
        Refusal::Unchanged => tl!("It is so already.").to_owned(),
        Refusal::NamedType(name) => fmt(tl!("The content is that of the type {name}. Change the type."), &[("name", name)]),
        Refusal::Reference(name) => fmt(tl!("This refers to {name}. Change the declaration it refers to."), &[("name", name)]),
        Refusal::Group(name) => fmt(tl!("The content is that of the group {name}. Change the group."), &[("name", name)]),
        Refusal::SimpleContent => tl!("The type holds a value and no elements.").to_owned(),
        Refusal::NotAName => tl!("That is not a name. Start with a letter or an underscore; go on with letters, digits, . - and _.").to_owned(),
        Refusal::Taken => tl!("There is one with that name already.").to_owned(),
        Refusal::BadOccurs => tl!("The least number is more than the most.").to_owned(),
        Refusal::All => tl!("An all holds only elements, is the whole content and occurs at most once.").to_owned(),
        Refusal::Default => tl!("An attribute with a default is optional.").to_owned(),
        Refusal::NoSibling => tl!("There is nothing to change places with.").to_owned(),
        Refusal::OwnType => tl!("It has a type of its own, written inside it.").to_owned(),
        Refusal::NoPrefix(namespace) => {
            fmt(tl!("No prefix stands for the namespace {namespace} here. Declare one first."), &[("namespace", namespace)])
        }
    }
}

/// How often something occurs, in words.
fn occurs_words(occurs: (u32, Option<u32>)) -> String {
    match occurs {
        (1, Some(1)) => tl!("Once").to_owned(),
        (0, Some(1)) => tl!("Optional").to_owned(),
        (1, None) => tl!("One or more").to_owned(),
        (0, None) => tl!("Any number").to_owned(),
        (min, Some(max)) => fmt(tl!("{min} to {max}"), &[("min", &min.to_string()), ("max", &max.to_string())]),
        (min, None) => fmt(tl!("{min} or more"), &[("min", &min.to_string())]),
    }
}

/// A drop-down called `label` that shows `now`; `entries` fills it.
fn choose(ui: &mut egui::Ui, label: &str, now: &str, entries: impl FnOnce(&mut egui::Ui)) {
    ui.label(label);
    let response = egui::ComboBox::from_id_salt(("xmlcraft-schema", label)).selected_text(now).width(150.0).show_ui(ui, entries);
    widgets::name_for_assistive_technology(ui, &response.response, label);
    ui.end_row();
}

/// What the selected node can be changed to, or the field for the name of what is being added to it.
pub(super) fn controls(ui: &mut egui::Ui, tool: &mut SchemaTool, node: &Node, asked: &mut Asked) {
    if tool.adding.as_ref().is_some_and(|a| a.key.as_ref().is_some_and(|key| *key != node.key)) {
        tool.adding = None;
    }
    if tool.adding.as_ref().is_some_and(|a| !a.of_the_schema()) {
        name_field(ui, tool, asked);
        return;
    }
    let Some(found) = tool.offers_of_selected().filter(NodeOffers::any) else { return };
    let offers = &found.offers;
    let key = &node.key;
    let model = tool.model().cloned();
    let button = |ui: &mut egui::Ui, icon: &str, label: &str| widgets::ghost_button_sized(ui, icon, label, CONTROL).clicked();
    // Adding is what is done most: first, so that it is in sight in a small panel.
    if offers.add_element || offers.add_attribute || offers.add_compositor {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if offers.add_element && button(ui, "plus", tl!("Add element")) {
                asked.add = Some((Some(key.clone()), Added::Element));
            }
            if offers.add_attribute && button(ui, "plus", tl!("Add attribute")) {
                asked.add = Some((Some(key.clone()), Added::Attribute));
            }
            if offers.add_compositor {
                // The other kind than what it is put into: the one that changes something.
                let (kind, label) =
                    if node.kind == NodeKind::Choice { (Compositor::Sequence, tl!("Add sequence")) } else { (Compositor::Choice, tl!("Add choice")) };
                if button(ui, "plus", label) {
                    asked.edit = Some((key.clone(), Change::AddCompositor(kind)));
                }
            }
        });
    }
    ui.add_space(4.0);
    egui::Grid::new("xmlcraft-schema-values").num_columns(2).spacing(egui::vec2(8.0, 4.0)).show(ui, |ui| {
        if offers.type_of.is_some()
            && let Some(model) = &model
        {
            type_picker(ui, model, node, asked);
        }
        if let Some(now) = offers.occurs {
            choose(ui, tl!("Occurs"), &occurs_words(now), |ui| {
                for value in [(1, Some(1)), (0, Some(1)), (1, None), (0, None)] {
                    if ui.selectable_label(value == now, occurs_words(value)).clicked() && value != now {
                        asked.edit = Some((key.clone(), Change::Occurs { min: value.0, max: value.1 }));
                    }
                }
            });
        }
        if let Some(now) = offers.compositor {
            let words = |kind: Compositor| match kind {
                Compositor::Sequence => tl!("Sequence"),
                Compositor::Choice => tl!("Choice"),
                Compositor::All => tl!("All"),
            };
            choose(ui, tl!("Kind"), words(now), |ui| {
                for kind in Compositor::KINDS {
                    if ui.selectable_label(kind == now, words(kind)).clicked() && kind != now {
                        asked.edit = Some((key.clone(), Change::Compositor(kind)));
                    }
                }
            });
        }
    });
    if let Some(required) = offers.required {
        let mut on = required;
        if ui.add(widgets::checkbox(&mut on, tl!("Required"))).changed() {
            asked.edit = Some((key.clone(), Change::Required(on)));
        }
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if offers.up && button(ui, "chevron-up", tl!("Move up")) {
            asked.edit = Some((key.clone(), Change::Move { down: false }));
        }
        if offers.down && button(ui, "chevron-down", tl!("Move down")) {
            asked.edit = Some((key.clone(), Change::Move { down: true }));
        }
        if found.rename && button(ui, "text-cursor-input", tl!("Rename…")) {
            asked.rename = Some(key.clone());
        }
        if offers.remove && button(ui, "trash-2", tl!("Remove")) {
            asked.edit = Some((key.clone(), Change::Remove));
        }
    });
}

/// The field for the name of something new.
pub(super) fn name_field(ui: &mut egui::Ui, tool: &mut SchemaTool, asked: &mut Asked) {
    let Some(adding) = &mut tool.adding else { return };
    let label = adding.what.label();
    let mut cancel = false;
    ui.add_space(4.0);
    ui.label(label);
    let field = ui.add(widgets::line(&mut adding.name).desired_width(ui.available_width().min(260.0)));
    widgets::name_for_assistive_technology(ui, &field, label);
    if adding.focus {
        field.request_focus();
        adding.focus = false;
    }
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.horizontal(|ui| {
        let add = kit::pill_sized(ui, PillKind::Primary, None, tl!("Add"), CONTROL).clicked();
        cancel = kit::pill_sized(ui, PillKind::Secondary, None, tl!("Cancel"), CONTROL).clicked()
            || ((field.has_focus() || field.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)));
        if (entered || add) && !cancel {
            let change = adding.what.change(adding.name.trim().to_owned());
            match &adding.key {
                Some(key) => asked.edit = Some((key.clone(), change)),
                None => asked.global = Some(change),
            }
        }
    });
    if cancel {
        tool.adding = None;
    }
}

/// The menu of a node: what its controls offer.
pub(super) fn menu(ui: &mut egui::Ui, found: &NodeOffers, key: &str, asked: &mut Asked) {
    let offers = &found.offers;
    let entry = |ui: &mut egui::Ui, shown: bool, label: &str| {
        let chosen = shown && ui.button(label).clicked();
        if chosen {
            ui.close();
        }
        chosen
    };
    if entry(ui, true, tl!("Go to Declaration")) {
        asked.jump = Some((key.to_owned(), true));
    }
    if entry(ui, found.rename, tl!("Rename…")) {
        asked.rename = Some(key.to_owned());
    }
    if entry(ui, offers.add_element, tl!("Add Element…")) {
        asked.add = Some((Some(key.to_owned()), Added::Element));
    }
    if entry(ui, offers.add_attribute, tl!("Add Attribute…")) {
        asked.add = Some((Some(key.to_owned()), Added::Attribute));
    }
    if entry(ui, offers.up, tl!("Move Up")) {
        asked.edit = Some((key.to_owned(), Change::Move { down: false }));
    }
    if entry(ui, offers.down, tl!("Move Down")) {
        asked.edit = Some((key.to_owned(), Change::Move { down: true }));
    }
    if entry(ui, offers.remove, tl!("Remove")) {
        asked.edit = Some((key.to_owned(), Change::Remove));
    }
}

/// The keys that change the node `key` of the tree that has the keyboard.
pub(super) fn keys(ui: &mut egui::Ui, key: &str, asked: &mut Asked) {
    let pressed = |ui: &mut egui::Ui, modifiers: egui::Modifiers, key: egui::Key| ui.input_mut(|i| i.consume_key(modifiers, key));
    if pressed(ui, egui::Modifiers::ALT, egui::Key::ArrowUp) {
        asked.edit = Some((key.to_owned(), Change::Move { down: false }));
    } else if pressed(ui, egui::Modifiers::ALT, egui::Key::ArrowDown) {
        asked.edit = Some((key.to_owned(), Change::Move { down: true }));
    } else if pressed(ui, egui::Modifiers::NONE, egui::Key::Delete) || pressed(ui, egui::Modifiers::NONE, egui::Key::Backspace) {
        asked.edit = Some((key.to_owned(), Change::Remove));
    } else if pressed(ui, egui::Modifiers::NONE, egui::Key::Insert) {
        asked.add = Some((Some(key.to_owned()), Added::Element));
    }
}

impl XmlCraftApp {
    /// The open document (its index) of the schema document `place` is in, opened now if it is a file that is not, when it still
    /// holds there what was drawn; the status line says why not.
    pub(super) fn schema_document_of(&mut self, model: &SchemaModel, place: &Place) -> Option<usize> {
        let location = model.locations.get(place.document).cloned()?;
        let source = self.schema_tool.shown.as_ref().map(|s| s.doc);
        let open = self.session.documents().iter().find(|d| d.path().is_some_and(|p| same_location(&location, p))).map(xmlcraft_engine::Document::id);
        let target = match open {
            Some(id) => Some(id),
            // The schema is the document asked about itself.
            None if location.is_empty() || (model.own && place.document == 0) => source,
            None if location.starts_with("bundled:") || location.contains("://") => None,
            None => {
                if self.open_path(Path::new(&location)) {
                    self.session.active_document().map(xmlcraft_engine::Document::id)
                } else {
                    None
                }
            }
        };
        let Some(index) = target.and_then(|id| self.session.position_of(id)) else {
            self.status = fmt(tl!("The declaration is in {file}, which cannot be opened"), &[("file", &location)]);
            return None;
        };
        // The text may have changed since the schema was read: the place is only used where it still holds what it held.
        let read = model.texts.get(place.document).and_then(|t| t.get(place.start..place.end));
        let doc = self.session.document(index)?;
        let holds = doc.editor().buffer().slice(place.start..place.end).ok().map(|t| t.to_string());
        if read.is_none() || holds.as_deref() != read {
            self.status = tl!("The declaration has moved: the diagram is updated in a moment").to_owned();
            return None;
        }
        Some(index)
    }

    /// Make `change` to the node `key`, show the document it is made in with what changed selected, and keep the diagram on it.
    pub(super) fn change_schema_node(&mut self, key: &str, change: &Change) {
        let Some(model) = self.schema_tool.model().cloned() else { return };
        let node = self.schema_tool.drawn.as_ref().and_then(|d| d.diagram.find(key).and_then(|i| d.diagram.node(i))).cloned();
        let Some(node) = node else { return };
        let content = matches!(change, Change::AddElement { .. } | Change::AddAttribute { .. } | Change::AddCompositor(_) | Change::SetType { .. });
        let Some(place) = place_for(&node, content).cloned() else { return };
        if !writable(&model, &place) {
            self.status = tl!("This part of the schema is not in a file that can be changed.").to_owned();
            return;
        }
        // What is added is to be seen.
        if content && node.expansion == Expansion::Closed {
            self.schema_tool.toggle(key);
        }
        let Some(index) = self.schema_document_of(&model, &place) else { return };
        self.make_schema_change(&model, place.document, index, place.start, change);
    }

    /// Add a component to the schema that is shown.
    pub(super) fn change_schema(&mut self, change: &Change) {
        let Some(model) = self.schema_tool.model().cloned().filter(|m| m.own) else { return };
        let source = self.schema_tool.shown.as_ref().map(|s| s.doc);
        let Some(index) = source.and_then(|id| self.session.position_of(id)) else { return };
        let Some(text) = self.session.document(index).map(|d| d.editor().text()) else { return };
        match xmlcraft_engine::guard(|| xsd_edit::schema_root(&text)).ok().flatten() {
            Some(root) => self.make_schema_change(&model, 0, index, root, change),
            None => self.status = words(&Refusal::NotWellFormed),
        }
    }

    /// Make `change` at `at` of the open document `index`, which is the schema document `document` of `model`.
    fn make_schema_change(&mut self, model: &SchemaModel, document: usize, index: usize, at: usize, change: &Change) {
        let Some(doc) = self.session.document_mut(index) else { return };
        let text = doc.editor().text();
        let made = match xmlcraft_engine::guard(|| xsd_edit::change(&text, at, change)) {
            Ok(Ok(made)) => made,
            Ok(Err(why)) => {
                self.status = words(&why);
                if let Some(adding) = &mut self.schema_tool.adding {
                    adding.focus = true;
                }
                return;
            }
            Err(_) => {
                self.status = tl!("The schema could not be read.").to_owned();
                return;
            }
        };
        doc.editor_mut().break_undo_group();
        if !doc.editor_mut().apply_edits(&made.edits) {
            self.status = tl!("The text could not be changed.").to_owned();
            return;
        }
        doc.editor_mut().set_selection(made.select.start, made.select.end);
        let (id, version, head, name) = (doc.id(), doc.editor().version(), doc.editor().primary().head(), doc.name().to_owned());
        self.session.set_active(Some(index));
        self.schema_tool.adding = None;
        self.schema_tool.offers = None;
        self.schema_tool.read_now = true;
        self.schema_tool.seen_caret = Some((id, version, head));
        let location = model.locations.get(document).cloned().unwrap_or_default();
        self.schema_tool.select_after = Some((location, made.select.start));
        self.status = fmt(tl!("Changed {file}. Undo takes it back."), &[("file", &name)]);
    }
}
