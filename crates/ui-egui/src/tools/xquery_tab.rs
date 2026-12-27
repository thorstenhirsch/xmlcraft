//! The XQuery tab of the Query tool window: a query run on a worker thread (`xmlcraft_xquery`), with the document being shown as
//! its context item when it is XML, or the document's own text as the query when it is an XQuery (`.xq`, `.xquery`, …). The items
//! of the result are listed (a click on a node of the document selects it in the text); the result serialized can be opened as a
//! new document. External variables are given in a table like the XSLT parameters. Nothing is changed by a query that is not updating.
//!
//! **Updating queries** (XQuery Update Facility 3.0: insert, delete, replace, rename): Run becomes Preview changes. The query runs
//! on the worker (`xmlcraft_xquery::update`) and its changes are listed, each with its place, its kind and an excerpt of the text
//! before and after; a click selects the place. Apply makes them as one edit of the document (one Undo takes them back), only while
//! the document is as it was previewed.
//!
//! **Profile**: the query is run once with the profiler (`xmlcraft_xquery::profile`, on the same worker) and its declared functions
//! (calls, total and own cost), its FLWOR clauses (hits, total and own cost) and its parts (as the XPath tab lists them: hot spots or
//! the tree) are listed. A click on a row selects its place: in the query field (where the costly parts are tinted), or in the
//! editor when the shown document is the query, as it was profiled.
//!
//! **Debug**: the query runs in the debugger (`xmlcraft_xquery::debug`, on its own thread), with the XPath tab's controls, keys and
//! panes; the call stack lists the declared functions with their arguments. Each stop is followed in the query: selected in the
//! editor when the shown document is the query, marked in the query field otherwise. A breakpoint is toggled at the caret (the
//! editor's, or the field's), underlined in the field and listed by its line.
//!
//! **Context of a query document**: when the shown document is the query, the Context picker chooses its context item: none, an
//! open XML document, or a file; the choice is remembered for each query document. **Modules**: a query's `import module` is
//! read through the app's resolver (open documents first, the catalogs, files), relative to the query document, or to the shown
//! XML document when the query is typed in the field.

use std::ops::Range;
use std::path::PathBuf;

use xmlcraft_engine::xquery::{XQueryJob, XQueryMode};
use xmlcraft_xquery::{
    ClauseProfile, Evaluated, FunctionCost, FunctionProfile, Options, ParamValue, Phase, QueryError, Serialization, Update, Variable,
};

use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::tools::query::line;
use crate::tools::query_assist::FieldKind;
use crate::tools::xpath_lab::{self, CostRow, CostTable, DebugAsk, DebugTool, Marks, Mode, ProfileAnswer, ProfileView, Running};
use crate::{Panel, XmlCraftApp, widgets};

/// The most bytes of a document or query the tab works on.
const MAX_BYTES: usize = 16 * 1024 * 1024;
/// The most items the list draws.
const LISTED: usize = 500;
/// The most variables in the table.
const MAX_VARIABLES: usize = 64;
const ROW: f32 = 22.0;
/// The least height of the parts of a profile.
const PARTS_HEIGHT: f32 = ROW * 12.0 + 90.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VarKind {
    #[default]
    Text,
    Number,
    Boolean,
}

impl VarKind {
    fn label(self) -> &'static str {
        match self {
            VarKind::Text => tl!("string"),
            VarKind::Number => tl!("number"),
            VarKind::Boolean => tl!("boolean"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct VarRow {
    name: String,
    value: String,
    kind: VarKind,
}

/// How the result is written when it is opened as a document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Method {
    #[default]
    Xml,
    Json,
    Text,
    Adaptive,
}

impl Method {
    fn serialization(self) -> Serialization {
        match self {
            Method::Xml => Serialization::Xml,
            Method::Json => Serialization::Json,
            Method::Text => Serialization::Text,
            Method::Adaptive => Serialization::Adaptive,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Method::Xml => "xml",
            Method::Json => "json",
            Method::Text | Method::Adaptive => "txt",
        }
    }
}

/// What a query document runs on (its context item), chosen in the Context picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContextChoice {
    /// No context item.
    #[default]
    None,
    /// An open XML document, by its id.
    Open(u64),
    /// A file, read when the query runs.
    File(std::path::PathBuf),
}

/// What the tab runs: the query, where it is, and its context document.
struct Inputs {
    query: String,
    /// The location of the query (a path; empty for none): what its module imports are relative to.
    location: String,
    context: Option<String>,
    /// The open document that is the context, and its version.
    context_id: Option<(u64, u64)>,
    /// The query document and its version, when the query is the shown document.
    query_doc: Option<(u64, u64)>,
    namespaces: Vec<(String, String)>,
    /// The file that is the context, when it is one (its changes can be previewed, not applied).
    file: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Failure {
    text: String,
    /// Where in the query.
    span: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Answer {
    /// The document that was the context, and its version (the items' places are only good for that text).
    context: Option<(u64, u64)>,
    /// The query that was run (an error's place is in it).
    query: String,
    outcome: Result<(Evaluated, Option<String>), Failure>,
    method: Method,
    /// The changes of an updating query (its result is the query's value besides them).
    update: Option<Box<Update>>,
    /// The external variables it was run with (changes are applied only while the query and its variables are these).
    vars: Vec<VarRow>,
    /// The file that was the context (not an open document).
    file: Option<PathBuf>,
}

/// A profile of a query, and what it was asked on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Profiled {
    /// The parts: `doc` and `version` are the query document's when the query was the document shown (else 0), `expression` the
    /// query.
    answer: ProfileAnswer,
    functions: Vec<FunctionProfile>,
    clauses: Vec<ClauseProfile>,
    outside: FunctionCost,
    /// The query was the document shown.
    from_doc: bool,
}

/// The XQuery tab's form and its last answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct XQueryTab {
    pub(crate) query: String,
    /// Result or Profile.
    pub(crate) mode: Mode,
    vars: Vec<VarRow>,
    method: Method,
    waiting: Option<u64>,
    answer: Option<Answer>,
    /// The last profile, how it is listed, and the place chosen in it.
    profile: Option<Profiled>,
    profile_view: ProfileView,
    selected: Option<Range<usize>>,
    /// What the request being waited for was asked on, when it is a profile: the query document (or none) and its version.
    profiling: Option<(Option<u64>, u64)>,
    /// The Debug mode: its `doc` and `version` are the context document's (its nodes are selected when it is shown), its
    /// `expression` the query, its breakpoints places in the query.
    pub(crate) debug: DebugTool,
    /// The query document and its version, when the session runs the document shown.
    debug_doc: Option<(u64, u64)>,
    /// The stop last selected in the query document.
    followed: u64,
    /// Where the caret was in the query field (a byte offset), for a breakpoint.
    caret: Option<usize>,
    /// Give the keyboard to the query field at the next frame.
    pub(crate) focus: bool,
    /// Run as soon as the tab is drawn (the command bar's Run on an XQuery document).
    pub(crate) run_now: bool,
    /// The last query looked at and whether it is updating (so that the text is not read again every frame).
    updating: Option<Classified>,
    /// What the last Apply did.
    applied: Option<String>,
    /// The context chosen for each query document (by its id).
    pub(crate) contexts: Vec<(u64, ContextChoice)>,
}

/// Whether a query is updating, and what it was read for: the query (the query document's id and version, or the tab's text) and
/// the context document (its id and version: the prefixes its root binds are the query's, as in the run).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Classified {
    query: Result<(u64, u64), String>,
    context: Option<(u64, u64)>,
    /// A file chosen as the context, and when it was last changed (its prefixes are read from it).
    file: Option<FileStamp>,
    updating: bool,
}

/// A file and when it was last changed (`None` when that cannot be read): it is read again when this changes.
pub(crate) type FileStamp = (PathBuf, Option<std::time::SystemTime>);

/// The file and its stamp.
pub(crate) fn file_stamp(path: &std::path::Path) -> FileStamp {
    (path.to_path_buf(), std::fs::metadata(path).and_then(|m| m.modified()).ok())
}

/// What a frame of the tab asked for.
#[derive(Default)]
pub(crate) struct Asked {
    pub(crate) run: bool,
    pub(crate) jump: Option<Range<usize>>,
    /// The document the jump is in, when it is not the shown one (the context document of a query document): it is shown first.
    pub(crate) jump_doc: Option<u64>,
    /// Choose a file as the context of the shown query document.
    pub(crate) pick_context: bool,
    pub(crate) open_result: bool,
    /// "Describe the result in words…" was clicked.
    pub(crate) describe: bool,
    /// Apply the previewed changes of an updating query.
    pub(crate) apply: bool,
    /// What the Debug mode asked for (its buttons; the keys are added by the panel).
    pub(crate) debug: DebugAsk,
    /// Where a breakpoint is toggled: the caret in the query (the editor's or the field's).
    pub(crate) caret: Option<usize>,
}

fn describe(e: &QueryError) -> String {
    let what = match e.phase {
        Phase::Document => tl!("The document cannot be read"),
        Phase::Compile => tl!("The query is not valid"),
        Phase::Run => tl!("The query failed"),
    };
    if e.code.is_empty() { format!("{what}: {}", e.message) } else { format!("{what}: {} {}", e.code, e.message) }
}

/// Line and column (1-based, in characters) of a byte offset of `text`.
fn line_column(text: &str, at: usize) -> (usize, usize) {
    let before = text.get(..at.min(text.len())).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}

/// The external variables a query declares (`declare variable $x external;`), when it reads.
fn declared_variables(query: &str) -> Vec<String> {
    let Ok(module) = xmlcraft_xquery::parse::parse(query, &[]) else { return Vec::new() };
    module
        .prolog
        .iter()
        .filter_map(|d| match &d.value {
            xmlcraft_xquery::ast::Decl::Variable { name, external: true, .. } => Some(xmlcraft_xquery::ast::written(name)),
            _ => None,
        })
        .collect()
}

impl XQueryTab {
    /// Whether Run can be pressed: nothing is running, and there is a query (typed, or the shown document).
    pub(crate) fn can_run(&self, shown_query: bool) -> bool {
        self.waiting.is_none() && (shown_query || !self.query.trim().is_empty())
    }

    fn variables(&self) -> Result<Vec<Variable>, String> {
        let mut out = Vec::new();
        for row in self.vars.iter().filter(|r| !r.name.trim().is_empty()) {
            let value = match row.kind {
                VarKind::Text => ParamValue::String(row.value.clone()),
                VarKind::Number => {
                    if row.value.trim().parse::<f64>().is_err() {
                        return Err(fmt(tl!("${name} is not a number."), &[("name", row.name.trim())]));
                    }
                    ParamValue::Number(row.value.trim().to_owned())
                }
                VarKind::Boolean => match row.value.trim() {
                    "true" | "1" => ParamValue::Boolean(true),
                    "false" | "0" | "" => ParamValue::Boolean(false),
                    _ => return Err(fmt(tl!("${name} is true or false."), &[("name", row.name.trim())])),
                },
            };
            out.push(Variable { name: row.name.trim().to_owned(), value });
        }
        Ok(out)
    }

    /// Add rows for the external variables the query declares that the table does not have.
    fn read_variables(&mut self, query: &str) {
        for name in declared_variables(query) {
            if self.vars.len() < MAX_VARIABLES && !self.vars.iter().any(|r| r.name == name) {
                self.vars.push(VarRow { name, ..VarRow::default() });
            }
        }
    }
}

impl XQueryTab {
    /// The context chosen for the query document `doc`.
    pub(crate) fn context_of(&self, doc: u64) -> ContextChoice {
        self.contexts.iter().find(|(d, _)| *d == doc).map(|(_, c)| c.clone()).unwrap_or_default()
    }

    pub(crate) fn set_context(&mut self, doc: u64, choice: ContextChoice) {
        self.contexts.retain(|(d, _)| *d != doc);
        if choice != ContextChoice::None {
            self.contexts.push((doc, choice));
        }
    }
}

impl XmlCraftApp {
    /// What the tab would run now: the shown query document on its chosen context, or the tab's query on the shown XML document.
    fn xquery_inputs(&self) -> Result<Inputs, String> {
        let tab = &self.query.xquery;
        let doc = self.session.active_document();
        let path = |d: &xmlcraft_engine::Document| d.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut inputs = match doc {
            Some(d) if d.language().is_xquery() => {
                let mut file = None;
                let (context, context_id) = match tab.context_of(d.id()) {
                    ContextChoice::None => (None, None),
                    ContextChoice::Open(id) => {
                        let c = self
                            .session
                            .position_of(id)
                            .and_then(|i| self.session.document(i))
                            .filter(|c| c.language().is_xml())
                            .ok_or_else(|| tl!("The context document is no longer open: choose another one.").to_owned())?;
                        (Some(c.editor().text()), Some((c.id(), c.editor().version())))
                    }
                    ContextChoice::File(p) => {
                        let text = crate::tools::query::read_decoded(&p)?.1;
                        file = Some(p);
                        (Some(text), None)
                    }
                };
                Inputs {
                    query: d.editor().text(),
                    location: path(d),
                    context,
                    context_id,
                    query_doc: Some((d.id(), d.editor().version())),
                    namespaces: Vec::new(),
                    file,
                }
            }
            Some(d) if d.language().is_xml() => Inputs {
                query: tab.query.clone(),
                location: path(d),
                context: Some(d.editor().text()),
                context_id: Some((d.id(), d.editor().version())),
                query_doc: None,
                namespaces: Vec::new(),
                file: None,
            },
            _ => Inputs {
                query: tab.query.clone(),
                location: String::new(),
                context: None,
                context_id: None,
                query_doc: None,
                namespaces: Vec::new(),
                file: None,
            },
        };
        if inputs.query.len() > MAX_BYTES || inputs.context.as_ref().is_some_and(|c| c.len() > MAX_BYTES) {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            return Err(fmt(tl!("The query or the document is larger than {limit} MB."), &[("limit", &limit)]));
        }
        inputs.namespaces = inputs.context.as_deref().map(xmlcraft_engine::xpath::root_namespaces).unwrap_or_default();
        Ok(inputs)
    }

    /// Run XQuery…: show the Query panel on its XQuery tab. On an XQuery document, its text is the query and it is run at once.
    pub(crate) fn open_xquery(&mut self) {
        if !self.show_tool(Panel::Query) {
            return;
        }
        self.query.tab = crate::tools::query::Tab::XQuery;
        let shown_is_query = self.session.active_document().is_some_and(|d| d.language().is_xquery());
        if shown_is_query {
            self.query.xquery.run_now = true;
        } else {
            self.query.xquery.focus = true;
        }
    }

    /// Ask the worker to run the query: the shown XQuery document, or the tab's query on the shown document.
    pub(crate) fn run_xquery(&mut self) {
        let tab = &mut self.query.xquery;
        let fail = |tab: &mut XQueryTab, text: String| {
            // (In the Profile mode a profile of an earlier run is not shown as if it were this one's.)
            if tab.mode == Mode::Profile {
                tab.profile = None;
                tab.selected = None;
            }
            tab.answer = Some(Answer {
                context: None,
                query: String::new(),
                outcome: Err(Failure { text, span: None }),
                method: tab.method,
                update: None,
                vars: Vec::new(),
                file: None,
            })
        };
        let variables = match tab.variables() {
            Ok(v) => v,
            Err(why) => return fail(tab, why),
        };
        let inputs = match self.xquery_inputs() {
            Ok(i) => i,
            Err(why) => return fail(&mut self.query.xquery, why),
        };
        let open = self.open_documents();
        let Inputs { query, location, context, context_id, query_doc, namespaces, file } = inputs;
        let tab = &mut self.query.xquery;
        self.generate_serial += 1;
        let serial = self.generate_serial;
        let profile = tab.mode == Mode::Profile;
        // (The worker reads whether the query is updating, with these options: an updating one gives its changes.)
        let mode = if profile { XQueryMode::Profile } else { XQueryMode::Run };
        let serialize = (!profile).then(|| tab.method.serialization());
        let options = Options { namespaces, variables, serialize, location, ..Options::default() };
        tab.applied = None;
        tab.answer = Some(Answer {
            context: context_id,
            query: query.clone(),
            outcome: Err(Failure { text: String::new(), span: None }),
            method: tab.method,
            update: None,
            vars: tab.vars.clone(),
            file,
        });
        tab.waiting = Some(serial);
        tab.profiling = profile.then(|| (query_doc.map(|d| d.0), query_doc.map_or(0, |d| d.1)));
        if profile {
            tab.selected = None;
        }
        self.xquery.submit(XQueryJob { serial, query, context, options, mode, open });
    }

    /// The footer's button of the XQuery tab: run or profile, or start or stop debugging.
    pub(crate) fn xquery_primary(&mut self) {
        // (The tab's own query is kept for its history; a query document is not.)
        if !self.session.active_document().is_some_and(|d| d.language().is_xquery()) {
            self.query_assist.xquery.history.push(&self.query.xquery.query);
        }
        if self.query.xquery.mode != Mode::Debug {
            return self.run_xquery();
        }
        if self.query.xquery.debug.running() {
            if let Some(run) = &self.query.xquery.debug.run {
                run.0.stop();
            }
            return;
        }
        self.start_xquery_debug();
    }

    /// Start debugging the query (the shown XQuery document, or the tab's query on the shown document); a session going is ended.
    fn start_xquery_debug(&mut self) {
        let tab = &mut self.query.xquery;
        if let Some(run) = tab.debug.run.take() {
            run.0.stop();
        }
        tab.debug.state = None;
        tab.debug.error = None;
        let variables = match tab.variables() {
            Ok(v) => v,
            Err(why) => {
                tab.debug.error = Some(why);
                return;
            }
        };
        let inputs = match self.xquery_inputs() {
            Ok(i) => i,
            Err(why) => {
                self.query.xquery.debug.error = Some(why);
                return;
            }
        };
        // (The modules are read here, before the session starts: through the resolver, the open documents first.)
        let modules = xmlcraft_engine::xquery::ResolverModules::modules(
            self.network.resolver(std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents()))),
        );
        let Inputs { query, location, context, context_id, query_doc, namespaces, .. } = inputs;
        let context_id = context_id.unwrap_or((0, 0));
        let tab = &mut self.query.xquery;
        let options = Options { namespaces, variables, location, modules: Some(modules), ..Options::default() };
        tab.debug.breakpoints.retain(|&b| b < query.len());
        let settings = xmlcraft_query::debug::Settings {
            breakpoints: tab.debug.breakpoints.clone(),
            stop_at_start: tab.debug.breakpoints.is_empty(),
            ..xmlcraft_query::debug::Settings::default()
        };
        match xmlcraft_xquery::debug(&query, context.as_deref(), &options, settings) {
            Ok(session) => {
                tab.debug.run = Some(Running(std::sync::Arc::new(session)));
                (tab.debug.doc, tab.debug.version) = context_id;
                tab.debug.expression = query;
                tab.debug_doc = query_doc;
                tab.followed = 0;
            }
            Err(e) => tab.debug.error = Some(describe(&e)),
        }
    }

    /// Do what the Debug mode asked for: a breakpoint is toggled at the caret in the query.
    pub(crate) fn xquery_debug_act(&mut self, ask: DebugAsk, caret: Option<usize>) {
        let debug = &mut self.query.xquery.debug;
        if ask.toggle {
            match caret {
                Some(at) => debug.toggle(at),
                None => self.status = tl!("Put the caret in the query where the breakpoint goes.").to_owned(),
            }
        }
        let debug = &mut self.query.xquery.debug;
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

    /// A new stop of the XQuery debugger is selected in the query document, when it is shown as the session started.
    pub(crate) fn follow_xquery_debug(&mut self) {
        let tab = &self.query.xquery;
        let Some(state) = tab.debug.state.as_ref().filter(|s| s.status == xmlcraft_query::debug::Status::Paused) else { return };
        let Some(query_doc) = tab.debug_doc else { return };
        if state.stops == tab.followed || tab.mode != Mode::Debug {
            return;
        }
        let current = self.session.active_document().is_some_and(|d| (d.id(), d.editor().version()) == query_doc);
        let Some(span) = state.at.as_ref().map(|a| a.span.clone()).filter(|s| !s.is_empty() && current) else { return };
        self.query.xquery.followed = state.stops;
        // (The keyboard stays in the panel, for the keys of the debugger.)
        if let Some(doc) = self.session.active_document_mut() {
            doc.editor_mut().break_undo_group();
            doc.editor_mut().set_selection(span.start, span.end);
        }
    }

    /// Collect what the worker finished. Called every frame.
    pub(crate) fn pump_xquery(&mut self) {
        for done in self.xquery.poll() {
            if self.query.xquery.waiting != Some(done.serial) {
                continue;
            }
            let tab = &mut self.query.xquery;
            tab.waiting = None;
            if let (Some((doc, version)), Some(p)) = (tab.profiling.take(), done.profile) {
                let p = *p;
                let query = tab.answer.as_ref().map(|a| a.query.clone()).unwrap_or_default();
                tab.profile = Some(Profiled {
                    answer: ProfileAnswer { doc: doc.unwrap_or(0), version, expression: query, profile: p.profile },
                    functions: p.functions,
                    clauses: p.clauses,
                    outside: p.outside,
                    from_doc: doc.is_some(),
                });
            }
            let Some(answer) = tab.answer.as_mut() else { continue };
            answer.update = done.update;
            answer.outcome = match done.result {
                Ok(o) => Ok((o.result, o.serialized)),
                Err(e) => Err(Failure { text: describe(&e), span: e.span.clone() }),
            };
            self.workbench.set_attention(Panel::Query);
        }
    }

    /// The open document the tab's query would run on, and its version: the shown XML document, or the one chosen as the context
    /// of the shown query document.
    fn xquery_context_key(&self) -> Option<(u64, u64)> {
        let doc = self.session.active_document()?;
        let key = |d: &xmlcraft_engine::Document| (d.id(), d.editor().version());
        if doc.language().is_xml() {
            return Some(key(doc));
        }
        if !doc.language().is_xquery() {
            return None;
        }
        match self.query.xquery.context_of(doc.id()) {
            ContextChoice::Open(id) => self.session.position_of(id).and_then(|i| self.session.document(i)).filter(|d| d.language().is_xml()).map(key),
            _ => None,
        }
    }

    /// Whether the query the XQuery tab would run (the shown XQuery document, or the tab's query, on the shown XML document) is
    /// updating: read with the prefixes the run has, once for each version of the query and of the document (not every frame).
    pub(crate) fn xquery_updating(&mut self) -> bool {
        let doc = self.session.active_document();
        let key = |d: &xmlcraft_engine::Document| (d.id(), d.editor().version());
        let query_doc = doc.filter(|d| d.language().is_xquery()).map(key);
        let context = self.xquery_context_key();
        let tab = &self.query.xquery;
        let file = match doc.filter(|d| d.language().is_xquery()).map(|d| tab.context_of(d.id())) {
            Some(ContextChoice::File(p)) => Some(file_stamp(&p)),
            _ => None,
        };
        if let Some(c) = &tab.updating
            && c.context == context
            && c.file == file
            && match (&c.query, query_doc) {
                (Ok(q), Some(d)) => *q == d,
                (Err(text), None) => *text == tab.query,
                _ => false,
            }
        {
            return c.updating;
        }
        let query = match doc.filter(|d| d.language().is_xquery()) {
            Some(d) => d.editor().text(),
            None => tab.query.clone(),
        };
        let namespaces = match &file {
            // (A file is read once for each time it changes, as the run reads it.)
            Some((path, _)) => crate::tools::query::read_decoded(path)
                .ok()
                .filter(|(_, text)| text.len() <= MAX_BYTES)
                .map(|(_, text)| xmlcraft_engine::xpath::root_namespaces(&text))
                .unwrap_or_default(),
            None => context
                .and_then(|(id, _)| self.session.position_of(id))
                .and_then(|i| self.session.document(i))
                .map(|d| xmlcraft_engine::xpath::root_namespaces(&d.editor().text()))
                .unwrap_or_default(),
        };
        let updating = xmlcraft_xquery::is_updating(&query, &Options { namespaces, ..Options::default() }).unwrap_or(false);
        let query = match query_doc {
            Some(d) => Ok(d),
            None => Err(query),
        };
        self.query.xquery.updating = Some(Classified { query, context, file, updating });
        updating
    }

    /// Whether the last answer's changes were previewed for what the tab would run now: the same query and variables, on the
    /// context document as it is.
    fn xquery_preview_current(&self) -> bool {
        let tab = &self.query.xquery;
        let Some(answer) = tab.answer.as_ref().filter(|a| a.update.is_some()) else { return false };
        let doc = self.session.active_document();
        // (Still an XML document: one saved under another name, say as an .xq, is a query now, whatever its version.)
        let context = self.xquery_context_key();
        let query_now = match doc.filter(|d| d.language().is_xquery()) {
            Some(d) => d.editor().text(),
            None => tab.query.clone(),
        };
        answer.context.is_some() && answer.context == context && answer.query == query_now && answer.vars == tab.vars
    }

    /// Apply the previewed changes of an updating query to the document they were previewed on, as one edit (one Undo takes them
    /// back); only while it is as it was previewed (shown, or the context of the shown query document).
    pub(crate) fn apply_xquery_update(&mut self) {
        let tab = &mut self.query.xquery;
        if tab.answer.as_ref().is_some_and(|a| a.update.is_some()) && !self.xquery_preview_current() {
            self.status = tl!("The query, its variables or the document changed since the preview: preview the changes again.").to_owned();
            return;
        }
        let tab = &mut self.query.xquery;
        let Some(answer) = tab.answer.as_ref() else { return };
        let Some(update) = answer.update.as_ref() else { return };
        let Some((id, version)) = answer.context else { return };
        let edits: Vec<xmlcraft_text::Edit> = update.edits.iter().map(|e| xmlcraft_text::Edit::replace(e.range.clone(), e.text.clone())).collect();
        let count = update.changes.iter().filter(|c| c.range.is_some()).count();
        let Some(doc) = self
            .session
            .position_of(id)
            .and_then(|i| self.session.document_mut(i))
            .filter(|d| d.language().is_xml() && d.editor().version() == version)
        else {
            self.status = tl!("The document changed since the preview: preview the changes again.").to_owned();
            return;
        };
        let name = doc.name().to_owned();
        doc.editor_mut().break_undo_group();
        if !doc.editor_mut().apply_edits(&edits) {
            self.status = tl!("The changes could not be applied: nothing was changed.").to_owned();
            return;
        }
        doc.editor_mut().break_undo_group();
        let text =
            fmt(tl!("Applied {count} changes to {name}. Undo takes them back in one step."), &[("count", &count.to_string()), ("name", &name)]);
        self.status = text.clone();
        let tab = &mut self.query.xquery;
        tab.answer = None;
        tab.applied = Some(text);
    }

    /// Show the document `id` (the context document of a query document) and select `range` in it.
    pub(crate) fn jump_in(&mut self, id: u64, range: Range<usize>) {
        if self.session.active_document().map(|d| d.id()) != Some(id)
            && let Some(index) = self.session.position_of(id)
        {
            self.session.set_active(Some(index));
        }
        self.jump_to(range);
    }

    /// The file chosen as the context of the query document `doc` (the one the panel was opened for, shown or not now; nothing if
    /// it was closed meanwhile).
    pub(crate) fn picked_xquery_context(&mut self, doc: u64, path: &std::path::Path) {
        if self.session.position_of(doc).and_then(|i| self.session.document(i)).is_some_and(|d| d.language().is_xquery()) {
            self.query.xquery.set_context(doc, ContextChoice::File(path.to_path_buf()));
            if self.session.active_document().is_some_and(|d| d.id() == doc) {
                self.query.xquery.answer = None;
            }
        }
    }

    /// Open the last result, serialized, as a new document.
    pub(crate) fn open_xquery_result(&mut self) {
        let Some(answer) = &self.query.xquery.answer else { return };
        let Ok((_, Some(text))) = &answer.outcome else { return };
        let name = format!("query-result.{}", answer.method.extension());
        let text = text.clone();
        self.open_generated(&name, &text);
        self.status = fmt(tl!("The result is in {name}"), &[("name", &name)]);
    }
}

/// The tab: the query (unless the shown document is the query), its variables, how the result is written, and the result.
pub(crate) fn show(ui: &mut egui::Ui, app: &mut XmlCraftApp) -> Asked {
    let mut asked = Asked { run: std::mem::take(&mut app.query.xquery.run_now), ..Asked::default() };
    let shown = app.session.active_document().map(|d| (d.id(), d.editor().version(), d.language(), d.name().to_owned()));
    let shown_query = shown.as_ref().is_some_and(|s| s.2.is_xquery());
    if shown_query {
        asked.caret = app.session.active_document().and_then(|d| crate::tools::query::primary_caret(d.editor()));
        let length = query_text_len(app);
        app.query.xquery.debug.breakpoints.retain(|&b| b < length);
    }
    let query_text = if shown_query { app.session.active_document().map(|d| d.editor().text()).unwrap_or_default() } else { String::new() };
    // The open XML documents a query document can run on, and the version of the one its answer was about.
    let xml_docs: Vec<(u64, String)> =
        app.session.documents().iter().filter(|d| d.language().is_xml()).map(|d| (d.id(), d.name().to_owned())).collect();
    let answer_context_now = app
        .query
        .xquery
        .answer
        .as_ref()
        .and_then(|a| a.context)
        .and_then(|(id, _)| app.session.position_of(id).and_then(|i| app.session.document(i)))
        .map(|d| (d.id(), d.editor().version()));
    let tab = &mut app.query.xquery;
    // (Of the tab's own query: a query document has its text in the editor.)
    let own = (!shown_query).then_some(&mut tab.query);
    app.query_assist.xquery.mode_row(ui, FieldKind::XQuery.id(), own, |ui| {
        kit::segmented(ui, &mut tab.mode, &[(Mode::Evaluate, tl!("Result")), (Mode::Profile, tl!("Profile")), (Mode::Debug, tl!("Debug"))]);
    });
    ui.add_space(kit::GAP);
    match &shown {
        Some((id, _, language, name)) if language.is_xquery() => {
            let choice = tab.context_of(*id);
            if let Some(chosen) = context_picker(ui, &choice, &xml_docs, &mut asked) {
                tab.set_context(*id, chosen);
                tab.answer = None;
                tab.updating = None;
            }
            let help = match &choice {
                ContextChoice::None => {
                    fmt(tl!("Runs {name}, with no context item. Ctrl/⌘+Enter in the editor's command bar: Run."), &[("name", name)])
                }
                _ => fmt(tl!("Runs {name} on the chosen document. Ctrl/⌘+Enter in the editor's command bar: Run."), &[("name", name)]),
            };
            kit::help(ui, &help);
        }
        Some((_, _, language, name)) if language.is_xml() => {
            crate::tools::bound_line(ui, name);
            kit::help(ui, tl!("The document is the context item. Ctrl/⌘+Enter runs."));
        }
        _ => kit::help(ui, tl!("No XML document is shown: the query runs with no context item. Ctrl/⌘+Enter runs.")),
    }
    ui.add_space(kit::GAP);
    if !shown_query {
        let debugged = tab.mode == Mode::Debug && tab.debug_doc.is_none() && tab.debug.expression == tab.query;
        let marks = match tab.profile.as_ref().filter(|p| tab.mode == Mode::Profile && !p.from_doc && p.answer.expression == tab.query) {
            Some(p) => Marks { selected: tab.selected.clone(), heat: xpath_lab::heat(&p.answer.profile), ..Marks::default() },
            None if tab.mode == Mode::Debug => Marks {
                current: tab
                    .debug
                    .state
                    .as_ref()
                    .filter(|s| debugged && s.status == xmlcraft_query::debug::Status::Paused)
                    .and_then(|s| s.at.as_ref())
                    .map(|a| a.span.clone()),
                breakpoints: tab.debug.breakpoints.clone(),
                ..Marks::default()
            },
            None => Marks {
                selected: tab
                    .answer
                    .as_ref()
                    .filter(|a| a.query == tab.query && tab.mode == Mode::Evaluate)
                    .and_then(|a| a.outcome.as_ref().err())
                    .and_then(|f| f.span.clone()),
                ..Marks::default()
            },
        };
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
            let job = xpath_lab::marked(ui, text.as_str(), &marks, wrap);
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let id = FieldKind::XQuery.id();
        let field = &mut app.query_assist.xquery;
        field.keys(ui, id, &mut tab.query);
        let output = egui::TextEdit::multiline(&mut tab.query)
            .id(id)
            .desired_rows(8)
            .desired_width(f32::INFINITY)
            .code_editor()
            .hint_text("for $i in //item\norder by $i/@n\nreturn <row>{ $i/name/text() }</row>")
            .layouter(&mut layouter)
            .show(ui);
        let response = output.response.clone();
        widgets::name_for_assistive_technology(ui, &response, tl!("The XQuery query"));
        field.follow(ui, &response, &output, &tab.query);
        if let Some(range) = output.cursor_range {
            let index = range.primary.index.0;
            tab.caret = Some(tab.query.char_indices().nth(index).map_or(tab.query.len(), |(b, _)| b));
        }
        asked.caret = tab.caret;
        // Ctrl/⌘+B in the query: a breakpoint at the caret.
        if tab.mode == Mode::Debug && response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            asked.debug.toggle = true;
        }
        // A breakpoint past the end of a query made shorter is gone.
        let length = tab.query.len();
        tab.debug.breakpoints.retain(|&b| b < length);
        if std::mem::take(&mut tab.focus) {
            response.request_focus();
        }
        if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
            asked.run = true;
        }
        let described = shown.as_ref().is_some_and(|s| s.2.is_xml() || s.2.is_data());
        if tab.mode == Mode::Evaluate
            && described
            && kit::pill(ui, kit::PillKind::Ghost, Some("wand-sparkles"), tl!("Describe the result in words…")).clicked()
        {
            asked.describe = true;
        }
    }
    ui.add_space(kit::GAP);
    kit::section(ui, tl!("External variables"), |ui| {
        let mut remove = None;
        for (i, row) in tab.vars.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let name = ui.add(egui::TextEdit::singleline(&mut row.name).desired_width(90.0).hint_text(tl!("name")));
                widgets::name_for_assistive_technology(ui, &name, tl!("The variable's name"));
                let kind =
                    egui::ComboBox::from_id_salt(("xmlcraft-xquery-var-kind", i)).selected_text(row.kind.label()).width(70.0).show_ui(ui, |ui| {
                        for k in [VarKind::Text, VarKind::Number, VarKind::Boolean] {
                            ui.selectable_value(&mut row.kind, k, k.label());
                        }
                    });
                widgets::name_for_assistive_technology(ui, &kind.response, tl!("The variable's kind"));
                let value = ui.add(egui::TextEdit::singleline(&mut row.value).desired_width(f32::INFINITY));
                widgets::name_for_assistive_technology(ui, &value, tl!("The variable's value"));
                if ui.small_button("×").on_hover_text(tl!("Remove")).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            tab.vars.remove(i);
        }
        ui.horizontal(|ui| {
            if ui.small_button(tl!("Add variable")).clicked() && tab.vars.len() < MAX_VARIABLES {
                tab.vars.push(VarRow::default());
            }
            if ui.small_button(tl!("Read from the query")).clicked() {
                let q = if shown_query { query_text.clone() } else { tab.query.clone() };
                tab.read_variables(&q);
            }
        });
    });
    ui.add_space(kit::GAP);
    if tab.mode == Mode::Debug {
        let text = if shown_query { query_text.clone() } else { tab.query.clone() };
        breakpoint_chips(ui, tab, shown_query, &text);
        // The nodes are the context document's: they are selected when it is shown, as it was.
        // (Without a document no item has a place, so there is nothing to say about selecting one.)
        let current = tab.debug.doc == 0 || shown.as_ref().is_some_and(|s| (s.0, s.1) == (tab.debug.doc, tab.debug.version));
        let stale = tl!("The document changed or is not shown: its nodes are not selected in the text.");
        let ask = egui::ScrollArea::vertical()
            .id_salt("xmlcraft-xquery-debug-body")
            .auto_shrink([false, false])
            .show(ui, |ui| xpath_lab::debug_view(ui, &tab.debug, current, stale))
            .inner;
        asked.jump = ask.jump.clone();
        asked.debug = DebugAsk { toggle: ask.toggle || asked.debug.toggle, ..ask };
        return asked;
    }
    if tab.mode == Mode::Profile {
        if tab.waiting.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Profiling…"));
            });
            return asked;
        }
        // A run that could not be asked for (a variable that is not valid, a text too large) says why.
        if tab.profile.is_none()
            && let Some(Answer { outcome: Err(f), query, .. }) = &tab.answer
            && query.is_empty()
            && !f.text.is_empty()
        {
            kit::banner(ui, Tone::Bad, &f.text);
            return asked;
        }
        let current_doc = shown.as_ref().map(|s| (s.0, s.1));
        // (The tables and the parts scroll together: in a short panel the parts would have no room.)
        let jump = egui::ScrollArea::vertical()
            .id_salt("xmlcraft-xquery-profile-body")
            .auto_shrink([false, false])
            .show(ui, |ui| profile_results(ui, tab, current_doc, shown_query))
            .inner;
        if let Some(span) = jump {
            asked.jump = Some(span);
        }
        return asked;
    }
    if let Some(text) = &tab.applied {
        kit::banner(ui, Tone::Good, text);
        ui.add_space(kit::GAP);
    }
    if let Some(answer) =
        tab.answer.as_ref().filter(|a| a.update.is_some() || tab.waiting.is_some() && tab.updating.as_ref().is_some_and(|u| u.updating))
    {
        let current = answer.context.is_some()
            && answer.context == answer_context_now
            && (shown_query || answer.context == shown.as_ref().filter(|s| s.2.is_xml()).map(|s| (s.0, s.1)))
            && answer.query == if shown_query { query_text.as_str() } else { tab.query.as_str() }
            && answer.vars == tab.vars;
        if tab.waiting.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Running…"));
            });
            return asked;
        }
        if let Err(f) = &answer.outcome {
            let place = f.span.as_ref().map(|s| {
                let (l, c) = line_column(&answer.query, s.start);
                fmt(tl!(" (line {line}, column {column} of the query)"), &[("line", &l.to_string()), ("column", &c.to_string())])
            });
            kit::banner(ui, Tone::Bad, &format!("{}{}", f.text, place.unwrap_or_default()));
            if let Some(hint) = failure_hint(answer, f) {
                kit::help(ui, hint);
            }
            return asked;
        }
        if let Some(update) = &answer.update {
            changes_view(ui, update, current, answer.file.as_deref(), &mut asked);
            if asked.jump.is_some() {
                asked.jump_doc = answer.context.map(|c| c.0).filter(|id| shown.as_ref().is_none_or(|s| s.0 != *id));
            }
            return asked;
        }
    }
    ui.horizontal(|ui| {
        ui.label(tl!("Result as"));
        let labels = [(Method::Xml, "XML"), (Method::Json, "JSON"), (Method::Text, tl!("text")), (Method::Adaptive, tl!("adaptive"))];
        let current = labels.iter().find(|(m, _)| *m == tab.method).map_or("XML", |(_, l)| *l);
        egui::ComboBox::from_id_salt("xmlcraft-xquery-method").selected_text(current).width(90.0).show_ui(ui, |ui| {
            for (m, l) in labels {
                ui.selectable_value(&mut tab.method, m, l);
            }
        });
    });
    ui.horizontal(|ui| {
        let can_open = tab.answer.as_ref().is_some_and(|a| matches!(&a.outcome, Ok((_, Some(_)))));
        let r = ui.add_enabled(can_open, egui::Button::new(tl!("Open result as a document")));
        widgets::name_for_assistive_technology(ui, &r, tl!("Open result as a document"));
        if r.clicked() {
            asked.open_result = true;
        }
    });
    ui.add_space(kit::GAP);
    if tab.waiting.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Running…"));
        });
        return asked;
    }
    let Some(answer) = &tab.answer else {
        kit::help(ui, tl!("The items of the result are listed here; a click on a node of the document selects it in the text."));
        return asked;
    };
    let done = match &answer.outcome {
        Err(f) if f.text.is_empty() => return asked,
        Err(f) => {
            let place = f.span.as_ref().map(|s| {
                let (l, c) = line_column(&answer.query, s.start);
                fmt(tl!(" (line {line}, column {column} of the query)"), &[("line", &l.to_string()), ("column", &c.to_string())])
            });
            kit::banner(ui, Tone::Bad, &format!("{}{}", f.text, place.unwrap_or_default()));
            if let Some(hint) = failure_hint(answer, f) {
                kit::help(ui, hint);
            }
            return asked;
        }
        Ok((done, _)) => done,
    };
    let current = answer.context.is_some() && answer.context == answer_context_now;
    let elsewhere = answer.context.map(|c| c.0).filter(|id| shown.as_ref().is_none_or(|s| s.0 != *id));
    let count = done.count.to_string();
    kit::help(
        ui,
        &if done.count == 0 {
            tl!("The result is empty.").to_owned()
        } else if done.count > done.items.len() {
            fmt(tl!("{count} items; the first {shown} are listed."), &[("count", &count), ("shown", &done.items.len().to_string())])
        } else {
            fmt(tl!("{count} items."), &[("count", &count)])
        },
    );
    let t = crate::theme::Tokens::get(ui.ctx());
    egui::ScrollArea::vertical().id_salt("xmlcraft-xquery-items").auto_shrink([false, false]).show(ui, |ui| {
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
            if clickable && crate::theme::hand(response).clicked() {
                asked.jump = item.span.clone();
                asked.jump_doc = elsewhere;
            }
        }
    });
    asked
}

/// The Context picker of a query document: no context item, one of the open XML documents, or a file. Returns the new choice.
fn context_picker(ui: &mut egui::Ui, choice: &ContextChoice, xml_docs: &[(u64, String)], asked: &mut Asked) -> Option<ContextChoice> {
    let label = match choice {
        ContextChoice::None => tl!("None (no context item)").to_owned(),
        ContextChoice::Open(id) => xml_docs.iter().find(|(d, _)| d == id).map_or_else(|| tl!("(closed)").to_owned(), |(_, n)| n.clone()),
        ContextChoice::File(p) => p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
    };
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.label(tl!("Context:"));
        let combo =
            egui::ComboBox::from_id_salt("xmlcraft-xquery-context").selected_text(label).width((ui.available_width() - 8.0).clamp(120.0, 320.0));
        let r = combo.show_ui(ui, |ui| {
            if ui.selectable_label(*choice == ContextChoice::None, tl!("None (no context item)")).clicked() {
                chosen = Some(ContextChoice::None);
            }
            for (id, name) in xml_docs {
                if ui.selectable_label(*choice == ContextChoice::Open(*id), name).clicked() {
                    chosen = Some(ContextChoice::Open(*id));
                }
            }
            if ui.selectable_label(matches!(choice, ContextChoice::File(_)), tl!("File…")).clicked() {
                asked.pick_context = true;
            }
        });
        widgets::name_for_assistive_technology(ui, &r.response, tl!("The context of the query"));
    });
    chosen
}

/// A plain word on what to do about a failure, when there is one: a query that reads the context item run with no context.
fn failure_hint(answer: &Answer, f: &Failure) -> Option<&'static str> {
    (answer.context.is_none() && answer.file.is_none() && f.text.contains("XPDY0002"))
        .then(|| tl!("The query reads the context item: choose a Context document above."))
}

/// The changes of an updating query: how many, Apply, and one row each (place, kind, before → after); a click selects the place.
/// `file` is the file that was its context: they can be previewed on it but not applied
/// (the file is not open, and the editor changes only what is open, where Undo can take it back).
fn changes_view(ui: &mut egui::Ui, update: &Update, current: bool, file: Option<&std::path::Path>, asked: &mut Asked) {
    let edited = update.changes.iter().filter(|c| c.range.is_some()).count();
    let count = update.changes.len().to_string();
    let summary = match update.changes.len() {
        0 => tl!("The query changes nothing.").to_owned(),
        1 => tl!("1 change.").to_owned(),
        _ => fmt(tl!("{count} changes."), &[("count", &count)]),
    };
    let quiet = update.changes.len() - edited;
    let summary =
        if quiet > 0 { format!("{summary} {}", fmt(tl!("{n} of them make no edit of their own."), &[("n", &quiet.to_string())])) } else { summary };
    kit::help(ui, &summary);
    if update.result.count > 0 {
        kit::help(ui, &fmt(tl!("The query also returns {count} items."), &[("count", &update.result.count.to_string())]));
    }
    ui.horizontal(|ui| {
        let can = current && !update.edits.is_empty();
        let r = ui.add_enabled(can, egui::Button::new(tl!("Apply changes")));
        widgets::name_for_assistive_technology(ui, &r, tl!("Apply changes"));
        if r.clicked() {
            asked.apply = true;
        }
        if let Some(file) = file {
            let name = file.file_name().map_or_else(|| file.to_string_lossy(), |n| n.to_string_lossy());
            ui.label(
                egui::RichText::new(fmt(
                    tl!("The context is the file {name}, which is not open: open it and choose it as the Context to apply the changes."),
                    &[("name", &name)],
                ))
                .weak(),
            );
        } else if !current {
            ui.label(
                egui::RichText::new(tl!(
                    "The query, its variables or the document changed, or the document is not shown: preview the changes again."
                ))
                .weak(),
            );
        }
    });
    ui.add_space(kit::GAP);
    let t = crate::theme::Tokens::get(ui.ctx());
    egui::ScrollArea::vertical().id_salt("xmlcraft-xquery-changes").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for c in update.changes.iter().take(LISTED) {
            let place = c.target.path.clone().unwrap_or_else(|| tl!("(a node the query built)").to_owned());
            let what = match (&c.range, &c.note) {
                (Some(_), _) => format!("{}  →  {}", short(&c.before), short(&c.after)),
                (None, Some(note)) => note.clone(),
                (None, None) => String::new(),
            };
            // (Read out as one line; drawn as two: the kind and the place, then what changes.)
            let text = format!("{}  {}  {}", c.kind.name(), place, what);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW * 2.0 + 4.0), egui::Sense::click());
            let clickable = c.range.is_some() && current;
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, clickable, text.clone()));
            if clickable && response.hovered() {
                ui.painter().rect_filled(rect, 4.0, t.hover);
            }
            let painter = ui.painter().with_clip_rect(rect);
            let top = rect.left_top() + egui::vec2(6.0, ROW / 2.0 + 2.0);
            let right = rect.right() - 6.0;
            let kind = painter.text(top, egui::Align2::LEFT_CENTER, c.kind.name(), egui::FontId::proportional(13.0), t.text);
            let at = egui::pos2(kind.right() + 10.0, top.y);
            let mut elided = single_line(ui, &painter, at, right, place.clone(), egui::FontId::proportional(12.5), t.text_muted);
            let color = if c.range.is_some() { t.text } else { t.text_muted };
            let second = top + egui::vec2(0.0, ROW);
            let mono = egui::FontId::monospace(12.5);
            elided |= match &c.range {
                // (Before and after share the width, so that the change is seen even when the excerpts are long.)
                Some(_) => {
                    // (An excerpt `short` cut is elided too, whatever the width.)
                    let cut = [&c.before, &c.after].iter().any(|x| x.chars().nth(SHORT).is_some());
                    before_after(ui, &painter, second, right, &short(&c.before), &short(&c.after), mono, color) | cut
                }
                None => single_line(ui, &painter, second, right, what.clone(), mono, color),
            };
            // (What did not fit, in full on hover.)
            let response = if elided {
                let full = match &c.range {
                    Some(_) => format!("{place}\n\n{}\n→\n{}", full(&c.before), full(&c.after)),
                    None => format!("{place}\n\n{what}"),
                };
                response.on_hover_ui(|ui| {
                    ui.set_max_width(560.0);
                    ui.label(egui::RichText::new(full).monospace());
                })
            } else {
                response
            };
            if clickable
                && crate::theme::hand(response).clicked()
                && let Some(r) = &c.range
            {
                asked.jump = Some(r.clone());
            }
        }
    });
}

/// An excerpt on one line: line breaks shown as ⏎, empty as ∅ (at most 400 characters: the row elides it to its width).
fn short(s: &str) -> String {
    if s.is_empty() {
        return "∅".to_owned();
    }
    let one: String = s.replace("\r\n", "⏎").replace(['\n', '\r'], "⏎");
    capped(one, SHORT)
}

/// The characters of an excerpt a row lays out at most.
const SHORT: usize = 400;

/// An excerpt as it is, for the tooltip (at most 2,000 characters), empty as ∅.
fn full(s: &str) -> String {
    if s.is_empty() { "∅".to_owned() } else { capped(s.to_owned(), 2000) }
}

fn capped(s: String, chars: usize) -> String {
    match s.char_indices().nth(chars) {
        Some((i, _)) => format!("{}…", s.get(..i).unwrap_or_default()),
        None => s,
    }
}

/// Draw `before  →  after` on one line from `at`, each side elided with … to its share of the width (a side that needs less than
/// half leaves the rest to the other). Whether anything was elided.
#[allow(clippy::too_many_arguments)]
fn before_after(
    ui: &egui::Ui,
    painter: &egui::Painter,
    at: egui::Pos2,
    right: f32,
    before: &str,
    after: &str,
    font: egui::FontId,
    color: egui::Color32,
) -> bool {
    let width = |text: &str| ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), color)).size().x;
    let arrow = "  →  ";
    let room = (right - at.x - width(arrow) - 4.0).max(0.0);
    let (b, a) = (width(before), width(after));
    let (b_room, a_room) = if b + a <= room {
        (b, a)
    } else if b <= room / 2.0 {
        (b, room - b)
    } else if a <= room / 2.0 {
        (room - a, a)
    } else {
        (room / 2.0, room / 2.0)
    };
    // (A little slack: the measured width is the width the layout needs.)
    let mut elided = single_line(ui, painter, at, at.x + b_room + 2.0, before.to_owned(), font.clone(), color);
    let x = at.x + b_room.min(b) + 2.0;
    let shown = painter.text(egui::pos2(x, at.y), egui::Align2::LEFT_CENTER, arrow, font.clone(), color);
    elided |= single_line(ui, painter, egui::pos2(shown.right(), at.y), (shown.right() + a_room + 2.0).min(right), after.to_owned(), font, color);
    elided
}

/// Draw `text` on one line from `at` (its vertical centre), elided with … where it would pass `right`. Whether it was elided.
fn single_line(ui: &egui::Ui, painter: &egui::Painter, at: egui::Pos2, right: f32, text: String, font: egui::FontId, color: egui::Color32) -> bool {
    let room = right - at.x;
    if room <= 8.0 || text.is_empty() {
        return !text.is_empty();
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let elided = galley.elided;
    painter.galley(egui::pos2(at.x, at.y - galley.size().y / 2.0), galley, color);
    elided
}

/// The length of the shown document's text.
fn query_text_len(app: &XmlCraftApp) -> usize {
    app.session.active_document().map_or(0, |d| d.editor().text().len())
}

/// The breakpoints of the Debug mode: places in the query, each listed by its line and removable.
fn breakpoint_chips(ui: &mut egui::Ui, tab: &mut XQueryTab, shown_query: bool, text: &str) {
    if tab.debug.breakpoints.is_empty() {
        if !tab.debug.running() {
            let help = if shown_query {
                tl!(
                    "Toggle breakpoint (or F9) sets one at the caret in the query: on a line, at its first part; in a function's signature, at its body."
                )
            } else {
                tl!("Ctrl/⌘+B (or F9) in the query sets a breakpoint at the caret; breakpoints are underlined.")
            };
            kit::help(ui, help);
        }
        return;
    }
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for &b in &tab.debug.breakpoints {
            let line = text.get(..b).map_or(1, |t| t.matches('\n').count() + 1);
            let label = fmt(tl!("● line {line} ×"), &[("line", &line.to_string())]);
            let r = ui.button(&label);
            widgets::name_for_assistive_technology(ui, &r, &fmt(tl!("Remove the breakpoint on line {line}"), &[("line", &line.to_string())]));
            if r.clicked() {
                remove = Some(b);
            }
        }
    });
    if let Some(b) = remove {
        tab.debug.toggle(b);
    }
}

/// The Profile mode's results: the functions, the clauses and the parts. Returns a place to select in the editor (the query document
/// shown, as it was profiled).
fn profile_results(ui: &mut egui::Ui, tab: &mut XQueryTab, current_doc: Option<(u64, u64)>, shown_query: bool) -> Option<Range<usize>> {
    let Some(p) = tab.profile.as_ref() else {
        kit::help(
            ui,
            tl!(
                "Press Profile the query. Each declared function, each FLWOR clause and each part of the query is listed with its hits and its time; a click selects it in the query."
            ),
        );
        return None;
    };
    let timed = p.answer.profile.timed;
    let mut clicked = None;
    if !p.functions.is_empty() {
        let rows: Vec<CostRow> = p
            .functions
            .iter()
            .map(|f| CostRow {
                name: format!("{}: {}", f.line, f.name),
                muted: !f.placed,
                span: Some(f.declaration.clone()),
                hits: f.cost.calls,
                self_instructions: f.cost.self_instructions,
                total_instructions: f.cost.total_instructions,
                self_nanos: f.cost.self_nanos,
                total_nanos: f.cost.total_nanos,
            })
            .collect();
        let table = CostTable {
            title: tl!("Functions"),
            first: tl!("Function"),
            salt: "xmlcraft-xquery-functions",
            timed,
            sort: true,
            outside: Some((tl!("Outside every function: {cost} {unit}"), p.outside.self_nanos, p.outside.self_instructions)),
        };
        clicked = xpath_lab::cost_table(ui, &table, &rows, tab.selected.as_ref());
        ui.add_space(kit::GAP);
    }
    if !p.clauses.is_empty() {
        let rows: Vec<CostRow> = p
            .clauses
            .iter()
            .map(|c| CostRow {
                name: format!("{}: {}", c.line, c.label),
                muted: false,
                span: Some(c.span.clone()),
                hits: c.hits,
                self_instructions: c.self_instructions,
                total_instructions: c.total_instructions,
                self_nanos: c.self_nanos,
                total_nanos: c.total_nanos,
            })
            .collect();
        let table =
            CostTable { title: tl!("FLWOR clauses"), first: tl!("Clause"), salt: "xmlcraft-xquery-clauses", timed, sort: false, outside: None };
        if let Some(span) = xpath_lab::cost_table(ui, &table, &rows, tab.selected.as_ref()) {
            clicked = Some(span);
        }
        ui.add_space(kit::GAP);
    }
    // The parts get at least a dozen rows (the area around scrolls).
    let size = egui::vec2(ui.available_width(), ui.available_height().max(PARTS_HEIGHT));
    let parts = ui.allocate_ui(size, |ui| xpath_lab::profile_view(ui, &p.answer, &mut tab.profile_view, tab.selected.as_ref())).inner;
    if let Some(span) = parts {
        clicked = Some(span);
    }
    // A place is selected in the editor when the query profiled is the document shown, as it was; else in the query field, when it
    // still holds the query profiled.
    let in_editor = p.from_doc && shown_query && current_doc == Some((p.answer.doc, p.answer.version));
    let in_field = !p.from_doc && !shown_query && p.answer.expression == tab.query;
    if !in_editor && !in_field {
        kit::help(ui, tl!("The query changed since it was profiled: profile it again to select the places in it."));
    }
    if let Some(span) = &clicked {
        tab.selected = Some(span.clone());
    }
    clicked.filter(|_| in_editor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_read_from_the_query_and_checked() {
        let mut tab = XQueryTab::default();
        tab.read_variables("declare variable $n external; declare variable $p:x external; declare variable $y := 1; $n");
        // (`p` is not declared, so the query does not read: no rows.)
        assert!(tab.vars.is_empty());
        tab.read_variables("declare variable $n external; declare variable $y := 1; declare variable $s external := 'd'; $n");
        let names: Vec<&str> = tab.vars.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["n", "s"]);
        tab.vars[0].kind = VarKind::Number;
        tab.vars[0].value = "x".into();
        assert!(tab.variables().is_err());
        tab.vars[0].value = "3".into();
        assert_eq!(tab.variables().map(|v| v.len()), Ok(2));
    }

    #[test]
    fn a_picked_context_goes_to_the_query_it_was_picked_for() {
        let mut app = XmlCraftApp::with_prefs(crate::Prefs::default());
        let first = app.session.open(Some("/q/a.xq".into()), b"//x", None).expect("opens");
        let second = app.session.open(Some("/q/b.xq".into()), b"//y", None).expect("opens");
        let ids: Vec<u64> = [first, second].iter().filter_map(|i| app.session.document(*i).map(xmlcraft_engine::Document::id)).collect();
        // The panel was opened on the first; the second is shown when it answers.
        app.session.set_active(Some(second));
        app.picked_xquery_context(ids[0], std::path::Path::new("/data/d.xml"));
        assert_eq!(app.query.xquery.context_of(ids[0]), ContextChoice::File("/data/d.xml".into()));
        assert_eq!(app.query.xquery.context_of(ids[1]), ContextChoice::None);
        // A document closed meanwhile (an id no longer open) is given nothing.
        app.picked_xquery_context(9_999, std::path::Path::new("/data/e.xml"));
        assert!(app.query.xquery.contexts.iter().all(|(d, _)| *d != 9_999));
    }

    #[test]
    fn a_context_item_error_with_no_context_says_what_to_do() {
        let answer = |context, file| Answer {
            context,
            query: ".".into(),
            outcome: Err(Failure { text: String::new(), span: None }),
            method: Method::default(),
            update: None,
            vars: Vec::new(),
            file,
        };
        let f = Failure { text: "XPDY0002: Component absent in dynamic context".into(), span: None };
        assert!(failure_hint(&answer(None, None), &f).is_some_and(|h| h.contains("choose a Context document")));
        assert_eq!(failure_hint(&answer(Some((1, 1)), None), &f), None, "there is a context: the error is the query's own");
        assert_eq!(failure_hint(&answer(None, Some("/d.xml".into())), &f), None);
        assert_eq!(failure_hint(&answer(None, None), &Failure { text: "XPST0003: syntax".into(), span: None }), None);
    }

    #[test]
    fn a_place_is_a_line_and_a_column() {
        assert_eq!(line_column("ab\ncd", 4), (2, 2));
        assert_eq!(line_column("é", 2), (1, 2));
    }
}
