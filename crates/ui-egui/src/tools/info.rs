//! Info, the tool window that says what the schema says about what the caret is on: the element or attribute of a document, or the
//! declaration written there in a schema document. It follows the caret. The schema is the one the Schema window reads (the two
//! share it), and the facts are those of `xmlcraft_engine::schema_info`; a link goes to a declaration, and the diagram can be
//! opened with the element selected.

use std::sync::Arc;

use egui::{RichText, vec2};
use xmlcraft_engine::schema_info::{NoInfo, SchemaInfo, info_at};
use xmlcraft_engine::schema_view::SchemaModel;
use xmlcraft_engine::validation::DeclarationPlace;
use xmlcraft_schema_view::{Info, NodeKind, Place};

use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::tools;
use crate::{XmlCraftApp, widgets};

/// How long the caret is left alone before what it is on is looked up, in seconds.
const DEBOUNCE: f64 = 0.12;
/// The largest document that is looked into.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// What was looked up last: the document, its version, the caret and the schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Looked {
    document: u64,
    version: u64,
    offset: usize,
    model: usize,
}

/// The state of the Info tool window. A hidden tool keeps it.
#[derive(Debug, Default)]
pub(crate) struct InfoTool {
    seen: Option<Looked>,
    due: Option<(f64, Looked)>,
    answer: Option<Result<SchemaInfo, NoInfo>>,
}

impl InfoTool {
    /// What the tool shows, for `ui.state`.
    pub(crate) fn state(&self) -> serde_json::Value {
        match &self.answer {
            Some(Ok(found)) => serde_json::json!({
                "kind": found.info.kind.name(),
                "name": found.info.name,
                "type": found.info.type_label,
                "occurs": found.info.occurs,
            }),
            Some(Err(why)) => serde_json::json!({ "nothing": why.to_string() }),
            None => serde_json::Value::Null,
        }
    }
}

/// What a frame of the tool asked the app for.
enum Asked {
    Declaration(Place),
    Diagram,
}

impl XmlCraftApp {
    /// Look up what the caret is on, when it or the schema moved.
    fn refresh_info(&mut self, ctx: &egui::Context, model: &Arc<SchemaModel>, source: u64) {
        let Some(doc) = self.session.active_document() else { return };
        let looked =
            Looked { document: doc.id(), version: doc.editor().version(), offset: doc.editor().primary().head(), model: Arc::as_ptr(model) as usize };
        if self.info_tool.seen == Some(looked) {
            self.info_tool.due = None;
            return;
        }
        let now = ctx.input(|i| i.time);
        match self.info_tool.due {
            Some((due, wanted)) if wanted == looked => {
                if now < due {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
                    return;
                }
            }
            // The first thing looked up is shown at once; after that a caret on its way somewhere is waited for.
            _ if self.info_tool.seen.is_some() => {
                self.info_tool.due = Some((now + DEBOUNCE, looked));
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEBOUNCE));
                return;
            }
            _ => {}
        }
        self.info_tool.due = None;
        self.info_tool.seen = Some(looked);
        let own = model.own && looked.document == source;
        let written_in = if own { Some(0) } else { doc.path().and_then(|p| model.locations.iter().position(|l| tools::schema::same_location(l, p))) };
        let answer = if doc.editor().buffer().len() > MAX_BYTES {
            Err(NoInfo::TooLarge)
        } else {
            let text = doc.editor().text();
            xmlcraft_engine::guard(|| info_at(model, &text, looked.offset, written_in)).unwrap_or_else(|message| {
                log::error!("looking up the schema information failed: {message}");
                Err(NoInfo::NoDeclarationHere)
            })
        };
        self.info_tool.answer = Some(answer);
    }

    /// Show `place` of a schema document of `model`.
    fn go_to_schema_place(&mut self, model: &SchemaModel, place: &Place, source: u64) {
        let (Some(location), Some(text)) = (model.locations.get(place.document), model.texts.get(place.document)) else { return };
        if !location.is_empty() {
            let declaration = DeclarationPlace { file: Some(location.clone()), range: place.start..place.end, text: Some(text.clone()) };
            self.show_declaration(&declaration);
            return;
        }
        // A schema that was never saved is the document itself.
        let Some(index) = self.session.position_of(source) else { return };
        let holds = self
            .session
            .document(index)
            .and_then(|d| d.editor().buffer().slice(place.start..place.end).ok().map(|s| s.to_string()))
            .is_some_and(|there| text.get(place.start..place.end) == Some(there.as_str()));
        self.session.set_active(Some(index));
        if holds {
            self.jump_to(place.start..place.end);
        } else {
            self.status = tl!("The declaration has moved: the information is updated in a moment").to_owned();
        }
    }
}

/// The body of the Info panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let Some(bound) = tools::bound(app) else {
        kit::tool_body(ui, false, |ui| {
            tools::needs(ui, tl!("Nothing to describe"), tl!("Open an XML document that names a schema, or an XML Schema."));
        });
        return;
    };
    if !bound.xml {
        kit::tool_body(ui, false, |ui| {
            tools::bound_line(ui, &bound.name);
            tools::needs(ui, tl!("This is not XML"), tl!("The Info window says what an XML Schema says about an element or attribute."));
        });
        return;
    }
    let Some(source) = app.schema_source() else { return };
    app.schema_tool.keep(source);
    app.update_schema_model(ui.ctx(), source);
    let name = if source == bound.id {
        bound.name.clone()
    } else {
        app.session.position_of(source).and_then(|i| app.session.document(i)).map(|d| d.name().to_owned()).unwrap_or_default()
    };
    let model = match app.schema_tool.model_of(source) {
        Some(Ok(model)) => model.clone(),
        other => {
            let failure = other.and_then(|m| m.as_ref().err()).cloned();
            app.info_tool.answer = None;
            app.info_tool.seen = None;
            let mut assign = false;
            kit::tool_body(ui, false, |ui| {
                tools::bound_line(ui, &name);
                match &failure {
                    Some(why) => {
                        ui.add_space(kit::GAP);
                        kit::banner(ui, Tone::Warn, &tools::schema::sentence(why));
                        ui.add_space(kit::GAP);
                        assign = kit::pill_sized(ui, kit::PillKind::Secondary, Some("book-open"), tl!("Assign Schema…"), kit::TOOL_CONTROL).clicked();
                    }
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tl!("Reading the schema…"));
                        });
                    }
                }
            });
            if assign {
                app.execute("xml.assign_schema");
            }
            return;
        }
    };
    app.refresh_info(ui.ctx(), &model, source);
    let mut asked = None;
    let answer = app.info_tool.answer.as_ref();
    kit::tool_body(ui, true, |ui| {
        let subject = if source == bound.id {
            bound.name.clone()
        } else {
            fmt(tl!("{file} (schema of {document})"), &[("file", &bound.name), ("document", &name)])
        };
        tools::bound_line(ui, &subject);
        match answer {
            Some(Ok(found)) => facts(ui, found, &mut asked),
            Some(Err(why)) => nothing(ui, why),
            None => {
                ui.spinner();
            }
        }
    });
    match asked {
        Some(Asked::Declaration(place)) => app.go_to_schema_place(&model, &place, source),
        Some(Asked::Diagram) => {
            if let Some(Ok(found)) = &app.info_tool.answer {
                let (component, state, key) = (found.component, found.state.clone(), found.key.clone());
                let caret = app.session.active_document().map(|d| (d.id(), d.editor().version(), d.editor().primary().head()));
                if app.show_tool(crate::Panel::Schema) {
                    app.schema_tool.show_node(component, &state, &key, caret);
                }
            }
        }
        None => {}
    }
}

/// The empty state for a place the schema says nothing about.
fn nothing(ui: &mut egui::Ui, why: &NoInfo) {
    let (title, hint) = match why {
        NoInfo::NotInAnElement => (tl!("No element here"), tl!("Put the caret in an element.").to_owned()),
        NoInfo::NotDeclared { name, inside: Some(inside) } => {
            (tl!("Not in the schema"), fmt(tl!("The schema declares no element <{name}> in <{inside}>."), &[("name", name), ("inside", inside)]))
        }
        NoInfo::NotDeclared { name, inside: None } => {
            (tl!("Not in the schema"), fmt(tl!("The schema declares no element <{name}>."), &[("name", name)]))
        }
        NoInfo::AttributeNotDeclared { name, element } => {
            (tl!("Not in the schema"), fmt(tl!("The schema declares no attribute {name} for <{element}>."), &[("name", name), ("element", element)]))
        }
        NoInfo::AttributeUnchecked { name, element } => (
            tl!("Let in by a wildcard"),
            fmt(tl!("<{element}> takes {name} by a wildcard, and no schema document declares it."), &[("name", name), ("element", element)]),
        ),
        NoInfo::BuiltInAttribute { name } => {
            (tl!("Part of XML Schema"), fmt(tl!("{name} belongs to XML Schema instances, not to this schema."), &[("name", name)]))
        }
        NoInfo::NoDeclarationHere => {
            (tl!("No declaration here"), tl!("Put the caret in the declaration of an element, attribute, type or group.").to_owned())
        }
        NoInfo::TooDeep => (tl!("Too deep"), tl!("This element is nested more deeply than the schema is followed.").to_owned()),
        NoInfo::TooLarge => (tl!("Too large"), tl!("This document is too large to look into.").to_owned()),
    };
    tools::needs(ui, title, &hint);
}

/// What a kind of node is called.
fn kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Element => tl!("element"),
        NodeKind::Attribute => tl!("attribute"),
        NodeKind::ComplexType => tl!("complex type"),
        NodeKind::SimpleType => tl!("simple type"),
        NodeKind::Group => tl!("group"),
        NodeKind::AttributeGroup => tl!("attribute group"),
        _ => tl!("part"),
    }
}

fn muted(ui: &egui::Ui, text: &str) -> RichText {
    let t = Tokens::get(ui.ctx());
    RichText::new(text).font(theme::regular(11.5)).color(t.text_muted)
}

fn mono(ui: &egui::Ui, text: &str) -> RichText {
    let t = Tokens::get(ui.ctx());
    RichText::new(text).font(theme::mono(12.0)).color(t.text)
}

/// A name that goes to its declaration when there is one to go to.
fn linked_name(ui: &mut egui::Ui, text: RichText, what: &str, place: Option<&Place>, asked: &mut Option<Asked>) {
    match place {
        Some(place) => {
            let response = ui.add(egui::Link::new(text));
            let said = fmt(tl!("Go to the declaration of {what}"), &[("what", what)]);
            widgets::name_for_assistive_technology(ui, &response, &said);
            if response.on_hover_text(said).clicked() {
                *asked = Some(Asked::Declaration(place.clone()));
            }
        }
        None => {
            ui.label(text);
        }
    }
}

fn paragraph(ui: &mut egui::Ui, text: RichText) {
    ui.add(egui::Label::new(text).wrap().selectable(true));
}

fn facts(ui: &mut egui::Ui, found: &SchemaInfo, asked: &mut Option<Asked>) {
    let t = Tokens::get(ui.ctx());
    let info = &found.info;
    ui.add_space(kit::GAP);
    ui.horizontal_wrapped(|ui| {
        kit::chip(ui, Tone::Accent, None, kind_name(info.kind), false);
        let title = if info.kind == NodeKind::Attribute { format!("@{}", info.name) } else { info.name.clone() };
        ui.add(egui::Label::new(RichText::new(title).font(theme::semibold(16.0)).color(t.text)).wrap().selectable(true));
    });
    let namespace = match &info.namespace {
        Some(namespace) => fmt(tl!("namespace {namespace}"), &[("namespace", namespace)]),
        None => tl!("no namespace").to_owned(),
    };
    paragraph(ui, muted(ui, &namespace));
    if let Some(element) = &found.element {
        paragraph(ui, muted(ui, &fmt(tl!("of <{element}>"), &[("element", element)])));
    }
    for how in &found.how {
        ui.add_space(4.0);
        kit::banner(ui, Tone::Neutral, &tools::schema::sentence(&how.to_string()));
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if let Some(place) = &info.declaration
            && widgets::ghost_button_sized(ui, "file-code", tl!("Declaration"), 26.0).on_hover_text(tl!("Go to the declaration")).clicked()
        {
            *asked = Some(Asked::Declaration(place.clone()));
        }
        if widgets::ghost_button_sized(ui, "book-open", tl!("Diagram"), 26.0).on_hover_text(tl!("Show it in the content model diagram")).clicked() {
            *asked = Some(Asked::Diagram);
        }
    });
    if let Some(text) = &info.documentation {
        kit::section(ui, tl!("Documentation"), |ui| paragraph(ui, RichText::new(text).font(theme::regular(12.5)).color(t.text)));
    }
    type_section(ui, info, asked);
    occurrence_section(ui, info);
    values_section(ui, info, asked);
    if let Some(content) = &info.content {
        kit::section(ui, tl!("Content"), |ui| paragraph(ui, mono(ui, content)));
    }
    attributes_section(ui, info, asked);
    if !info.notes.is_empty() {
        kit::section(ui, tl!("Also"), |ui| {
            for (name, value) in &info.notes {
                ui.horizontal_wrapped(|ui| {
                    ui.label(muted(ui, name));
                    paragraph(ui, RichText::new(value).font(theme::regular(12.0)).color(t.text));
                });
            }
        });
    }
}

fn type_section(ui: &mut egui::Ui, info: &Info, asked: &mut Option<Asked>) {
    if info.bases.is_empty() && info.type_label.is_none() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    kit::section(ui, tl!("Type"), |ui| {
        // The types the schema defines, one a line; the built-in ones they end in are one line.
        let own = info.bases.iter().take_while(|s| !s.builtin).count();
        for (depth, step) in info.bases.iter().take(own).enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(depth as f32 * 12.0);
                let text = RichText::new(&step.name).font(theme::medium(12.5)).color(if step.missing { t.text_faint } else { t.text });
                linked_name(ui, text, &step.name, step.declaration.as_ref(), asked);
                if step.missing {
                    ui.label(muted(ui, tl!("not defined")));
                } else if let Some(derivation) = &step.derivation {
                    ui.label(muted(ui, derivation));
                }
            });
        }
        let mut builtin = info.bases.iter().skip(own);
        if let Some(first) = builtin.next() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(own as f32 * 12.0);
                ui.label(mono(ui, &first.name));
                let rest: Vec<&str> = builtin.map(|s| s.name.as_str()).collect();
                if !rest.is_empty() {
                    paragraph(ui, muted(ui, &format!("‹ {}", rest.join(" ‹ "))));
                }
            });
        }
        if info.bases.is_empty()
            && let Some(label) = &info.type_label
        {
            ui.label(mono(ui, label));
        }
        if let Some(text) = &info.type_documentation {
            ui.add_space(4.0);
            paragraph(ui, muted(ui, text));
        }
    });
}

fn occurrence_section(ui: &mut egui::Ui, info: &Info) {
    if info.occurs.is_none() && info.default.is_none() && info.fixed.is_none() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    kit::section(ui, tl!("Use"), |ui| {
        if let Some(occurs) = &info.occurs {
            ui.horizontal_wrapped(|ui| {
                // An attribute is "optional" or "required", which reads by itself; an element has a count.
                if info.kind != NodeKind::Attribute {
                    ui.label(muted(ui, tl!("occurs")));
                }
                ui.label(RichText::new(occurs).font(theme::medium(12.5)).color(t.text));
                if let Some(within) = &info.within {
                    ui.label(muted(ui, within));
                }
            });
        }
        for (name, value) in [(tl!("default"), &info.default), (tl!("fixed"), &info.fixed)] {
            if let Some(value) = value {
                ui.horizontal_wrapped(|ui| {
                    ui.label(muted(ui, name));
                    paragraph(ui, mono(ui, value));
                });
            }
        }
    });
}

fn values_section(ui: &mut egui::Ui, info: &Info, asked: &mut Option<Asked>) {
    if !info.values.is_empty() {
        kit::section(ui, tl!("Allowed values"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for value in &info.values {
                    let value = if value.is_empty() { tl!("(empty)") } else { value };
                    kit::chip(ui, Tone::Neutral, None, value, false);
                }
                if info.more_values {
                    ui.label(muted(ui, tl!("and more")));
                }
            });
        });
    }
    if info.facets.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    kit::section(ui, tl!("Rules"), |ui| {
        for facet in &info.facets {
            ui.horizontal_wrapped(|ui| {
                let name = RichText::new(facet.name).font(theme::medium(12.0)).color(t.text_muted);
                linked_name(ui, name, facet.name, facet.declaration.as_ref(), asked);
                paragraph(ui, mono(ui, &facet.value));
                let from = if facet.fixed {
                    fmt(tl!("fixed, from {type}"), &[("type", &facet.from)])
                } else {
                    fmt(tl!("from {type}"), &[("type", &facet.from)])
                };
                ui.label(muted(ui, &from));
            });
        }
    });
}

fn attributes_section(ui: &mut egui::Ui, info: &Info, asked: &mut Option<Asked>) {
    if info.attributes.is_empty() && !info.any_attribute {
        return;
    }
    let t = Tokens::get(ui.ctx());
    kit::section(ui, tl!("Attributes"), |ui| {
        for attribute in &info.attributes {
            ui.horizontal_wrapped(|ui| {
                let name = RichText::new(&attribute.name).font(theme::medium(12.5)).color(t.text);
                linked_name(ui, name, &attribute.name, attribute.declaration.as_ref(), asked);
                ui.label(muted(ui, &attribute.type_label));
                if attribute.required {
                    ui.label(RichText::new(tl!("required")).font(theme::medium(11.5)).color(t.accent_text));
                }
                if let Some((key, value)) = &attribute.value {
                    ui.label(muted(ui, &format!("{key} \"{value}\"")));
                }
            });
        }
        if info.any_attribute {
            ui.label(muted(ui, tl!("and others, by a wildcard")));
        }
    });
}
