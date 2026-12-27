//! Query, the tool window of XPath and XSLT. Both work on the document being shown.
//!
//! **XPath**: an expression evaluated with the document as the context (`xmlcraft_query`, on a worker thread), the items of the
//! result listed and filling the panel, and a click on a node selecting it in the text while the panel stays open.
//!
//! **XSLT**: a stylesheet applied to a document (`xmlcraft_query::transform`, on a worker thread), the result opened as a new
//! document. The roles follow the document: when it is a stylesheet it is the stylesheet and the source is chosen (from the open XML
//! documents or a file); otherwise it is the source and the stylesheet is chosen (the one it names, another open document or a file).
//! The documents themselves are never changed.
//!
//! The XSLT tab has the XPath tab's modes: **Result** transforms; **Profile** runs the transformation with the profiler
//! (`xmlcraft_query::xslt_profile`, on the XSLT worker) and lists the template rules (hits, total and own time) and the hot parts of
//! the stylesheet's expressions; **Debug** runs it in the debugger (`Debugger::start_xslt`) with the XPath tab's controls and panes.
//! A row or a stop is selected in the stylesheet when the stylesheet is the document shown; a breakpoint is set at the caret in it.

use std::ops::Range;
use std::path::PathBuf;

use xmlcraft_engine::xpath::{XPathJob, root_namespaces};
use xmlcraft_engine::xslt::{XsltJob, stylesheet_of};
use xmlcraft_query::{Evaluated, Options, Phase, QueryError, ResultItem};

use crate::bar_actions::BarKind;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::tools::query_assist::{FieldKind, QueryField};
use crate::tools::xpath_lab::{self, DebugTool, Marks, Mode, ProfileAnswer, ProfileView, Running};
use crate::tools::xslt_origins::{self, Origins, Role};
use crate::tools::{self, Bound};
use crate::{Panel, XmlCraftApp, widgets};

/// The most bytes of a document or stylesheet the tool works on.
pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most characters of an item shown in the list (the whole text is in the tooltip up to this many more).
const SHOWN_CHARS: usize = 110;
/// The most items the list draws.
const LISTED: usize = 500;
/// The most steps of a path listed.
const STEPS_LISTED: usize = 24;
/// The height of a row of the list.
const ROW: f32 = 22.0;

/// Which part of the tool is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    XPath,
    Xslt,
    XQuery,
}

/// What an evaluation came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Items(Evaluated),
    Failed(String),
}

/// What an evaluation answered, and what it was asked on: the items' spans are only good for that version of that document.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Answer {
    doc: u64,
    version: u64,
    outcome: Outcome,
    trace: Option<xmlcraft_query::Trace>,
}

/// The other document of a transformation: the source when the shown document is a stylesheet, else the stylesheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Other {
    /// The stylesheet the shown document names, read from the open document with that path or from the file.
    Named(String),
    /// An open document (by id).
    Open(u64),
    /// A file.
    File(PathBuf),
}

/// What the stylesheet a document names was, for the version of the text it was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NamedSheet {
    doc: u64,
    version: u64,
    href: Option<String>,
}

/// The type a parameter's value is passed as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ParamKind {
    #[default]
    Text,
    Number,
    Boolean,
}

/// The most `xsl:result-document` results opened as tabs.
const MAX_RESULT_TABS: usize = 20;

impl ParamKind {
    fn label(self) -> &'static str {
        match self {
            ParamKind::Text => tl!("string"),
            ParamKind::Number => tl!("number"),
            ParamKind::Boolean => tl!("boolean"),
        }
    }
}

/// One row of the Parameters table of the XSLT tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ParamRow {
    name: String,
    value: String,
    kind: ParamKind,
    /// Whether it is passed (a parameter whose default is an expression is not, until it is ticked).
    pass: bool,
    /// The `select` of the parameter's default, when the stylesheet declares one.
    default: String,
    /// Read from the stylesheet (and dropped again when the stylesheet no longer declares it).
    declared: bool,
}

/// An XSLT profile, and what it was asked on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct XsltProfileAnswer {
    /// The parts, as the XPath tab lists them: `doc` and `version` are the stylesheet's when it was the document shown (else 0, and
    /// no place is selected).
    answer: ProfileAnswer,
    templates: Vec<xmlcraft_query::TemplateProfile>,
    /// The XSLT instructions that ran.
    instructions: Vec<xmlcraft_query::InstructionProfile>,
    outside_nanos: u64,
    outside_instructions: u64,
    /// The stylesheet was the document shown.
    sheet_shown: bool,
}

/// What an XSLT profile lists above the parts of its expressions (one at a time, so that the parts keep their room).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CostView {
    #[default]
    Rules,
    Instructions,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Xslt {
    /// "Describe the result in words…" was clicked.
    describe: bool,
    /// Result, Profile or Debug.
    mode: Mode,
    /// The last profile, and how it is listed.
    profile: Option<XsltProfileAnswer>,
    profile_view: ProfileView,
    /// The costs listed above the parts: the template rules or the instructions.
    cost_view: CostView,
    /// A place chosen in the profile.
    selected: Option<Range<usize>>,
    /// The Debug mode; its breakpoints are places in the stylesheet, its `doc` and `version` the shown document's.
    debug: DebugTool,
    /// The stylesheet was the document shown when the session started.
    debug_sheet_shown: bool,
    /// The stop last selected in the stylesheet.
    followed: u64,
    /// The request being waited for is a profile.
    profiling: bool,
    /// What the request being waited for was asked on: whether the stylesheet was shown, the shown document and its version, and the
    /// stylesheet's text.
    asked_on: (bool, u64, u64, String),
    params: Vec<ParamRow>,
    /// The stylesheet shown, and its version, that the parameters were last read from.
    read_for: Option<(u64, u64)>,
    /// "Read from the stylesheet" was clicked.
    read_now: bool,
    other: Option<Other>,
    named: Option<NamedSheet>,
    waiting: Option<u64>,
    /// What the result is named after, for the request being waited for.
    result_for: String,
    error: Option<String>,
    /// What the stylesheet's xsl:message said in the last transformation that ran to its end.
    messages: Option<String>,
    /// Ask a transformation to say where the places of its result came from.
    map: bool,
    /// What the request being waited for was run on, when it asked for that.
    mapping_of: Option<MappingOf>,
    /// The last mapped transformation.
    origins: Option<Box<Origins>>,
    /// What a button of its card asked for.
    ask: Option<xslt_origins::Ask>,
}

/// The documents a mapped transformation was asked on: the source and the stylesheet.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MappingOf {
    source: Role,
    sheet: Role,
}

/// The form of the Query tool window and what it found last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueryTool {
    pub(crate) tab: Tab,
    pub(crate) expression: String,
    /// The request being waited for, and the document and version it was asked on.
    waiting: Option<(u64, u64, u64)>,
    answer: Option<Answer>,
    /// Also show each step of a path with the items it leaves and its time.
    trace_steps: bool,
    /// Give the keyboard to the expression field at the next frame.
    focus: bool,
    xslt: Xslt,
    /// Evaluate, Profile or Debug.
    mode: Mode,
    /// The last profile, and how it is listed.
    profile: Option<ProfileAnswer>,
    profile_view: ProfileView,
    /// The part of the expression chosen in the profile (marked in the expression field).
    selected: Option<Range<usize>>,
    /// The Debug mode.
    debug: DebugTool,
    /// Where the caret was in the expression field (a byte offset), for a breakpoint.
    caret: Option<usize>,
    /// The expression of the request being waited for.
    asked: String,
    /// The XQuery tab.
    pub(crate) xquery: crate::tools::xquery_tab::XQueryTab,
}

impl QueryTool {
    /// Whether the tab shown is in its Debug mode, where the debugger's keys work.
    pub(crate) fn debugging(&self) -> bool {
        let mode = match self.tab {
            Tab::XPath => self.mode,
            Tab::Xslt => self.xslt.mode,
            Tab::XQuery => self.xquery.mode,
        };
        mode == Mode::Debug
    }

    /// What the last mapped transformation said (the XSLT tab).
    pub(crate) fn origins(&self) -> Option<&Origins> {
        self.xslt.origins.as_deref()
    }

    pub(crate) fn origins_mut(&mut self) -> Option<&mut Origins> {
        self.xslt.origins.as_deref_mut()
    }

    pub(crate) fn forget_origins(&mut self) {
        self.xslt.origins = None;
    }
}

/// The places to mark in the document about to be drawn: what the last mapped transformation says of its caret, while the XSLT tab
/// is what the Query panel shows (`panel`) and the document's text is the one mapped.
pub(crate) fn origin_marks(query: &mut QueryTool, panel: bool, doc: &xmlcraft_engine::Document) -> Vec<Range<usize>> {
    if !panel || query.tab != Tab::Xslt || query.xslt.mode != Mode::Evaluate {
        return Vec::new();
    }
    let Some(origins) = query.xslt.origins.as_deref_mut() else { return Vec::new() };
    let (id, version) = (doc.id(), doc.editor().version());
    let Some(kind) = origins.kind_of(id, doc.path()) else { return Vec::new() };
    if !origins.is_current(kind, id, version, || doc.editor().text()) {
        return Vec::new();
    }
    if let Some(caret) = primary_caret(doc.editor()) {
        origins.observe(kind, id, caret);
    }
    origins.marks(kind)
}

/// The text of document `id` was clicked (`clicked`) or its selection changed.
pub(crate) fn origin_clicked(query: &mut QueryTool, id: u64, clicked: bool) {
    if clicked && let Some(origins) = query.xslt.origins.as_deref_mut() {
        origins.clicked = Some(id);
    }
}

/// The one line that says what an error is.
fn describe(e: &QueryError) -> String {
    let what = match e.phase {
        Phase::Document => tl!("The document cannot be read"),
        Phase::Compile => tl!("The expression is not valid"),
        Phase::Run => tl!("The expression failed"),
    };
    let mut text = if e.code.is_empty() { format!("{what}: {}", e.message) } else { format!("{what} ({}): {}", e.code, e.message) };
    if let Some(span) = &e.span {
        text.push_str(&fmt(tl!(" — at character {at} of the expression"), &[("at", &(span.start + 1).to_string())]));
    }
    text
}

/// One line for an item: what it is and where, then its value.
pub(crate) fn line(item: &ResultItem) -> String {
    let head = match (item.name.is_empty(), &item.path) {
        (false, Some(path)) => format!("{} {}  {path}", item.kind, item.name),
        (false, None) => format!("{} {}", item.kind, item.name),
        (true, Some(path)) => format!("{}  {path}", item.kind),
        (true, None) => item.kind.clone(),
    };
    let flat: String = item.text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut shown: String = flat.chars().take(SHOWN_CHARS).collect();
    if flat.chars().count() > SHOWN_CHARS {
        shown.push('…');
    }
    format!("{head}   {shown}")
}

/// The extension a result is saved under, by what it looks like.
fn result_extension(text: &str) -> &'static str {
    let t = text.trim_start();
    if t.starts_with("<!DOCTYPE html") || t.starts_with("<!doctype html") || t.starts_with("<html") {
        "html"
    } else if t.starts_with('<') {
        "xml"
    } else if t.starts_with(['{', '[']) {
        "json"
    } else {
        "txt"
    }
}

/// The name of the result: that of the source with `-result` and the extension the result needs.
fn result_name(name: &str, extension: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{stem}-result.{extension}")
}

/// What a frame of the tool asked for.
#[derive(Default)]
struct Asked {
    run: bool,
    jump: Option<Range<usize>>,
    pick_file: bool,
    /// What the Debug mode asked for (its buttons and keys).
    debug: xpath_lab::DebugAsk,
    /// XSLT: the caret in the stylesheet shown (a breakpoint is toggled there).
    xslt_caret: Option<usize>,
    /// An expression is to be written from a description.
    describe: bool,
    /// A transformation is to be written from a description of its result.
    describe_result: bool,
}

impl XmlCraftApp {
    /// Evaluate XPath…: show the Query panel on its XPath tab and give the keyboard to the expression.
    pub(crate) fn open_xpath(&mut self) {
        if !self.show_tool(Panel::Query) {
            return;
        }
        self.query.tab = Tab::XPath;
        self.query.focus = true;
    }

    /// Put `expression` into the Query panel and evaluate it on the document being shown.
    pub(crate) fn evaluate_expression(&mut self, expression: String) {
        self.open_xpath();
        self.query.mode = Mode::Evaluate;
        self.query.expression = expression;
        self.run_xpath();
    }

    /// Transform with XSLT…: show the Query panel on its XSLT tab.
    pub(crate) fn open_transform(&mut self) {
        if !self.show_tool(Panel::Query) {
            return;
        }
        self.query.tab = Tab::Xslt;
    }

    /// A file chosen with the XSLT tab's "File…": the other document of the transformation.
    pub(crate) fn picked_query_file(&mut self, path: &std::path::Path) {
        self.query.xslt.other = Some(Other::File(path.to_path_buf()));
        self.query.xslt.error = None;
        self.query.tab = Tab::Xslt;
        self.show_tool(Panel::Query);
    }

    /// Ask the worker to evaluate the expression on the document being shown.
    fn run_xpath(&mut self) {
        self.query_assist.xpath.history.push(&self.query.expression);
        let Some(doc) = self.session.active_document() else { return };
        let (id, version) = (doc.id(), doc.editor().version());
        let failed = |outcome: Outcome| Some(Answer { doc: id, version, outcome, trace: None });
        if !doc.language().is_xml() {
            self.query.answer = failed(Outcome::Failed(tl!("XPath is evaluated on XML documents.").to_owned()));
            return;
        }
        let text = doc.editor().text();
        if text.len() > MAX_BYTES {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            self.query.answer = failed(Outcome::Failed(fmt(tl!("The document is larger than {limit} MB."), &[("limit", &limit)])));
            return;
        }
        self.generate_serial += 1;
        let serial = self.generate_serial;
        let options = Options { namespaces: root_namespaces(&text), ..Options::default() };
        let profile = self.query.mode == Mode::Profile;
        self.query.asked = self.query.expression.clone();
        self.xpath.submit(XPathJob { serial, text, expression: self.query.expression.clone(), options, trace: self.query.trace_steps, profile });
        self.query.waiting = Some((serial, id, version));
        if profile {
            self.query.selected = None;
        }
    }

    /// Start debugging the expression on the document being shown (a session already going is ended first).
    fn start_xpath_debug(&mut self) {
        self.query_assist.xpath.history.push(&self.query.expression);
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, text) = (doc.id(), doc.editor().version(), doc.editor().text());
        let debug = &mut self.query.debug;
        debug.run = None;
        debug.state = None;
        debug.error = None;
        if !doc.language().is_xml() || text.len() > MAX_BYTES {
            debug.error = Some(tl!("The debugger works on XML documents of up to 16 MB.").to_owned());
            return;
        }
        let expression = self.query.expression.clone();
        debug.breakpoints.retain(|&b| b < expression.len());
        let options = Options { namespaces: root_namespaces(&text), ..Options::default() };
        let settings = xmlcraft_query::debug::Settings {
            breakpoints: debug.breakpoints.clone(),
            stop_at_start: debug.breakpoints.is_empty(),
            ..xmlcraft_query::debug::Settings::default()
        };
        match xmlcraft_query::debug::Debugger::start(&text, &expression, &options, settings) {
            Ok(session) => {
                debug.run = Some(Running(std::sync::Arc::new(session)));
                (debug.doc, debug.version, debug.expression) = (id, version, expression);
            }
            Err(e) => debug.error = Some(describe(&e)),
        }
    }

    /// Follow the debugging session, whatever else is open: its state, and its end when the panel, the tab or the mode is left.
    /// Called every frame.
    pub(crate) fn pump_xpath_debug(&mut self, ctx: &egui::Context) {
        self.query_assist.retire(ctx);
        let visible = self.workbench.is_visible(Panel::Query);
        let xpath_shown = visible && self.query.tab == Tab::XPath && self.query.mode == Mode::Debug;
        pump_session(&mut self.query.debug, xpath_shown, ctx);
        // The XSLT tab's session, the same way.
        let xslt_shown = visible && self.query.tab == Tab::Xslt && self.query.xslt.mode == Mode::Debug;
        pump_session(&mut self.query.xslt.debug, xslt_shown, ctx);
        // And the XQuery tab's.
        let xquery_shown = visible && self.query.tab == Tab::XQuery && self.query.xquery.mode == Mode::Debug;
        pump_session(&mut self.query.xquery.debug, xquery_shown, ctx);
    }

    /// Do what the Debug mode asked for.
    fn debug_act(&mut self, ask: xpath_lab::DebugAsk) {
        let debug = &mut self.query.debug;
        if ask.toggle
            && let Some(at) = self.query.caret
        {
            debug.toggle(at);
        }
        if let Some(run) = debug.run.clone() {
            if let Some(action) = ask.action {
                run.0.step(action);
                if let Some(state) = debug.state.as_mut() {
                    state.status = xmlcraft_query::debug::Status::Running;
                }
            }
            if ask.pause {
                run.0.pause();
            }
            if ask.stop {
                run.0.stop();
            }
        }
        if let Some(range) = ask.jump {
            self.jump_to(range);
        }
    }

    /// Collect what the XPath worker finished, whatever else is open. Called every frame.
    pub(crate) fn pump_xpath(&mut self) {
        for done in self.xpath.poll() {
            let Some((serial, doc, version)) = self.query.waiting else { continue };
            if serial != done.serial {
                continue; // an older request
            }
            self.query.waiting = None;
            let outcome = match done.result {
                Ok(evaluated) => Outcome::Items(evaluated),
                Err(e) => Outcome::Failed(describe(&e)),
            };
            if let Some(profile) = done.profile {
                let expression = std::mem::take(&mut self.query.asked);
                self.query.profile = Some(ProfileAnswer { doc, version, expression, profile });
            }
            self.query.answer = Some(Answer { doc, version, outcome, trace: done.trace });
            self.workbench.set_attention(Panel::Query);
        }
    }

    /// The text, name and path (when it is a file) of the other document of a transformation, with the shown document (whose
    /// folder the named stylesheet is relative to).
    fn other_text(&self, other: &Other, shown: u64) -> Result<(String, String, Option<PathBuf>), String> {
        let with_path = |path: &std::path::Path| read_decoded(path).map(|(name, text)| (name, text, Some(path.to_path_buf())));
        let open = |d: &xmlcraft_engine::Document| (d.name().to_owned(), d.editor().text(), d.path().map(std::path::Path::to_path_buf));
        match other {
            Other::Open(id) => {
                self.session.position_of(*id).and_then(|i| self.session.document(i)).map(open).ok_or_else(|| tl!("That document is gone.").to_owned())
            }
            Other::Named(href) => {
                let base =
                    self.session.position_of(shown).and_then(|i| self.session.document(i)).and_then(|d| d.path().map(std::path::Path::to_path_buf));
                let wanted = match base.as_deref().and_then(std::path::Path::parent) {
                    Some(dir) => dir.join(href),
                    None => PathBuf::from(href),
                };
                // An open document with that path first (what is being edited), then the file.
                if let Some(doc) = self.session.documents().iter().find(|d| d.path().is_some_and(|p| p == wanted)) {
                    return Ok(open(doc));
                }
                with_path(&wanted)
            }
            Other::File(path) => with_path(path),
        }
    }

    /// What reads the files a stylesheet names: the open documents first, then this computer's files and the catalogs.
    pub(crate) fn xslt_sources(&self, stylesheet: Option<&std::path::Path>, document: Option<&std::path::Path>) -> xmlcraft_query::Sources {
        let open = std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents()));
        xmlcraft_engine::xslt::sources(self.network.resolver(open), stylesheet, document)
    }

    /// Read the parameters the stylesheet declares into the table: when the stylesheet shown changed, or when asked.
    fn refresh_params(&mut self, sheet_shown: bool, shown: u64, version: u64) {
        let asked = std::mem::take(&mut self.query.xslt.read_now);
        let changed = sheet_shown && self.query.xslt.read_for != Some((shown, version));
        if !asked && !changed {
            return;
        }
        let text = if sheet_shown {
            self.session.active_document().map(|d| d.editor().text())
        } else {
            self.query.xslt.other.clone().and_then(|o| self.other_text(&o, shown).ok()).map(|(_, text, _)| text)
        };
        let Some(text) = text else { return };
        if sheet_shown {
            self.query.xslt.read_for = Some((shown, version));
        }
        self.query.xslt.fill_params(&xmlcraft_query::declared_params(&text));
    }

    /// The document, the stylesheet, the name of the source, the parameters of a transformation and where the two are (an error is
    /// said in the tab). `sheet_shown`: the document being shown is the stylesheet.
    fn transform_inputs(&mut self, sheet_shown: bool) -> Option<(String, String, String, Vec<xmlcraft_query::Param>, xmlcraft_query::Sources)> {
        let doc = self.session.active_document()?;
        let (shown, shown_name, shown_text) = (doc.id(), doc.name().to_owned(), doc.editor().text());
        let shown_path = doc.path().map(std::path::Path::to_path_buf);
        let Some(other) = self.query.xslt.other.clone() else {
            self.query.xslt.error = Some(if sheet_shown { tl!("Choose the document to transform.") } else { tl!("Choose a stylesheet.") }.to_owned());
            return None;
        };
        let (other_name, other_text, other_path) = match self.other_text(&other, shown) {
            Ok(found) => found,
            Err(why) => {
                self.query.xslt.error = Some(why);
                return None;
            }
        };
        let (xml, xslt, source_name) = if sheet_shown { (other_text, shown_text, other_name) } else { (shown_text, other_text, shown_name) };
        let (xml_path, xslt_path) = if sheet_shown { (other_path, shown_path) } else { (shown_path, other_path) };
        if xml.len() > MAX_BYTES || xslt.len() > MAX_BYTES {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            self.query.xslt.error = Some(fmt(tl!("A document is larger than {limit} MB."), &[("limit", &limit)]));
            return None;
        }
        match self.query.xslt.to_params() {
            Ok(params) => {
                let sources = self.xslt_sources(xslt_path.as_deref(), xml_path.as_deref());
                Some((xml, xslt, source_name, params, sources))
            }
            Err(why) => {
                self.query.xslt.error = Some(why);
                None
            }
        }
    }

    /// Ask the worker to apply the stylesheet (with the profiler in the Profile mode). `sheet_shown`: the document being shown is the
    /// stylesheet.
    fn run_transform(&mut self, sheet_shown: bool) {
        let Some((xml, xslt, source_name, params, sources)) = self.transform_inputs(sheet_shown) else { return };
        let (shown, version) = self.session.active_document().map_or((0, 0), |d| (d.id(), d.editor().version()));
        let profile = self.query.xslt.mode == Mode::Profile;
        let map = !profile && self.query.xslt.map;
        self.query.xslt.mapping_of = if map { self.mapping_of(sheet_shown, &xml, &xslt) } else { None };
        self.generate_serial += 1;
        let serial = self.generate_serial;
        self.query.xslt.asked_on = (sheet_shown, shown, version, if profile { xslt.clone() } else { String::new() });
        self.xslt.submit(XsltJob { serial, xml, xslt, params, profile, map, sources });
        self.query.xslt.waiting = Some(serial);
        self.query.xslt.profiling = profile;
        self.query.xslt.result_for = source_name;
        self.query.xslt.error = None;
        self.query.xslt.messages = None;
        if profile {
            self.query.xslt.selected = None;
        }
    }

    /// The source and the stylesheet of a transformation about to run, as documents: open ones by their id, files by their path.
    fn mapping_of(&self, sheet_shown: bool, xml: &str, xslt: &str) -> Option<MappingOf> {
        let shown = self.session.active_document()?;
        let open = |d: &xmlcraft_engine::Document| (Some(d.id()), d.path().map(std::path::Path::to_path_buf), d.name().to_owned());
        let at = |path: PathBuf| match self.session.documents().iter().find(|d| d.path() == Some(path.as_path())) {
            Some(d) => open(d),
            None => {
                let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                (None, Some(path), name)
            }
        };
        let other = match self.query.xslt.other.as_ref()? {
            Other::Open(id) => open(self.session.documents().iter().find(|d| d.id() == *id)?),
            Other::Named(href) => at(match shown.path().and_then(std::path::Path::parent) {
                Some(dir) => dir.join(href),
                None => PathBuf::from(href),
            }),
            Other::File(path) => at(path.clone()),
        };
        let role = |(id, path, name): (Option<u64>, Option<PathBuf>, String), text: &str| Role::new(id, path, name, text);
        let (source, sheet) = if sheet_shown { (role(other, xml), role(open(shown), xslt)) } else { (role(open(shown), xml), role(other, xslt)) };
        Some(MappingOf { source, sheet })
    }

    /// Keep what a mapped transformation said, its result the document `result`.
    fn keep_origins(&mut self, mapping: std::sync::Arc<xmlcraft_query::BackMapping>, result: u64) {
        let Some(of) = self.query.xslt.mapping_of.take() else { return };
        let Some(doc) = self.session.documents().iter().find(|d| d.id() == result) else { return };
        let result = Role::new(Some(result), None, doc.name().to_owned(), &mapping.result.text);
        let modules = mapping
            .modules
            .iter()
            .enumerate()
            .map(|(k, module)| {
                if k == 0 {
                    return of.sheet.clone();
                }
                // (A module the stylesheet includes or imports: by where it was read from.)
                let path = if module.location.starts_with("file:") {
                    xmlcraft_platform::file_uri::path_of(&module.location).map(PathBuf::from)
                } else {
                    Some(PathBuf::from(&module.location))
                };
                let name = path.as_deref().and_then(std::path::Path::file_name).map(|n| n.to_string_lossy().into_owned());
                Role::new(None, path, name.unwrap_or_else(|| module.location.clone()), &module.text)
            })
            .collect();
        self.query.xslt.origins = Some(Box::new(Origins::new(mapping, result, of.source, modules)));
    }

    /// Start debugging the transformation (a session already going is ended first).
    fn start_xslt_debug(&mut self, sheet_shown: bool) {
        if let Some(run) = self.query.xslt.debug.run.take() {
            run.0.stop();
        }
        self.query.xslt.debug.state = None;
        self.query.xslt.debug.error = None;
        let Some((xml, xslt, _, params, sources)) = self.transform_inputs(sheet_shown) else { return };
        let (shown, version) = self.session.active_document().map_or((0, 0), |d| (d.id(), d.editor().version()));
        let debug = &mut self.query.xslt.debug;
        debug.breakpoints.retain(|&b| b < xslt.len());
        let settings = xmlcraft_query::debug::Settings {
            breakpoints: debug.breakpoints.clone(),
            stop_at_start: debug.breakpoints.is_empty(),
            ..xmlcraft_query::debug::Settings::default()
        };
        match xmlcraft_query::debug::Debugger::start_xslt_from(&xml, &xslt, &params, &sources, settings) {
            Ok(session) => {
                debug.run = Some(Running(std::sync::Arc::new(session)));
                (debug.doc, debug.version, debug.expression) = (shown, version, xslt);
                self.query.xslt.debug_sheet_shown = sheet_shown;
                self.query.xslt.followed = 0;
            }
            Err(e) => debug.error = Some(describe(&e)),
        }
    }

    /// Do what the XSLT Debug mode asked for: a breakpoint is toggled at the caret in the stylesheet shown.
    fn xslt_debug_act(&mut self, ask: xpath_lab::DebugAsk, caret: Option<usize>) {
        let debug = &mut self.query.xslt.debug;
        if ask.toggle {
            match caret {
                Some(at) => debug.toggle(at),
                None => self.status = tl!("Show the stylesheet and put the caret where the breakpoint goes.").to_owned(),
            }
        }
        let debug = &mut self.query.xslt.debug;
        if let Some(run) = debug.run.clone() {
            if let Some(action) = ask.action {
                run.0.step(action);
                if let Some(state) = debug.state.as_mut() {
                    state.status = xmlcraft_query::debug::Status::Running;
                }
            }
            if ask.pause {
                run.0.pause();
            }
            if ask.stop {
                run.0.stop();
            }
        }
        if let Some(range) = ask.jump {
            self.jump_to(range);
        }
    }

    /// A new stop of the XSLT debugger is selected in the stylesheet, when it is the document shown as the session started.
    fn follow_xslt_debug(&mut self, sheet_shown: bool) {
        let x = &self.query.xslt;
        let Some(state) = x.debug.state.as_ref().filter(|s| s.status == xmlcraft_query::debug::Status::Paused) else { return };
        if state.stops == x.followed || !sheet_shown || !x.debug_sheet_shown {
            return;
        }
        let current = self.session.active_document().is_some_and(|d| d.id() == x.debug.doc && d.editor().version() == x.debug.version);
        let Some(span) = state.at.as_ref().map(|a| a.span.clone()).filter(|s| !s.is_empty() && current) else { return };
        self.query.xslt.followed = state.stops;
        // (The keyboard stays in the panel, for the keys of the debugger.)
        if let Some(doc) = self.session.active_document_mut() {
            doc.editor_mut().break_undo_group();
            doc.editor_mut().set_selection(span.start, span.end);
        }
    }

    /// Collect what the XSLT worker finished, whatever else is open: a result opens as a new document, a failure is said in the
    /// panel. Called every frame.
    pub(crate) fn pump_transform(&mut self) {
        for done in self.xslt.poll() {
            if self.query.xslt.waiting != Some(done.serial) {
                continue;
            }
            self.query.xslt.waiting = None;
            if self.query.xslt.profiling {
                // A profile is listed, not opened.
                let (sheet_shown, doc, version, sheet) = std::mem::take(&mut self.query.xslt.asked_on);
                match done.profile {
                    Some(p) => {
                        let p = *p;
                        let (doc, version) = if sheet_shown { (doc, version) } else { (0, 0) };
                        self.query.xslt.profile = Some(XsltProfileAnswer {
                            answer: ProfileAnswer { doc, version, expression: sheet, profile: p.profile },
                            templates: p.templates,
                            instructions: p.instructions,
                            outside_nanos: p.outside_nanos,
                            outside_instructions: p.outside_instructions,
                            sheet_shown,
                        });
                        self.query.xslt.error = None;
                    }
                    None => self.query.xslt.error = done.result.err().map(|e| e.to_string()),
                }
                self.workbench.set_attention(Panel::Query);
                continue;
            }
            match done.result {
                Ok(made) => {
                    let name = result_name(&self.query.xslt.result_for, result_extension(&made.text));
                    // (Each xsl:result-document opens unsaved, so no file is ever written over without being asked.)
                    for document in made.documents.iter().take(MAX_RESULT_TABS) {
                        let file = document.href.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("result");
                        self.open_generated(file, &document.text);
                    }
                    // (A new result replaces what was said of the last.)
                    self.query.xslt.origins = None;
                    if made.documents.is_empty() || !made.text.is_empty() {
                        if let Some(result) = self.open_generated(&name, &made.text)
                            && let Some(mapping) = done.mapping
                        {
                            self.keep_origins(mapping, result);
                            self.workbench.set_attention(Panel::Query);
                        }
                        self.status = fmt(tl!("Transformed into {name}"), &[("name", &name)]);
                    } else {
                        let count = made.documents.len().to_string();
                        self.status = fmt(tl!("Result documents: {count}"), &[("count", &count)]);
                    }
                    self.query.xslt.messages = messages_text(&made.messages, made.messages_dropped);
                    if self.query.xslt.messages.is_some() {
                        self.workbench.set_attention(Panel::Query);
                    }
                }
                Err(e) => {
                    self.query.xslt.error = Some(e.to_string());
                    self.workbench.set_attention(Panel::Query);
                }
            }
        }
    }
}

/// Follow a debugging session, whatever else is open: its state, and its end when it is no longer shown (`shown`).
pub(crate) fn pump_session(debug: &mut DebugTool, shown: bool, ctx: &egui::Context) {
    let Some(run) = debug.run.clone() else { return };
    if !shown {
        run.0.stop();
        debug.run = None;
        if let Some(state) = debug.state.as_mut() {
            state.status = xmlcraft_query::debug::Status::Stopped;
        }
        return;
    }
    let state = run.0.state();
    let status = state.status.clone();
    if debug.state.as_ref() != Some(&state) {
        debug.state = Some(state);
    }
    match status {
        xmlcraft_query::debug::Status::Running => ctx.request_repaint_after(std::time::Duration::from_millis(30)),
        xmlcraft_query::debug::Status::Paused => {}
        xmlcraft_query::debug::Status::Finished | xmlcraft_query::debug::Status::Stopped => {
            if run.0.is_done() {
                debug.run = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
    }
}

/// A file read and decoded.
pub(crate) fn read_decoded(path: &std::path::Path) -> Result<(String, String), String> {
    let loaded = xmlcraft_platform::files::read_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let decoded = xmlcraft_text::encoding::decode(&loaded.bytes, &xmlcraft_text::encoding::sniff(&loaded.bytes));
    let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    Ok((name, decoded.text))
}

/// What can be chosen as the other document: the label and where it comes from. Recomputed every frame from the session.
fn choices(app: &mut XmlCraftApp, bound: &Bound, sheet_shown: bool) -> Vec<(String, Other)> {
    let mut found: Vec<(String, Other)> = Vec::new();
    if !sheet_shown {
        // The stylesheet the document names: looked for again only when its text changed (it is a parse).
        let version = app.session.active_document().map_or(0, |d| d.editor().version());
        let current = app.query.xslt.named.as_ref().is_some_and(|n| n.doc == bound.id && n.version == version);
        if !current {
            let href = app.session.active_document().and_then(|d| stylesheet_of(&d.editor().text()));
            app.query.xslt.named = Some(NamedSheet { doc: bound.id, version, href });
        }
        if let Some(href) = app.query.xslt.named.as_ref().and_then(|n| n.href.clone()) {
            found.push((fmt(tl!("The one the document names ({href})"), &[("href", &href)]), Other::Named(href)));
        }
    }
    for other in app.session.documents().iter().filter(|d| d.id() != bound.id && d.language().is_xml()) {
        found.push((other.name().to_owned(), Other::Open(other.id())));
    }
    if let Some(Other::File(path)) = &app.query.xslt.other {
        let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        found.push((fmt(tl!("{name} (file)"), &[("name", &name)]), Other::File(path.clone())));
    }
    found
}

/// The body of the Query panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let bound = tools::bound(app);
    let sheet_shown = app.active_bar_kind(ui.ctx()) == Some(BarKind::Stylesheet);
    let usable = bound.as_ref().is_some_and(|b| b.xml);
    let choices = match &bound {
        Some(b) if usable && app.query.tab == Tab::Xslt => choices(app, b, sheet_shown),
        _ => Vec::new(),
    };
    // A choice that is gone (a document closed) gives way to the first one, and a missing one to the first.
    if app.query.tab == Tab::Xslt && !choices.iter().any(|(_, o)| Some(o) == app.query.xslt.other.as_ref()) {
        app.query.xslt.other = choices.first().map(|(_, o)| o.clone());
    }
    let typed = !app.query.expression.trim().is_empty();
    let debugging = app.query.debug.running();
    let xquery_updating = app.query.tab == Tab::XQuery && app.query.xquery.mode == Mode::Evaluate && app.xquery_updating();
    let (primary, icon, can, why_not) = match (app.query.tab, app.query.mode) {
        (Tab::XPath, Mode::Evaluate) => (tl!("Evaluate"), "search", usable && app.query.waiting.is_none() && typed, tl!("Type an expression first.")),
        (Tab::XPath, Mode::Profile) => {
            (tl!("Profile the expression"), "clock", usable && app.query.waiting.is_none() && typed, tl!("Type an expression first."))
        }
        (Tab::XPath, Mode::Debug) if debugging => (tl!("Stop debugging"), "square", true, ""),
        (Tab::XPath, Mode::Debug) => (tl!("Start debugging"), "chevron-right", usable && typed, tl!("Type an expression first.")),
        (Tab::XQuery, _) if app.query.xquery.mode == Mode::Debug && app.query.xquery.debug.running() => (tl!("Stop debugging"), "square", true, ""),
        (Tab::XQuery, _) if app.query.xquery.mode == Mode::Debug => (
            tl!("Start debugging"),
            "chevron-right",
            app.query.xquery.can_run(app.session.active_document().is_some_and(|d| d.language().is_xquery())),
            tl!("Type a query first."),
        ),
        (Tab::XQuery, _) if app.query.xquery.mode == Mode::Profile => (
            tl!("Profile the query"),
            "clock",
            app.query.xquery.can_run(app.session.active_document().is_some_and(|d| d.language().is_xquery())),
            tl!("Type a query first."),
        ),
        (Tab::XQuery, _) if xquery_updating => (
            tl!("Preview changes"),
            "chevron-right",
            app.query.xquery.can_run(app.session.active_document().is_some_and(|d| d.language().is_xquery())),
            tl!("Type a query first."),
        ),
        (Tab::XQuery, _) => (
            tl!("Run"),
            "chevron-right",
            app.query.xquery.can_run(app.session.active_document().is_some_and(|d| d.language().is_xquery())),
            tl!("Type a query first."),
        ),
        (Tab::Xslt, _) => {
            let ready = usable && app.query.xslt.other.is_some();
            let why = if sheet_shown { tl!("Choose the document to transform.") } else { tl!("Choose a stylesheet.") };
            match app.query.xslt.mode {
                Mode::Evaluate => (tl!("Transform"), "wand-sparkles", ready && app.query.xslt.waiting.is_none(), why),
                Mode::Profile => (tl!("Profile the transformation"), "clock", ready && app.query.xslt.waiting.is_none(), why),
                Mode::Debug if app.query.xslt.debug.running() => (tl!("Stop debugging"), "square", true, ""),
                Mode::Debug => (tl!("Start debugging"), "chevron-right", ready, why),
            }
        }
    };
    let mut asked = Asked { run: kit::tool_footer(ui, primary, Some(icon), can, why_not), ..Asked::default() };
    let version = app.session.active_document().map_or(0, |d| d.editor().version());
    if app.query.tab == Tab::Xslt
        && usable
        && let Some(b) = &bound
    {
        app.refresh_params(sheet_shown, b.id, version);
    }
    let mut xquery_asked: Option<crate::tools::xquery_tab::Asked> = None;
    kit::tool_body(ui, false, |ui| {
        kit::segmented(ui, &mut app.query.tab, &[(Tab::XPath, tl!("XPath")), (Tab::Xslt, tl!("XSLT")), (Tab::XQuery, tl!("XQuery"))]);
        ui.add_space(kit::GAP);
        if app.query.tab == Tab::XQuery {
            // The keys of the Debug mode, while the keyboard is in this panel.
            let keys = if app.query.xquery.mode == Mode::Debug && tools::had_keyboard(ui, Panel::Query) {
                debug_keys(ui)
            } else {
                xpath_lab::DebugAsk::default()
            };
            let mut x = crate::tools::xquery_tab::show(ui, app);
            let shown = std::mem::take(&mut x.debug);
            x.debug = xpath_lab::DebugAsk { action: shown.action.or(keys.action), toggle: shown.toggle || keys.toggle, ..shown };
            xquery_asked = Some(x);
            return;
        }
        let Some(bound) = &bound else {
            tools::needs(ui, tl!("Query needs an XML document"), tl!("Open one to evaluate XPath or to transform it with XSLT."));
            return;
        };
        tools::bound_line(ui, &bound.name);
        if !bound.xml {
            // (A result written as HTML or text is not XML, and its card is still wanted.)
            let stale = app.origins_stale();
            if app.query.tab == Tab::Xslt
                && app.origins_include_shown()
                && let Some(origins) = app.query.xslt.origins.as_deref()
            {
                app.query.xslt.ask = xslt_origins::card(ui, origins, stale);
                return;
            }
            tools::needs(ui, tl!("Query needs an XML document"), tl!("XPath and XSLT work on XML; this document is not XML."));
            return;
        }
        ui.add_space(kit::GAP);
        match app.query.tab {
            Tab::XPath => {
                // The keys of the Debug mode, while the keyboard is in this panel (F10 is Transform, so it is not one of them).
                if app.query.mode == Mode::Debug && tools::had_keyboard(ui, Panel::Query) {
                    asked.debug = debug_keys(ui);
                }
                let field = &mut app.query_assist.xpath;
                let ((submit, describe), (jump, debug)) =
                    tools::columns(ui, &mut app.query, |ui, tool| xpath_form(ui, tool, field), |ui, tool| xpath_results(ui, tool, bound.id, version));
                asked.run |= submit && can;
                asked.describe = describe;
                asked.jump = jump;
                if let Some(debug) = debug {
                    let keys = std::mem::take(&mut asked.debug);
                    asked.debug = xpath_lab::DebugAsk { action: debug.action.or(keys.action), toggle: debug.toggle || keys.toggle, ..debug };
                }
            }
            Tab::Xslt => {
                let caret = if sheet_shown { app.session.active_document().and_then(|d| primary_caret(d.editor())) } else { None };
                let sheet_text_len = if sheet_shown { app.session.active_document().map(|d| d.editor().text().len()) } else { None };
                if app.query.xslt.mode == Mode::Debug && tools::had_keyboard(ui, Panel::Query) {
                    asked.debug = debug_keys(ui);
                }
                let stale = app.origins_stale();
                let xslt = &mut app.query.xslt;
                if let Some(len) = sheet_text_len {
                    xslt.debug.breakpoints.retain(|&b| b < len);
                }
                let (pick, (jump, debug)) = if xslt.mode == Mode::Evaluate {
                    // (The card and the form can be taller than the panel.)
                    let pick = egui::ScrollArea::vertical()
                        .id_salt("xmlcraft-xslt-result")
                        .auto_shrink([false, false])
                        .show(ui, |ui| xslt_form(ui, xslt, &choices, sheet_shown, stale))
                        .inner;
                    (pick, (None, None))
                } else if ui.available_width() < tools::TWO_COLUMNS {
                    // One column: the form and the results are taller than the panel, so they scroll (not under the footer).
                    egui::ScrollArea::vertical()
                        .id_salt("xmlcraft-xslt-body")
                        .auto_shrink([false, false])
                        .show(ui, |ui| (xslt_form(ui, xslt, &choices, sheet_shown, stale), xslt_results(ui, xslt, bound.id, version, sheet_shown)))
                        .inner
                } else {
                    tools::columns(
                        ui,
                        xslt,
                        |ui, x| xslt_form(ui, x, &choices, sheet_shown, stale),
                        |ui, x| xslt_results(ui, x, bound.id, version, sheet_shown),
                    )
                };
                asked.pick_file = pick;
                asked.jump = jump;
                if let Some(debug) = debug {
                    let keys = std::mem::take(&mut asked.debug);
                    asked.debug = xpath_lab::DebugAsk { action: debug.action.or(keys.action), toggle: debug.toggle || keys.toggle, ..debug };
                }
                asked.xslt_caret = caret;
            }
            // (Drawn before the document checks: a query needs no XML document.)
            Tab::XQuery => {}
        }
    });
    asked.describe_result |= std::mem::take(&mut app.query.xslt.describe) || xquery_asked.as_ref().is_some_and(|x| x.describe);
    // The completion list of the field that was drawn (after the form, over the panel).
    match app.query.tab {
        Tab::XPath => app.query_field_popup(ui.ctx(), FieldKind::XPath),
        Tab::XQuery => app.query_field_popup(ui.ctx(), FieldKind::XQuery),
        Tab::Xslt => {}
    }
    if asked.describe {
        app.query_with_ai();
    }
    if asked.describe_result {
        app.transform_with_ai();
    }
    if asked.run && can {
        // Each tab has its own mode: the XSLT tab's is `xslt.mode`.
        let mode = if app.query.tab == Tab::Xslt { app.query.xslt.mode } else { app.query.mode };
        match (app.query.tab, mode) {
            (Tab::XPath, Mode::Debug) if debugging => {
                if let Some(run) = &app.query.debug.run {
                    run.0.stop();
                }
            }
            (Tab::XPath, Mode::Debug) => app.start_xpath_debug(),
            (Tab::XPath, _) => app.run_xpath(),
            (Tab::Xslt, Mode::Debug) if app.query.xslt.debug.running() => {
                if let Some(run) = &app.query.xslt.debug.run {
                    run.0.stop();
                }
            }
            (Tab::Xslt, Mode::Debug) => app.start_xslt_debug(sheet_shown),
            (Tab::Xslt, _) => app.run_transform(sheet_shown),
            (Tab::XQuery, _) => app.xquery_primary(),
        }
    }
    if let Some(x) = xquery_asked {
        // (Unless the footer's button did it this frame.)
        let pressed = asked.run && can;
        if x.run && !pressed && app.query.xquery.can_run(app.session.active_document().is_some_and(|d| d.language().is_xquery())) {
            app.xquery_primary();
        }
        app.xquery_debug_act(x.debug, x.caret);
        app.follow_xquery_debug();
        if let Some(range) = x.jump {
            match x.jump_doc {
                Some(id) => app.jump_in(id, range),
                None => app.jump_to(range),
            }
        }
        if x.pick_context {
            app.pick_xquery_context(ui.ctx());
        }
        if x.open_result {
            app.open_xquery_result();
        }
        if x.apply {
            app.apply_xquery_update();
        }
    }
    if let Some(ask) = app.query.xslt.ask.take() {
        app.origins_act(ask);
    }
    if app.query.tab == Tab::Xslt {
        app.xslt_debug_act(std::mem::take(&mut asked.debug), asked.xslt_caret);
        app.follow_xslt_debug(sheet_shown);
    } else if app.query.tab == Tab::XPath {
        app.debug_act(std::mem::take(&mut asked.debug));
    }
    if let Some(range) = asked.jump {
        app.jump_to(range);
    }
    if asked.pick_file {
        app.pick_query_file(ui.ctx());
    }
}

/// The keys of the Debug mode (F10 is Transform, so it is not one of them).
pub(crate) fn debug_keys(ui: &egui::Ui) -> xpath_lab::DebugAsk {
    let mut ask = xpath_lab::DebugAsk::default();
    let (key, shift) = ui.input(|i| {
        let key = [egui::Key::F5, egui::Key::F6, egui::Key::F9, egui::Key::F11].into_iter().find(|k| i.key_pressed(*k));
        (key, i.modifiers.shift)
    });
    match key {
        Some(egui::Key::F5) => ask.action = Some(xmlcraft_query::debug::Action::Continue),
        Some(egui::Key::F6) => ask.action = Some(xmlcraft_query::debug::Action::Over),
        Some(egui::Key::F9) => ask.toggle = true,
        Some(egui::Key::F11) if shift => ask.action = Some(xmlcraft_query::debug::Action::Out),
        Some(egui::Key::F11) => ask.action = Some(xmlcraft_query::debug::Action::Into),
        _ => {}
    }
    ask
}

/// Where the primary caret of an editor is (a byte offset).
pub(crate) fn primary_caret(editor: &xmlcraft_editor::Editor) -> Option<usize> {
    editor.selections().get(editor.primary_index()).map(|s| s.head)
}

/// The expression and its options. True when Cmd/Ctrl+Enter was pressed in the expression.
/// The expression and its options; says whether the expression is to be run, and whether one is to be described in words.
fn xpath_form(ui: &mut egui::Ui, tool: &mut QueryTool, field: &mut QueryField) -> (bool, bool) {
    let mut submit = false;
    let mut describe = false;
    let id = FieldKind::XPath.id();
    field.mode_row(ui, id, Some(&mut tool.expression), |ui| {
        kit::segmented(ui, &mut tool.mode, &[(Mode::Evaluate, tl!("Result")), (Mode::Profile, tl!("Profile")), (Mode::Debug, tl!("Debug"))]);
    });
    ui.add_space(kit::GAP);
    let marks = marks(tool);
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
        let job = xpath_lab::marked(ui, text.as_str(), &marks, wrap);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    field.keys(ui, id, &mut tool.expression);
    let output = egui::TextEdit::multiline(&mut tool.expression)
        .id(id)
        .desired_rows(3)
        .desired_width(f32::INFINITY)
        .code_editor()
        .hint_text(tl!("//item[@id = '7']/name"))
        .layouter(&mut layouter)
        .show(ui);
    let response = output.response.clone();
    widgets::name_for_assistive_technology(ui, &response, tl!("The XPath expression"));
    field.follow(ui, &response, &output, &tool.expression);
    if let Some(range) = output.cursor_range {
        let index = range.primary.index.0;
        tool.caret = Some(tool.expression.char_indices().nth(index).map_or(tool.expression.len(), |(b, _)| b));
    }
    if std::mem::take(&mut tool.focus) {
        response.request_focus();
    }
    if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
        submit = true;
    }
    // Ctrl/⌘+B in the expression: a breakpoint at the caret.
    if response.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B))
        && let Some(at) = tool.caret
    {
        tool.debug.toggle(at);
    }
    // A breakpoint past the end of an expression made shorter is gone.
    let length = tool.expression.len();
    if tool.debug.breakpoints.iter().any(|&b| b >= length) {
        tool.debug.breakpoints.retain(|&b| b < length);
    }
    match tool.mode {
        Mode::Evaluate => {
            describe = kit::pill(ui, kit::PillKind::Ghost, Some("wand-sparkles"), tl!("Describe it in words…")).clicked();
            kit::help(
                ui,
                tl!("Ctrl/⌘+Enter evaluates. Prefixes declared on the root element can be used; elements in a default namespace are *:name."),
            );
            ui.add(widgets::checkbox(&mut tool.trace_steps, tl!("Show the steps: the items each step of a path leaves, and its time")));
        }
        Mode::Profile => kit::help(
            ui,
            tl!(
                "Ctrl/⌘+Enter profiles: the expression runs once and each part of it is listed with how often it was evaluated and what it cost. A click on a row marks its part here."
            ),
        ),
        Mode::Debug => {}
    }
    if tool.mode == Mode::Profile
        && let Some(text) = tool.selected.as_ref().and_then(|s| tool.expression.get(s.clone()))
    {
        kit::help(ui, &fmt(tl!("Marked: {text}"), &[("text", text)]));
    }
    match tool.mode {
        Mode::Evaluate | Mode::Profile => {}
        Mode::Debug => {
            kit::help(ui, tl!("Ctrl/⌘+B (or F9) sets a breakpoint at the caret; breakpoints are underlined. Ctrl/⌘+Enter starts debugging."));
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for &b in &tool.debug.breakpoints {
                    let around: String = tool.expression.get(b..).unwrap_or_default().chars().take(12).collect();
                    let label = fmt(tl!("Remove the breakpoint at {at}"), &[("at", &around)]);
                    let r = ui.button(format!("● {around} ×"));
                    widgets::name_for_assistive_technology(ui, &r, &label);
                    if r.clicked() {
                        remove = Some(b);
                    }
                }
            });
            if let Some(b) = remove {
                tool.debug.toggle(b);
            }
        }
    }
    (submit, describe)
}

/// What to mark in the expression field: the debugger's place and its breakpoints, or the profile's heat and the row chosen.
fn marks(tool: &QueryTool) -> Marks {
    let same = |e: &str| e == tool.expression;
    match tool.mode {
        Mode::Evaluate => Marks::default(),
        Mode::Profile => match tool.profile.as_ref().filter(|p| same(&p.expression)) {
            Some(p) => Marks { selected: tool.selected.clone(), heat: xpath_lab::heat(&p.profile), ..Marks::default() },
            None => Marks::default(),
        },
        Mode::Debug => Marks {
            current: tool
                .debug
                .state
                .as_ref()
                .filter(|s| s.status == xmlcraft_query::debug::Status::Paused && same(&tool.debug.expression))
                .and_then(|s| s.at.as_ref())
                .map(|a| a.span.clone()),
            breakpoints: tool.debug.breakpoints.clone(),
            ..Marks::default()
        },
    }
}

/// The results of the mode: the items, the profile or the debugger. Returns the span of a node clicked, and what the debugger asked.
fn xpath_results(ui: &mut egui::Ui, tool: &mut QueryTool, doc: u64, version: u64) -> (Option<Range<usize>>, Option<xpath_lab::DebugAsk>) {
    match tool.mode {
        Mode::Evaluate => (evaluated(ui, tool, doc, version), None),
        Mode::Profile => {
            ui.add_space(kit::GAP);
            if tool.waiting.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Profiling…"));
                });
            }
            match tool.profile.as_ref().filter(|p| p.doc == doc) {
                Some(answer) => {
                    if let Some(span) = xpath_lab::profile_view(ui, answer, &mut tool.profile_view, tool.selected.as_ref()) {
                        tool.selected = Some(span);
                    }
                    if answer.version != version {
                        kit::help(ui, tl!("The document changed since: profile again."));
                    }
                }
                None => {
                    if tool.waiting.is_none() {
                        kit::help(ui, tl!("Press Profile (or Ctrl/⌘+Enter). Each part of the expression is listed with its hits and its time."));
                    }
                }
            }
            (None, None)
        }
        Mode::Debug => {
            ui.add_space(kit::GAP);
            let current = tool.debug.doc == doc && tool.debug.version == version;
            if tool.debug.doc != doc && tool.debug.state.is_some() {
                kit::help(ui, tl!("The session runs on another document."));
            }
            let ask = xpath_lab::debug_view(
                ui,
                &tool.debug,
                current,
                tl!("The document changed since the session started: its nodes are not selected in the text."),
            );
            (None, Some(ask))
        }
    }
}

/// What the last evaluation found, filling the rest of the panel. Returns the span of the node clicked.
fn evaluated(ui: &mut egui::Ui, tool: &mut QueryTool, doc: u64, version: u64) -> Option<Range<usize>> {
    ui.add_space(kit::GAP);
    if tool.waiting.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Evaluating…"));
        });
    }
    // The answer is for the document and the text it was asked on: another document's is not shown here, and a changed text's spans
    // no longer fit (the items stay, the clicks do not).
    let Some(answer) = tool.answer.as_ref().filter(|a| a.doc == doc) else {
        if tool.waiting.is_none() {
            kit::help(ui, tl!("Type an expression and press Ctrl/⌘+Enter. The items are listed here; a click on a node selects it in the text."));
        }
        return None;
    };
    let current = answer.version == version;
    let done = match &answer.outcome {
        Outcome::Failed(message) => {
            kit::banner(ui, Tone::Bad, message);
            return None;
        }
        Outcome::Items(done) => done,
    };
    let count = done.count.to_string();
    let mut summary = if done.count == 0 {
        tl!("The result is empty.").to_owned()
    } else if done.count > done.items.len() {
        fmt(tl!("{count} items; the first {shown} are listed."), &[("count", &count), ("shown", &done.items.len().to_string())])
    } else {
        fmt(tl!("{count} items. Click a node to select it in the text."), &[("count", &count)])
    };
    if !current {
        summary = fmt(tl!("{summary} The document changed since: evaluate again."), &[("summary", &summary)]);
    }
    kit::help(ui, &summary);
    if let Some(trace) = answer.trace.as_ref().filter(|_| tool.trace_steps) {
        steps(ui, trace);
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    let mut jump = None;
    egui::ScrollArea::vertical().id_salt("xmlcraft-xpath-items").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for item in done.items.iter().take(LISTED) {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
            let clickable = item.span.is_some() && current;
            let text = line(item);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, clickable, text.clone()));
            if clickable && response.hovered() {
                ui.painter().rect_filled(rect, 4.0, t.hover);
            }
            let color = if clickable { t.text } else { t.text_muted };
            ui.painter().with_clip_rect(rect).text(
                rect.left_center() + egui::vec2(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &text,
                egui::FontId::monospace(12.5),
                color,
            );
            let response = if item.cut { response.on_hover_text(tl!("The value is cut.")) } else { response };
            if clickable && crate::theme::hand(response).clicked() {
                jump = item.span.clone();
            }
        }
    });
    jump
}

/// The steps of a path, one line each.
fn steps(ui: &mut egui::Ui, trace: &xmlcraft_query::Trace) {
    let t = crate::theme::Tokens::get(ui.ctx());
    if !trace.is_path {
        kit::help(ui, tl!("This is not a path, so it is one step."));
    }
    for step in trace.steps.iter().take(STEPS_LISTED) {
        let label = match &step.error {
            Some(e) => fmt(tl!("{step}  →  {error}"), &[("step", &step.step), ("error", &e.to_string())]),
            None => fmt(
                tl!("{step}  →  {count} items, {micros} µs"),
                &[("step", &step.step), ("count", &step.count.to_string()), ("micros", &step.micros.to_string())],
            ),
        };
        let color = if step.error.is_some() { t.text_muted } else { t.text };
        ui.add(egui::Label::new(egui::RichText::new(label).monospace().color(color)).truncate());
    }
    if trace.steps.len() > STEPS_LISTED {
        kit::help(ui, &fmt(tl!("and {more} more steps"), &[("more", &(trace.steps.len() - STEPS_LISTED).to_string())]));
    }
    ui.add_space(kit::GAP);
}

/// The XSLT tab: which document is the stylesheet and which the source. True when "File…" was clicked.
fn xslt_form(ui: &mut egui::Ui, xslt: &mut Xslt, choices: &[(String, Other)], sheet_shown: bool, stale: bool) -> bool {
    let mut pick = false;
    kit::segmented(ui, &mut xslt.mode, &[(Mode::Evaluate, tl!("Result")), (Mode::Profile, tl!("Profile")), (Mode::Debug, tl!("Debug"))]);
    ui.add_space(kit::GAP);
    if xslt.mode == Mode::Evaluate
        && let Some(origins) = xslt.origins.as_deref()
    {
        xslt.ask = xslt_origins::card(ui, origins, stale);
        ui.add_space(kit::GAP);
    }
    let (role, what) = if sheet_shown {
        (tl!("This document is the stylesheet"), tl!("Transform this document"))
    } else {
        (tl!("This document is the source"), tl!("Stylesheet"))
    };
    kit::help(ui, role);
    ui.add_space(kit::GAP);
    let t = crate::theme::Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(what).font(crate::theme::medium(11.5)).color(t.text_muted));
    let current = choices.iter().find(|(_, o)| Some(o) == xslt.other.as_ref()).map(|(label, _)| label.clone()).unwrap_or_default();
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 90.0).max(120.0);
        let combo = egui::ComboBox::from_id_salt("xmlcraft-xslt-other").selected_text(current).width(width).show_ui(ui, |ui| {
            for (label, other) in choices {
                if ui.selectable_label(xslt.other.as_ref() == Some(other), label).clicked() {
                    xslt.other = Some(other.clone());
                    xslt.error = None;
                }
            }
        });
        let label = if sheet_shown { tl!("The document to transform") } else { tl!("The stylesheet") };
        widgets::name_for_assistive_technology(ui, &combo.response, label);
        if ui.button(tl!("File…")).clicked() {
            pick = true;
        }
    });
    if choices.is_empty() {
        kit::help(
            ui,
            if sheet_shown {
                tl!("No other XML document is open. Open the document to transform, or choose a file.")
            } else {
                tl!("The document names no stylesheet, and no other document is open to use as one. Open a stylesheet, or choose a file.")
            },
        );
    }
    parameters(ui, xslt);
    if xslt.mode == Mode::Evaluate {
        ui.add_space(4.0);
        let r = ui.add(widgets::checkbox(&mut xslt.map, tl!("Keep where the result came from")));
        r.on_hover_text(tl!(
            "Click in the result to see the instruction and the source node behind a place, and in the stylesheet or the source to see what was written from there."
        ));
        // (A transformation is described for the document shown, so not while that is the stylesheet.)
        if !sheet_shown && kit::pill(ui, kit::PillKind::Ghost, Some("wand-sparkles"), tl!("Describe the result in words…")).clicked() {
            xslt.describe = true;
        }
    }
    // (While a session runs, the help gives its room to what the debugger shows.)
    if !xslt.debugging() {
        ui.add_space(4.0);
        kit::help(ui, tl!("The engine implements part of XSLT 3.0; what it does not implement is said, and nothing is changed."));
    }
    if xslt.mode == Mode::Debug {
        xslt_breakpoints(ui, xslt, sheet_shown);
    }
    if xslt.waiting.is_some() {
        ui.add_space(kit::GAP);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if xslt.profiling { tl!("Profiling…") } else { tl!("Transforming…") });
        });
    }
    if let Some(messages) = &xslt.messages {
        ui.add_space(kit::GAP);
        kit::banner(ui, Tone::Neutral, messages);
    }
    if let Some(message) = &xslt.error {
        ui.add_space(kit::GAP);
        kit::banner(ui, Tone::Bad, message);
    }
    pick
}

/// What xsl:message said, as the XSLT tab shows it (none when it said nothing).
fn messages_text(messages: &[String], dropped: usize) -> Option<String> {
    if messages.is_empty() && dropped == 0 {
        return None;
    }
    let mut text = tl!("xsl:message said:").to_owned();
    for m in messages {
        text.push('\n');
        text.push_str(m);
    }
    if dropped > 0 {
        text.push('\n');
        text.push_str(&fmt(tl!("(and {count} more messages)"), &[("count", &dropped.to_string())]));
    }
    Some(text)
}

/// The breakpoints of the XSLT debugger: places in the stylesheet, each removable.
fn xslt_breakpoints(ui: &mut egui::Ui, xslt: &mut Xslt, sheet_shown: bool) {
    ui.add_space(kit::GAP);
    if !sheet_shown {
        kit::help(ui, tl!("Show the stylesheet to set breakpoints at its caret and to follow the run in it."));
    } else if !xslt.debugging() {
        kit::help(
            ui,
            tl!(
                "Toggle breakpoint (or F9 here) sets one at the caret in the stylesheet: in an expression, at its part there; elsewhere on a line, at its first expression; elsewhere in a template, at its start."
            ),
        );
    }
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for &b in &xslt.debug.breakpoints {
            let line = xslt.debug.expression.get(..b).map_or(1, |t| t.matches('\n').count() + 1);
            let label = fmt(tl!("● line {line} ×"), &[("line", &line.to_string())]);
            let r = ui.button(&label);
            widgets::name_for_assistive_technology(ui, &r, &fmt(tl!("Remove the breakpoint on line {line}"), &[("line", &line.to_string())]));
            if r.clicked() {
                remove = Some(b);
            }
        }
    });
    if let Some(b) = remove {
        xslt.debug.toggle(b);
    }
}

/// The results of the XSLT tab's Profile and Debug modes. Returns a place to select (in the stylesheet or the document shown), and
/// what the debugger asked.
fn xslt_results(
    ui: &mut egui::Ui,
    xslt: &mut Xslt,
    doc: u64,
    version: u64,
    sheet_shown: bool,
) -> (Option<Range<usize>>, Option<xpath_lab::DebugAsk>) {
    match xslt.mode {
        Mode::Evaluate => (None, None),
        Mode::Profile => {
            ui.add_space(kit::GAP);
            let Some(answer) = xslt.profile.as_ref() else {
                if xslt.waiting.is_none() {
                    kit::help(
                        ui,
                        tl!(
                            "Press Profile the transformation. Each template rule, each instruction and each part of the stylesheet's expressions is listed with its hits and its time."
                        ),
                    );
                }
                return (None, None);
            };
            // A place is selected when the stylesheet profiled is the document shown, as it was.
            let placeable = answer.sheet_shown && sheet_shown && answer.answer.doc == doc && answer.answer.version == version;
            ui.add_space(kit::GAP);
            kit::segmented(ui, &mut xslt.cost_view, &[(CostView::Rules, tl!("Template rules")), (CostView::Instructions, tl!("Instructions"))]);
            let mut jump = match xslt.cost_view {
                CostView::Rules => templates_table(ui, answer, xslt.selected.as_ref()),
                CostView::Instructions => instructions_table(ui, answer, xslt.selected.as_ref()),
            };
            ui.add_space(kit::GAP);
            if let Some(span) = xpath_lab::profile_view(ui, &answer.answer, &mut xslt.profile_view, xslt.selected.as_ref()) {
                jump = Some(span);
            }
            if let Some(span) = &jump {
                xslt.selected = Some(span.clone());
            }
            if !placeable {
                kit::help(ui, tl!("Show the stylesheet, as it was profiled, to select the places in it."));
            }
            (jump.filter(|_| placeable), None)
        }
        Mode::Debug => {
            ui.add_space(kit::GAP);
            // The nodes are the source document's: they are selected when it is the document shown, as it was.
            let current = !xslt.debug_sheet_shown && !sheet_shown && xslt.debug.doc == doc && xslt.debug.version == version;
            let stale = if sheet_shown {
                tl!("The stylesheet is shown: the run is followed in it, and the document's nodes are selected when the document is shown.")
            } else {
                tl!("The document changed since the session started: its nodes are not selected in the text.")
            };
            let ask = xpath_lab::debug_view(ui, &xslt.debug, current, stale);
            (None, Some(ask))
        }
    }
}

/// The template rules of a profile, the costliest first. Returns the start tag of the one clicked.
fn templates_table(ui: &mut egui::Ui, answer: &XsltProfileAnswer, selected: Option<&Range<usize>>) -> Option<Range<usize>> {
    let rows: Vec<xpath_lab::CostRow> = answer
        .templates
        .iter()
        .map(|p| xpath_lab::CostRow {
            name: format!("{}{}", p.line.map(|l| format!("{l}: ")).unwrap_or_default(), p.template.label),
            muted: p.template.builtin,
            span: p.template.span.clone(),
            hits: p.hits,
            self_instructions: p.self_instructions,
            total_instructions: p.total_instructions,
            self_nanos: p.self_nanos,
            total_nanos: p.total_nanos,
        })
        .collect();
    let table = xpath_lab::CostTable {
        title: "",
        first: tl!("Template rule"),
        salt: "xmlcraft-xslt-templates",
        timed: answer.answer.profile.timed,
        sort: true,
        outside: Some((tl!("Outside every rule: {cost} {unit}"), answer.outside_nanos, answer.outside_instructions)),
    };
    xpath_lab::cost_table(ui, &table, &rows, selected)
}

/// The instructions of a profile (`xsl:for-each select="…"`, `<li>`, …), the costliest first. Returns the start tag of the one clicked.
fn instructions_table(ui: &mut egui::Ui, answer: &XsltProfileAnswer, selected: Option<&Range<usize>>) -> Option<Range<usize>> {
    if answer.instructions.is_empty() {
        kit::help(ui, tl!("No instruction of the stylesheet ran."));
        return None;
    }
    let rows: Vec<xpath_lab::CostRow> = answer
        .instructions
        .iter()
        .map(|p| xpath_lab::CostRow {
            name: format!("{}: {}", p.line, p.label),
            muted: false,
            span: Some(p.span.clone()),
            hits: p.hits,
            self_instructions: p.self_instructions,
            total_instructions: p.total_instructions,
            self_nanos: p.self_nanos,
            total_nanos: p.total_nanos,
        })
        .collect();
    let table = xpath_lab::CostTable {
        title: "",
        first: tl!("Instruction"),
        salt: "xmlcraft-xslt-instructions",
        timed: answer.answer.profile.timed,
        sort: true,
        outside: None,
    };
    xpath_lab::cost_table(ui, &table, &rows, selected)
}

impl Xslt {
    /// A debugging session of the Debug mode is going.
    fn debugging(&self) -> bool {
        self.mode == Mode::Debug && self.debug.running()
    }

    /// Take the parameters the stylesheet declares into the table: a row that is there keeps what was typed, a new one starts from the
    /// default when that is a literal.
    fn fill_params(&mut self, declared: &[xmlcraft_query::DeclaredParam]) {
        self.params.retain(|r| !r.declared || declared.iter().any(|d| d.name == r.name));
        for d in declared {
            if let Some(row) = self.params.iter_mut().find(|r| r.name == d.name) {
                row.declared = true;
                row.default = d.select.clone().unwrap_or_default();
                continue;
            }
            let mut row = ParamRow { name: d.name.clone(), declared: true, default: d.select.clone().unwrap_or_default(), ..ParamRow::default() };
            match d.select.as_deref().and_then(xmlcraft_query::literal_default) {
                Some(xmlcraft_query::ParamValue::String(s)) => (row.kind, row.value, row.pass) = (ParamKind::Text, s, true),
                Some(xmlcraft_query::ParamValue::Number(n)) => (row.kind, row.value, row.pass) = (ParamKind::Number, n, true),
                Some(xmlcraft_query::ParamValue::Boolean(b)) => (row.kind, row.value, row.pass) = (ParamKind::Boolean, b.to_string(), true),
                // No default: the empty string, passed. An expression: the stylesheet's own default stays until the row is ticked.
                None => row.pass = d.select.is_none(),
            }
            self.params.push(row);
        }
    }

    /// The parameters to pass: the ticked rows with a name.
    fn to_params(&self) -> Result<Vec<xmlcraft_query::Param>, String> {
        let mut out = Vec::new();
        for row in self.params.iter().filter(|r| r.pass && !r.name.trim().is_empty()) {
            let value = match row.kind {
                ParamKind::Text => xmlcraft_query::ParamValue::String(row.value.clone()),
                ParamKind::Number if row.value.trim().parse::<f64>().is_ok() => xmlcraft_query::ParamValue::Number(row.value.trim().to_owned()),
                ParamKind::Number => {
                    return Err(fmt(tl!("The parameter {name} is a number: {value} is not one."), &[("name", &row.name), ("value", &row.value)]));
                }
                ParamKind::Boolean => match row.value.trim() {
                    "true" | "1" => xmlcraft_query::ParamValue::Boolean(true),
                    "false" | "0" => xmlcraft_query::ParamValue::Boolean(false),
                    other => return Err(fmt(tl!("The parameter {name} is true or false, not {value}."), &[("name", &row.name), ("value", other)])),
                },
            };
            out.push(xmlcraft_query::Param { name: row.name.trim().to_owned(), value });
        }
        Ok(out)
    }
}

/// The Parameters table: tick, name, type, value, remove.
fn parameters(ui: &mut egui::Ui, xslt: &mut Xslt) {
    kit::section(ui, tl!("Parameters"), |ui| {
        let mut remove = None;
        for (i, row) in xslt.params.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(widgets::checkbox(&mut row.pass, "")).on_hover_text(tl!("Pass this parameter"));
                let name = ui.add(egui::TextEdit::singleline(&mut row.name).desired_width(80.0).hint_text(tl!("name")));
                widgets::name_for_assistive_technology(ui, &name, tl!("The parameter's name"));
                egui::ComboBox::from_id_salt(("xmlcraft-xslt-param-kind", i)).selected_text(row.kind.label()).width(70.0).show_ui(ui, |ui| {
                    for k in [ParamKind::Text, ParamKind::Number, ParamKind::Boolean] {
                        ui.selectable_value(&mut row.kind, k, k.label());
                    }
                });
                let hint = if row.default.is_empty() { String::new() } else { fmt(tl!("default: {select}"), &[("select", &row.default)]) };
                // (Room is left for the remove button, so that it is not pushed out of a narrow panel.)
                let width = (ui.available_width() - 28.0).max(40.0);
                let value = ui.add(egui::TextEdit::singleline(&mut row.value).desired_width(width).hint_text(hint));
                widgets::name_for_assistive_technology(ui, &value, tl!("The parameter's value"));
                if ui.small_button("×").on_hover_text(tl!("Remove")).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            xslt.params.remove(i);
        }
        ui.horizontal(|ui| {
            if ui.small_button(tl!("Add parameter")).clicked() && xslt.params.len() < xmlcraft_query::MAX_PARAMS {
                xslt.params.push(ParamRow { pass: true, ..ParamRow::default() });
            }
            if ui.small_button(tl!("Read from the stylesheet")).clicked() {
                xslt.read_now = true;
            }
        });
        if !xslt.debugging() {
            kit::help(ui, tl!("Global xsl:param values. A parameter whose default is an expression keeps it until its box is ticked."));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_parameters_fill_the_table_keep_what_was_typed_and_pass_the_ticked_ones() {
        use xmlcraft_query::{DeclaredParam, ParamValue};
        let d = |name: &str, select: Option<&str>| DeclaredParam { name: name.to_owned(), select: select.map(str::to_owned) };
        let mut x = Xslt::default();
        x.fill_params(&[d("who", Some("'world'")), d("n", Some("2")), d("flag", Some("true()")), d("expr", Some("count(//i)")), d("none", None)]);
        let params = x.to_params().expect("params");
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["who", "n", "flag", "none"], "the expression default is not passed until ticked");
        assert_eq!(params[0].value, ParamValue::String("world".to_owned()));
        assert_eq!(params[1].value, ParamValue::Number("2".to_owned()));
        assert_eq!(params[2].value, ParamValue::Boolean(true));
        // A typed value survives a re-read; a parameter the stylesheet dropped goes; a hand-made row stays.
        x.params[0].value = "Rex".to_owned();
        x.params.push(ParamRow { name: "mine".into(), value: "1".into(), kind: ParamKind::Number, pass: true, ..ParamRow::default() });
        x.fill_params(&[d("who", Some("'world'"))]);
        let names: Vec<&str> = x.params.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["who", "mine"]);
        assert_eq!(x.params[0].value, "Rex");
        x.params[1].value = "x".to_owned();
        assert!(x.to_params().expect_err("not a number").contains("mine"));
    }

    fn item(kind: &str, name: &str, path: Option<&str>, text: &str) -> ResultItem {
        ResultItem {
            kind: kind.to_owned(),
            name: name.to_owned(),
            path: path.map(str::to_owned),
            span: None,
            text: text.to_owned(),
            unmapped: false,
            cut: false,
        }
    }

    #[test]
    fn an_item_is_one_line_with_what_it_is_where_it_is_and_what_it_holds() {
        assert_eq!(line(&item("element", "i", Some("/r[1]/i[1]"), "<i/>")), "element i  /r[1]/i[1]   <i/>");
        assert_eq!(line(&item("xs:integer", "", None, "3")), "xs:integer   3");
        let long = item("xs:string", "", None, &"é".repeat(300));
        assert!(line(&long).ends_with('…') && line(&long).chars().count() < 140, "a long value is cut by characters, not bytes");
        assert!(!line(&item("text", "", None, "a\nb")).contains('\n'), "a line break does not break the list");
    }

    #[test]
    fn an_error_says_what_failed_its_code_and_where_in_the_expression() {
        let e = QueryError { phase: Phase::Compile, code: "XPST0003".into(), message: "bad".into(), span: Some(2..3) };
        assert_eq!(describe(&e), "The expression is not valid (XPST0003): bad — at character 3 of the expression");
        let e = QueryError { phase: Phase::Document, code: String::new(), message: "x".into(), span: None };
        assert_eq!(describe(&e), "The document cannot be read: x");
    }

    #[test]
    fn a_result_is_named_after_its_source_and_what_it_looks_like() {
        assert_eq!(result_name("order.xml", "html"), "order-result.html");
        assert_eq!(result_name("a.b.xml", "txt"), "a.b-result.txt");
        assert_eq!(result_name("Untitled-1", "xml"), "Untitled-1-result.xml");
        assert_eq!(result_extension("<!DOCTYPE html><html/>"), "html");
        assert_eq!(result_extension("  <r/>"), "xml");
        assert_eq!(result_extension("{\"a\": 1}"), "json");
        assert_eq!(result_extension("plain"), "txt");
    }
}
