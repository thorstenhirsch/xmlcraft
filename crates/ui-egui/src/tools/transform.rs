//! Transform, the tool window of converting between formats: the document being shown, written as XML, JSON, YAML or BSON (its Extended
//! JSON text), made into a new document in another of them (`xmlcraft_convert`); a DTD, an XML Schema or a JSON Schema is also written
//! in another grammar language (`xmlcraft_engine::schema_convert`). The form is the target format and its options; beside
//! it (or under it, in a narrow panel) a read-only preview of the start of the result, which is worked out on a thread a moment after
//! the last change to the form or the text, so typing and clicking never wait for a conversion. "Open as New Document" opens the whole
//! result; nothing is changed in the document itself.

use std::hash::{Hash, Hasher};

use std::sync::Arc;

use xmlcraft_convert::{ConvertOptions, DataToXml, Format, XmlToData, convert};
use xmlcraft_engine::doc_kind::DocKind;
use xmlcraft_engine::language::{JsonFlavor, Language};
use xmlcraft_engine::schema_convert::{SchemaLanguage, convert_grammar, is_json_schema, targets as translations};
use xmlcraft_engine::validation::OpenDocuments;

use crate::http_pane::Outcome;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Tone};
use crate::tools::{self, Bound};
use crate::{Panel, XmlCraftApp, widgets};

/// The most bytes of a document the tool converts.
const MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most lines of the result the preview shows.
const PREVIEW_LINES: usize = 200;
/// How long the form and the text are left alone before the preview is worked out again, in seconds.
const DEBOUNCE: f64 = 0.25;
/// The largest JSON document that is looked at to see whether it is a JSON Schema.
const MAX_SCHEMA_BYTES: usize = 1024 * 1024;

/// The start of a result, for the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub text: String,
    /// The lines of the whole result.
    pub lines: usize,
    /// Things the conversion could not keep as they were.
    pub warnings: Vec<String>,
    /// The whole of a translated grammar, which is what "Open as New Document" opens (making it reads files, so it is not made again
    /// while the window waits).
    pub whole: Option<String>,
}

/// What the document is converted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Data(Format),
    /// Another grammar language: the document is a grammar written in the first, to be written in the second.
    Grammar(SchemaLanguage, SchemaLanguage),
}

/// The preview being worked out or shown.
#[derive(Clone, Debug, Default, PartialEq)]
struct PreviewState {
    /// What the preview is for now (a hash of the document, its text and the form); changes start the wait.
    key: u64,
    /// When (egui time, seconds) the wait for a quiet moment ends.
    due: Option<f64>,
    /// The request being waited for, and the key it was asked for.
    waiting: Option<(u64, u64)>,
    /// The last answer, and the key it was for.
    shown: Option<(u64, Result<Preview, String>)>,
}

/// The form of the Transform tool window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TransformTool {
    /// The target; until one is chosen, the usual one for the document.
    to: Option<Target>,
    /// Between XML and data: the mapping of XPath 3.1 (`fn:json-to-xml`) instead of the natural one.
    standard: bool,
    guess_types: bool,
    declaration: bool,
    root: String,
    indent: usize,
    error: Option<String>,
    preview: PreviewState,
    /// Whether the JSON document with this id is a JSON Schema, in this version of its text.
    schema_check: Option<((u64, u64), bool)>,
}

impl Default for TransformTool {
    fn default() -> Self {
        Self {
            to: None,
            standard: false,
            guess_types: false,
            declaration: true,
            root: DataToXml::default().root,
            indent: 2,
            error: None,
            preview: PreviewState::default(),
            schema_check: None,
        }
    }
}

/// What a document is written as: the format and whether it is JSON Lines.
fn format_of(language: Language) -> (Format, bool) {
    match language {
        // (HTML is converted as the markup it is; text that is not well-formed XML is said so.)
        Language::Xml | Language::Html | Language::XQuery | Language::Dtd | Language::RelaxNgCompact => (Format::Xml, false),
        Language::Json(flavor) => (Format::Json, flavor == JsonFlavor::Lines),
        Language::Yaml => (Format::Yaml, false),
        Language::Bson => (Format::Bson, false),
    }
}

fn extension(format: Format) -> &'static str {
    match format {
        Format::Xml => "xml",
        Format::Json => "json",
        Format::Yaml => "yaml",
        Format::Bson => "bson",
    }
}

fn label(format: Format) -> &'static str {
    match format {
        Format::Xml => "XML",
        Format::Json => "JSON",
        Format::Yaml => "YAML",
        Format::Bson => "BSON",
    }
}

/// How many things could not be kept as they were, and the first of them.
fn not_kept(count: usize, first: &str) -> String {
    let counted = plural(count, tl!("{count} thing could not be kept as it was"), tl!("{count} things could not be kept as they were"));
    format!("{counted}: {first}")
}

/// What a document can be converted to, in the order offered.
fn targets(grammar: Option<SchemaLanguage>) -> Vec<Target> {
    let data = [Format::Xml, Format::Json, Format::Yaml, Format::Bson].map(Target::Data);
    let Some(from) = grammar else { return data.to_vec() };
    let translated = translations(from).iter().map(move |&to| Target::Grammar(from, to));
    match from {
        SchemaLanguage::Dtd => translated.collect(),
        // (A schema is XML too, and can be read as data.)
        SchemaLanguage::Xsd => translated.chain(data.into_iter().skip(1)).collect(),
        // (A JSON Schema is data too, but not JSON again.)
        SchemaLanguage::JsonSchema => translated.chain(data.into_iter().filter(|to| *to != Target::Data(Format::Json))).collect(),
    }
}

fn schema_label(language: SchemaLanguage) -> &'static str {
    match language {
        SchemaLanguage::Xsd => tl!("XML Schema"),
        SchemaLanguage::Dtd => "DTD",
        SchemaLanguage::JsonSchema => tl!("JSON Schema"),
    }
}

fn target_extension(to: Target) -> &'static str {
    match to {
        Target::Data(format) => extension(format),
        Target::Grammar(_, SchemaLanguage::JsonSchema) => "schema.json",
        Target::Grammar(_, to) => to.name(),
    }
}

fn target_label(to: Target) -> &'static str {
    match to {
        Target::Data(format) => label(format),
        Target::Grammar(_, to) => schema_label(to),
    }
}

/// The name of the converted document: that of the source with the extension of the target.
fn converted_name(name: &str, to: Target) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    // (`order.schema.json` as an XML Schema is `order.xsd`.)
    let stem = match to {
        Target::Grammar(SchemaLanguage::JsonSchema, _) => stem.strip_suffix(".schema").unwrap_or(stem),
        _ => stem,
    };
    format!("{stem}.{}", target_extension(to))
}

/// The first `lines` lines of `text`, and how many lines it has.
fn start_of(text: &str, lines: usize) -> (String, usize) {
    let total = text.lines().count();
    (text.lines().take(lines).collect::<Vec<_>>().join("\n"), total)
}

impl TransformTool {
    /// The target now: the one chosen if this document can have it, else another grammar language, or JSON (YAML for JSON).
    fn target(&self, from: Format, grammar: Option<SchemaLanguage>) -> Target {
        self.to.filter(|to| targets(grammar).contains(to)).unwrap_or_else(|| {
            let usual = Target::Data(if from == Format::Json { Format::Yaml } else { Format::Json });
            grammar.and_then(|_| targets(grammar).first().copied()).unwrap_or(usual)
        })
    }

    fn options(&self, json_lines: bool) -> ConvertOptions {
        let root = self.root.trim().to_owned();
        ConvertOptions {
            xml_to_data: XmlToData { guess_types: self.guess_types, ..XmlToData::default() },
            data_to_xml: DataToXml {
                declaration: self.declaration,
                root: if root.is_empty() { DataToXml::default().root } else { root },
                ..DataToXml::default()
            },
            indent: Some(self.indent),
            json_lines,
            standard_mapping: self.standard,
        }
    }

    /// A number that changes when anything the result depends on changes.
    fn key(&self, bound: &Bound, version: u64, from: Format, json_lines: bool, to: Target) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (bound.id, version, extension(from), json_lines, target_extension(to)).hash(&mut hasher);
        (self.standard, self.guess_types, self.declaration, &self.root, self.indent).hash(&mut hasher);
        hasher.finish()
    }
}

impl XmlCraftApp {
    /// Convert…: show the Transform panel.
    pub(crate) fn open_convert(&mut self) {
        self.show_tool(Panel::Transform);
    }

    /// The grammar language the document in front is written in, if it is one this translates. Whether a JSON document is a schema is
    /// looked up once for each version of its text.
    fn grammar_to_translate(&mut self) -> Option<SchemaLanguage> {
        match self.active_doc_kind()? {
            DocKind::Dtd => Some(SchemaLanguage::Dtd),
            DocKind::Xsd => Some(SchemaLanguage::Xsd),
            DocKind::Json => {
                let doc = self.session.active_document()?;
                if doc.editor().buffer().len() > MAX_SCHEMA_BYTES {
                    return None;
                }
                let at = (doc.id(), doc.editor().version());
                if self.transform.schema_check.is_none_or(|(seen, _)| seen != at) {
                    self.transform.schema_check = Some((at, is_json_schema(&doc.editor().text())));
                }
                self.transform.schema_check.filter(|(_, is)| *is).map(|_| SchemaLanguage::JsonSchema)
            }
            _ => None,
        }
    }

    /// Convert with the form and open the result.
    fn run_convert(&mut self) {
        let grammar = self.grammar_to_translate();
        let Some(doc) = self.session.active_document() else { return };
        let (from, json_lines) = format_of(doc.language());
        let to = self.transform.target(from, grammar);
        let (text, name) = (doc.editor().text(), doc.name().to_owned());
        if text.len() > MAX_BYTES {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            self.transform.error = Some(fmt(tl!("The document is larger than {limit} MB."), &[("limit", &limit)]));
            return;
        }
        let made = match to {
            Target::Data(to) => convert(&text, from, to, &self.transform.options(json_lines))
                .map(|done| (done.text, done.warnings.iter().map(ToString::to_string).collect::<Vec<_>>()))
                .map_err(|e| fmt(tl!("The document cannot be converted: {why}"), &[("why", &e.to_string())])),
            // The translation is the one the preview shows.
            Target::Grammar(..) => match &self.transform.preview.shown {
                Some((key, Ok(Preview { whole: Some(whole), warnings, .. }))) if *key == self.transform.preview.key => {
                    Ok((whole.clone(), warnings.clone()))
                }
                _ => return,
            },
        };
        match made {
            Ok((text, warnings)) => {
                let name = converted_name(&name, to);
                self.transform.error = None;
                self.open_generated(&name, &text);
                self.status = match warnings.first() {
                    Some(first) => format!("{}; {}", fmt(tl!("Converted to {name}"), &[("name", &name)]), not_kept(warnings.len(), first)),
                    None => fmt(tl!("Converted to {name}"), &[("name", &name)]),
                };
            }
            Err(why) => self.transform.error = Some(why),
        }
    }

    /// Work out the preview on a thread: the whole conversion, of which the start is kept.
    fn start_preview(&mut self, key: u64) {
        let grammar = self.grammar_to_translate();
        let Some(doc) = self.session.active_document() else { return };
        let (from, json_lines) = format_of(doc.language());
        let to = self.transform.target(from, grammar);
        let text = doc.editor().text();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        if text.len() > MAX_BYTES {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            let message = fmt(tl!("The document is larger than {limit} MB."), &[("limit", &limit)]);
            self.transform.preview.shown = Some((key, Err(message)));
            return;
        }
        let options = self.transform.options(json_lines);
        // (A grammar is read with what it includes, as validation reads it: open documents as they are edited.)
        let (network, open) = (self.network.clone(), self.open_documents());
        let serial = self.next_http_serial();
        let started = self.spawn_http(move || {
            let made = xmlcraft_engine::guard(|| match to {
                Target::Data(to) => convert(&text, from, to, &options)
                    .map(|done| (done.text, done.warnings.iter().map(ToString::to_string).collect::<Vec<_>>()))
                    .map_err(|e| e.to_string()),
                Target::Grammar(from, to) => {
                    let resolver = network.resolver(Arc::new(OpenDocuments::new(open)));
                    convert_grammar(&text, &location, from, to, &resolver).map(|done| (done.text, done.notes))
                }
            });
            let result = made
                .map_err(|_| tl!("the conversion failed (a bug); nothing was changed").to_owned())
                .and_then(|made| made.map_err(|why| fmt(tl!("The document cannot be converted: {why}"), &[("why", &why)])))
                .map(|(whole, warnings)| {
                    let (start, lines) = start_of(&whole, PREVIEW_LINES);
                    Preview { text: start, lines, warnings, whole: matches!(to, Target::Grammar(..)).then_some(whole) }
                });
            Outcome::Preview { serial, result }
        });
        match started {
            Ok(()) => self.transform.preview.waiting = Some((serial, key)),
            Err(why) => self.transform.preview.shown = Some((key, Err(why))),
        }
    }

    /// The answer of a preview thread, whatever else is open. An answer for an older request is dropped.
    pub(crate) fn preview_answered(&mut self, serial: u64, result: Result<Preview, String>) {
        let preview = &mut self.transform.preview;
        let Some((_, key)) = preview.waiting.take_if(|(s, _)| *s == serial) else { return };
        preview.shown = Some((key, result));
    }
}

/// The body of the Transform panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let bound = tools::bound(app);
    let grammar = app.grammar_to_translate();
    let language = app.session.active_document().map(|d| (d.language(), d.editor().version()));
    let Some((bound, (language, version))) = bound.zip(language) else {
        kit::tool_body(ui, false, |ui| {
            tools::needs(
                ui,
                tl!("Transform needs a document"),
                tl!("Open an XML, JSON, YAML or BSON document, a DTD or an XML Schema to convert it."),
            )
        });
        return;
    };
    let (from, json_lines) = format_of(language);
    let to = app.transform.target(from, grammar);
    let same = to == Target::Data(from) && !json_lines;
    let key = app.transform.key(&bound, version, from, json_lines, to);
    // A translated grammar is opened once the preview has made it.
    let ready = match to {
        Target::Data(_) => true,
        Target::Grammar(..) => matches!(&app.transform.preview.shown, Some((shown, Ok(_))) if *shown == key),
    };
    let why_not = if same { tl!("Choose another format than the one the document is in.") } else { tl!("There is no result to open yet.") };
    let run = kit::tool_footer(ui, tl!("Open as New Document"), Some("arrow-left-right"), !same && ready, why_not);
    // The preview: a new key starts the wait for a quiet moment; when it is over, the thread starts.
    let now = ui.input(|i| i.time);
    if app.transform.preview.key != key {
        app.transform.preview.key = key;
        app.transform.preview.due = Some(now + DEBOUNCE);
    }
    if same {
        app.transform.preview.due = None;
    } else if let Some(due) = app.transform.preview.due {
        if now >= due && app.transform.preview.waiting.is_none() {
            app.transform.preview.due = None;
            app.start_preview(key);
        } else if now < due {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(due - now));
        }
    }
    kit::tool_body(ui, false, |ui| {
        tools::bound_line(ui, &bound.name);
        ui.add_space(kit::GAP);
        tools::columns(
            ui,
            &mut app.transform,
            |ui, tool| form(ui, tool, (from, grammar), to, json_lines, same),
            |ui, tool| preview(ui, tool, key, same),
        );
    });
    if run && !same {
        app.run_convert();
    }
}

fn caption(ui: &mut egui::Ui, text: &str) {
    let t = crate::theme::Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(text).font(crate::theme::medium(11.5)).color(t.text_muted));
}

fn form(ui: &mut egui::Ui, tool: &mut TransformTool, (from, grammar): (Format, Option<SchemaLanguage>), to: Target, json_lines: bool, same: bool) {
    caption(ui, tl!("Convert to"));
    let options: Vec<(Target, &str)> = targets(grammar).into_iter().map(|t| (t, target_label(t))).collect();
    let mut chosen = to;
    if kit::segmented_fit(ui, &mut chosen, &options) {
        tool.to = Some(chosen);
    }
    ui.add_space(4.0);
    let source = grammar.map_or_else(|| label(from), schema_label);
    let from_line = if json_lines { fmt(tl!("From {from} (lines)."), &[("from", source)]) } else { fmt(tl!("From {from}."), &[("from", source)]) };
    kit::help(ui, &from_line);
    let to = match to {
        Target::Data(to) => to,
        Target::Grammar(from, to) => {
            kit::help(
                ui,
                match (from, to) {
                    (SchemaLanguage::Dtd, _) => {
                        tl!("The declarations of the DTD as an XML Schema. What a schema cannot say is listed at the top of the result.")
                    }
                    (SchemaLanguage::JsonSchema, _) => {
                        tl!("A schema for the XML that Convert writes from data that fits this JSON Schema. What it cannot say is listed at the top.")
                    }
                    (_, SchemaLanguage::JsonSchema) => {
                        tl!(
                            "A schema of the JSON that Convert writes from these documents, with the types of this schema. A text that only looks like a number has to stay text."
                        )
                    }
                    _ => {
                        tl!(
                            "The elements and attributes of the schema as a DTD. What a DTD cannot say (data types, exact counts) is listed at the top."
                        )
                    }
                },
            );
            form_error(ui, tool);
            return;
        }
    };
    if same {
        kit::help(ui, tl!("Choose another format than the one the document is in."));
    }
    if from == Format::Bson || to == Format::Bson {
        kit::help(ui, tl!("BSON is shown as MongoDB Extended JSON text; its types are plain values in the other formats."));
    }
    if from == Format::Xml || to == Format::Xml {
        ui.add_space(kit::GAP);
        caption(ui, tl!("XML and data"));
        kit::segmented(ui, &mut tool.standard, &[(false, tl!("Natural")), (true, tl!("XPath 3.1 (json-to-xml)"))]);
        ui.add_space(4.0);
        kit::help(
            ui,
            if tool.standard {
                tl!("The standard mapping of fn:json-to-xml: lossless for JSON, with map, array and string elements.")
            } else {
                tl!("Elements become members, attributes @name, text beside them #text, repeated elements lists.")
            },
        );
        if !tool.standard {
            if from == Format::Xml {
                ui.add(widgets::checkbox(&mut tool.guess_types, tl!("Numbers, true, false and null in the text become those")));
            }
            if to == Format::Xml {
                ui.add(widgets::checkbox(&mut tool.declaration, tl!("Write the XML declaration")));
                caption(ui, tl!("Root element (used when the data is not one element)"));
                let response = ui.add(egui::TextEdit::singleline(&mut tool.root).desired_width(160.0));
                widgets::name_for_assistive_technology(ui, &response, tl!("The name of the root element"));
            }
        }
    }
    ui.add_space(kit::GAP);
    caption(ui, tl!("Indentation"));
    kit::segmented(ui, &mut tool.indent, &[(0, tl!("One line")), (2, tl!("2 spaces")), (4, tl!("4 spaces"))]);
    kit::help(ui, tl!("One line is for JSON and XML; YAML is always indented."));
    form_error(ui, tool);
}

/// What the last run of the form said was wrong.
fn form_error(ui: &mut egui::Ui, tool: &TransformTool) {
    // (A refusal the preview already shows is not said twice.)
    let previewed = matches!(&tool.preview.shown, Some((key, Err(_))) if *key == tool.preview.key);
    if let Some(message) = tool.error.as_ref().filter(|_| !previewed) {
        ui.add_space(kit::GAP);
        kit::banner(ui, Tone::Bad, message);
    }
}

/// The read-only preview of the start of the result, filling the rest of the panel.
fn preview(ui: &mut egui::Ui, tool: &mut TransformTool, key: u64, same: bool) {
    ui.add_space(kit::GAP);
    caption(ui, tl!("Preview"));
    if same {
        kit::help(ui, tl!("Nothing to preview: the target is the format the document is in."));
        return;
    }
    let state = &tool.preview;
    let updating = state.waiting.is_some() || state.due.is_some() || state.shown.as_ref().is_none_or(|(k, _)| *k != key);
    if updating {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Working out the preview…"));
        });
    }
    let Some((_, shown)) = &state.shown else { return };
    match shown {
        Err(message) => {
            kit::banner(ui, Tone::Bad, message);
        }
        Ok(done) => {
            if done.lines > PREVIEW_LINES {
                kit::help(
                    ui,
                    &fmt(tl!("The first {shown} of {lines} lines."), &[("shown", &PREVIEW_LINES.to_string()), ("lines", &done.lines.to_string())]),
                );
            }
            if let Some(first) = done.warnings.first() {
                kit::help(ui, &not_kept(done.warnings.len(), first));
            }
            let mut text = done.text.as_str();
            let size = egui::vec2(ui.available_width(), ui.available_height());
            egui::ScrollArea::vertical().id_salt("xmlcraft-transform-preview").auto_shrink([false, false]).show(ui, |ui| {
                let response =
                    ui.add(egui::TextEdit::multiline(&mut text).font(crate::theme::mono(12.0)).desired_width(f32::INFINITY).min_size(size));
                widgets::name_for_assistive_technology(ui, &response, tl!("The preview of the result"));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_document_is_named_after_the_source() {
        assert_eq!(converted_name("order.xml", Target::Data(Format::Json)), "order.json");
        assert_eq!(converted_name("a.b.json", Target::Data(Format::Yaml)), "a.b.yaml");
        assert_eq!(converted_name("data", Target::Data(Format::Bson)), "data.bson");
        assert_eq!(converted_name("Untitled-1", Target::Data(Format::Xml)), "Untitled-1.xml");
        use SchemaLanguage::{Dtd, JsonSchema, Xsd};
        assert_eq!(converted_name("book.dtd", Target::Grammar(Dtd, Xsd)), "book.xsd");
        assert_eq!(converted_name("book.xsd", Target::Grammar(Xsd, Dtd)), "book.dtd");
        assert_eq!(converted_name("book.xsd", Target::Grammar(Xsd, JsonSchema)), "book.schema.json");
        assert_eq!(converted_name("book.schema.json", Target::Grammar(JsonSchema, Xsd)), "book.xsd");
    }

    #[test]
    fn a_grammar_is_offered_the_other_language_first_and_a_choice_that_does_not_fit_is_not_kept() {
        use SchemaLanguage::{Dtd, JsonSchema, Xsd};
        let mut tool = TransformTool::default();
        assert_eq!(tool.target(Format::Xml, Some(Dtd)), Target::Grammar(Dtd, Xsd));
        assert_eq!(tool.target(Format::Xml, Some(Xsd)), Target::Grammar(Xsd, Dtd));
        assert_eq!(tool.target(Format::Json, Some(JsonSchema)), Target::Grammar(JsonSchema, Xsd));
        assert_eq!(targets(Some(Dtd)), [Target::Grammar(Dtd, Xsd)], "a DTD is not XML");
        assert!(!targets(Some(Xsd)).contains(&Target::Data(Format::Xml)), "it is XML already");
        assert!(targets(Some(Xsd)).contains(&Target::Grammar(Xsd, JsonSchema)));
        assert!(targets(Some(JsonSchema)).contains(&Target::Data(Format::Yaml)) && !targets(Some(JsonSchema)).contains(&Target::Data(Format::Json)));
        tool.to = Some(Target::Data(Format::Yaml));
        assert_eq!(tool.target(Format::Xml, Some(Xsd)), Target::Data(Format::Yaml));
        assert_eq!(tool.target(Format::Xml, Some(Dtd)), Target::Grammar(Dtd, Xsd), "a DTD has no YAML");
        tool.to = Some(Target::Grammar(Xsd, Dtd));
        assert_eq!(tool.target(Format::Json, None), Target::Data(Format::Yaml), "a data file has no DTD");
    }

    #[test]
    fn a_document_is_read_as_the_format_of_its_language() {
        assert_eq!(format_of(Language::Xml), (Format::Xml, false));
        assert_eq!(format_of(Language::Json(JsonFlavor::Jsonc)), (Format::Json, false));
        assert_eq!(format_of(Language::Json(JsonFlavor::Lines)), (Format::Json, true), "JSON Lines are a list");
        assert_eq!(format_of(Language::Yaml), (Format::Yaml, false));
        assert_eq!(format_of(Language::Bson), (Format::Bson, false));
    }

    #[test]
    fn the_preview_is_the_start_of_the_result_by_lines_and_says_how_long_the_result_is() {
        let text = (1..=300).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let (start, lines) = start_of(&text, 200);
        assert_eq!((start.lines().count(), lines), (200, 300));
        assert_eq!(start_of("", 200), (String::new(), 0));
        assert_eq!(start_of("a\r\nb\n", 1), ("a".to_owned(), 2), "both line ends count");
    }

    #[test]
    fn the_key_changes_with_the_text_the_target_and_the_options_but_not_with_a_repeat() {
        let tool = TransformTool::default();
        let bound = Bound { id: 1, name: "a.json".into(), xml: false };
        let yaml = Target::Data(Format::Yaml);
        let base = tool.key(&bound, 3, Format::Json, false, yaml);
        assert_eq!(base, tool.key(&bound, 3, Format::Json, false, yaml));
        assert_ne!(base, tool.key(&bound, 4, Format::Json, false, yaml), "the text changed");
        assert_ne!(base, tool.key(&bound, 3, Format::Json, false, Target::Data(Format::Xml)), "another target");
        assert_ne!(base, tool.key(&Bound { id: 2, ..bound.clone() }, 3, Format::Json, false, yaml), "another document");
        let other = TransformTool { indent: 4, ..TransformTool::default() };
        assert_ne!(base, other.key(&bound, 3, Format::Json, false, yaml), "an option changed");
    }
}
