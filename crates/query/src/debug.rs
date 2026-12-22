//! The debugger: an expression run on a worker thread that stops where it is asked to, and says what it is doing.
//!
//! The run is followed through the nodes of the expression (see [`crate::probe`]): it stops when it goes into a node (*enter*), when a
//! node that loops takes its next item (*iterate*: an axis step for each context item, a predicate for each item it tests, a `for`),
//! and, when stepping out, when it leaves one (*exit*). A stop says where the run is (the node's span in the expression), the context
//! item with its position and size, the variables read so far that are still alive, the call stack of inline functions, the items
//! the innermost sequence being built has so far, and the last events.
//!
//! - [`Action::Into`] stops at the next node gone into or item taken; [`Action::Over`] at the next one that is not inside the node
//!   stopped at; [`Action::Out`] at the next event outside it (the parent's next item or its end); [`Action::Continue`] at the next
//!   breakpoint. A breakpoint is a place in the expression: it stops at the innermost node that covers it (on each item, for a node
//!   that loops; else each time the run goes into it). Breakpoints stop the steps over and out too.
//! - [`Session::pause`] stops a running session at its next event, [`Session::stop`] (or dropping the session) ends the run.
//!   Nothing waits without a timeout: a paused worker wakes every 100 ms to see whether it was stopped, and ends on its own after an
//!   hour paused; the app's calls only lock for a copy of the state. A built-in function cannot be interrupted while it runs (its
//!   work is one instruction), so a stop takes effect when it returns.
//! - Variables are shown from their first read (the engine's code does not name the slots of its variables): a `for`, `some` or
//!   `every` variable from its first item.
//! - On the web there are no threads: [`Debugger::start`] says so.
//!
//! **XSLT** ([`Debugger::start_xslt`]): a stylesheet applied in the same way. The parts are those of the stylesheet's expressions
//! (`select`, `test`, `match`, …) and the spans are places in the stylesheet's text (see [`crate::xslt_map`]); a template rule being
//! applied is an event too (*enter*, at its start tag, one level above its expressions, so that stepping over it skips its body and
//! the rules it applies). Each instruction of a template (`xsl:for-each`, `xsl:if`, `xsl:variable`, a literal result element, …; the
//! stylesheet is compiled with the engine's instruction marks, see [`crate::xslt_map::Instructions`]) is an *enter* and an *exit* at
//! its start tag, at its level in the template, with its parts one level below it: stepping over it skips its body, stepping out
//! stops where the instruction around it ends. A stop also says which rules are running and on which node
//! ([`DebugState::templates`]); the context is the node of the innermost rule (or the item of a loop in its frame), the variables are
//! the global parameters with the values they run with, the `xsl:variable`s in scope (from the end of their instruction) and the
//! variables read so far, and the output so far is the nodes the run has built and holds. A breakpoint is a place in the
//! stylesheet: in an expression its part there, at or in an instruction outside its expressions the instruction's start, elsewhere in
//! a template the template's start. `xsl:message` and `xsl:call-template` are not implemented by the engine.
//!
//! **A compiled program** ([`Debugger::start_program`], XQuery): a program a language compiled to the engine, with what the language
//! says about it ([`ProgramInfo`]). The parts are those of the language's text. The call stack lists the declared functions running,
//! each with its arguments (the engine's own helper functions, which have no place in the text, are left out; at most
//! [`MAX_FRAMES`] are listed). The variables are those in scope: the parameters of the innermost declared function, the variables of
//! the loops running (`for $x at $i`, `some`, `every`), each `let` from the end of its expression, and the variables read so far.
//! The loops over a stream the language made (the tuples after `order by`) are not the context item. The output so far is the
//! outermost sequence being built. A breakpoint on a line stops at the innermost part covering it when that part is on the line,
//! else at the first part that starts on the rest of the line; in a function's signature, at the first part of its body.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use xee_interpreter::error::Result as EngineResult;
use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::hook::{At, Hook};
use xee_interpreter::sequence::Item;
use xee_interpreter::stack;

use crate::probe::{Event, Nodes, Op, Tracker, excerpt};
use crate::profile::stopped_error;
use crate::program::ProgramInfo;
use crate::xslt::{Param, ParamValue};
use crate::xslt_files::Sources;
use crate::xslt_map::{Activation, Activations, Instructions, Seen, Sheet, Target, TemplateInfo, prepare};
use crate::{Evaluated, Limits, Options, Owner, Phase, Prepared, QueryError, ResultItem, SourceMap};

/// The most events kept (the most recent).
pub const MAX_EVENTS: usize = 200;
/// The most items of a value shown (a variable, the context, the sequence being built).
pub const MAX_SHOWN: usize = 20;
/// The most variables shown.
const MAX_VARIABLES: usize = 50;
/// The most frames of a call stack listed (the innermost).
pub const MAX_FRAMES: usize = 100;
/// The most characters of an item's text.
const MAX_TEXT: usize = 400;
/// How often a paused worker looks whether it was stopped.
const TICK: Duration = Duration::from_millis(100);
/// How long a session stays paused before it ends on its own.
const MAX_PAUSE: Duration = Duration::from_secs(3600);

/// What to do from a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Stop at the next node gone into or item taken.
    Into,
    /// Stop at the next one not inside the node stopped at.
    Over,
    /// Stop at the next event outside the node stopped at.
    Out,
    /// Run to the next breakpoint (or the end).
    Continue,
}

/// Where a session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Running (between stops).
    Running,
    /// Stopped at an event, waiting for an [`Action`].
    Paused,
    /// The run ended (see [`DebugState::result`]).
    Finished,
    /// The run was ended by [`Session::stop`] (or its limit).
    Stopped,
}

/// What a run did at a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// It went into a node.
    Enter,
    /// A node that loops took its next item.
    Iterate,
    /// It left a node.
    Exit,
}

/// One event of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    pub kind: EventKind,
    /// The node's place in the expression (bytes).
    pub span: Range<usize>,
    /// The node's text, on one line and cut.
    pub text: String,
    /// The frame (1 for the expression, one more for each inline function called).
    pub frame: usize,
    /// How deep the node is in the expression.
    pub depth: usize,
    /// For an exit: the items of the value the node left.
    pub items: Option<usize>,
}

/// The context item at a stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub item: ResultItem,
    /// `position()` and `last()`.
    pub position: Option<u64>,
    pub last: Option<u64>,
    /// The span of the step or predicate that made it the context (none for the document the expression starts from).
    pub from: Option<Range<usize>>,
}

/// A variable in scope at a stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    /// `$x`.
    pub name: String,
    /// Its first items (at most [`MAX_SHOWN`]).
    pub items: Vec<ResultItem>,
    /// How many items it has.
    pub count: usize,
}

/// A frame of the call stack: the expression, or an inline function called from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFrame {
    /// `the expression` or the function's text (`function($a) { $a + 1 }`).
    pub function: String,
    /// Where the function is defined in the expression.
    pub definition: Option<Range<usize>>,
    /// Where it was called from (in the frame below).
    pub call: Option<Range<usize>>,
    /// The node the frame is in.
    pub at: Option<Range<usize>>,
    /// A declared function's arguments, by the names of its parameters (a compiled program's; else none).
    pub arguments: Vec<Variable>,
}

/// An XSLT template rule being applied at a stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateCall {
    /// `match="item"` (or `built-in rule for text()`).
    pub label: String,
    /// Its start tag in the stylesheet (none for a built-in rule).
    pub span: Option<Range<usize>>,
    /// The node (or item) it was applied to, with its position and the size of the sequence it is in.
    pub node: Option<ResultItem>,
    pub position: Option<u64>,
    pub last: Option<u64>,
}

/// What a session shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugState {
    pub status: Status,
    /// The event stopped at (when paused).
    pub at: Option<EventRecord>,
    pub context: Option<Context>,
    pub variables: Vec<Variable>,
    /// The innermost frame first.
    pub call_stack: Vec<CallFrame>,
    /// The items of the innermost sequence being built (a step's, a predicate's, a `for`'s), the first [`MAX_SHOWN`].
    pub partial: Vec<ResultItem>,
    pub partial_count: usize,
    /// The last events, the oldest first (at most [`MAX_EVENTS`]).
    pub events: Vec<EventRecord>,
    /// How many times the run stopped.
    pub stops: u64,
    /// The engine instructions run so far.
    pub instructions: u64,
    /// The spans the breakpoints resolved to.
    pub breakpoints: Vec<Range<usize>>,
    /// XSLT: the template rules being applied, the innermost first.
    pub templates: Vec<TemplateCall>,
    /// What the run returned, once it ended.
    pub result: Option<Result<Evaluated, QueryError>>,
}

impl Default for DebugState {
    fn default() -> Self {
        Self {
            status: Status::Running,
            at: None,
            context: None,
            variables: Vec::new(),
            call_stack: Vec::new(),
            partial: Vec::new(),
            partial_count: 0,
            events: Vec::new(),
            stops: 0,
            instructions: 0,
            breakpoints: Vec::new(),
            templates: Vec::new(),
            result: None,
        }
    }
}

/// How a session starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Places in the expression (byte offsets; for XSLT in the stylesheet) to stop at.
    pub breakpoints: Vec<usize>,
    /// Stop at the first event (else run to the first breakpoint).
    pub stop_at_start: bool,
    pub limits: Limits,
}

impl Default for Settings {
    fn default() -> Self {
        Self { breakpoints: Vec::new(), stop_at_start: true, limits: Limits { max_instructions: 2_000_000_000, max_millis: None } }
    }
}

#[derive(Default)]
struct Inner {
    state: DebugState,
    command: Option<Action>,
    /// New breakpoints, for the worker to take at its next stop.
    breakpoints: Option<Vec<usize>>,
    worker_done: bool,
}

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
    stop: AtomicBool,
    pause: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A debugging session: the run on its worker thread, and what it shows.
pub struct Session {
    shared: Arc<Shared>,
    #[cfg(not(target_arch = "wasm32"))]
    handle: Option<std::thread::JoinHandle<()>>,
}

/// Starts debugging sessions.
pub struct Debugger;

impl Debugger {
    /// Start debugging `expression` on the document `xml`. An expression that does not compile is an error at once; anything else
    /// (a document that cannot be read, an error while running) ends the session with that result.
    pub fn start(xml: &str, expression: &str, options: &Options, settings: Settings) -> Result<Session, QueryError> {
        crate::compile(expression, options)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (xml, settings);
            Err(QueryError {
                phase: Phase::Run,
                code: String::new(),
                message: "the debugger needs a thread to run on, and the web version has none".to_owned(),
                span: None,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let shared = Arc::new(Shared::default());
            let worker = shared.clone();
            let (xml, expression, options) = (xml.to_owned(), expression.to_owned(), options.clone());
            let handle = std::thread::Builder::new()
                .name("xpath debugger".into())
                .spawn(move || work_with(&worker, || run(&worker, &xml, &expression, &options, &settings)))
                .map_err(|e| QueryError {
                    phase: Phase::Run,
                    code: String::new(),
                    message: format!("the debugger could not start: {e}"),
                    span: None,
                })?;
            Ok(Session { shared, handle: Some(handle) })
        }
    }
}

impl Debugger {
    /// Start debugging the stylesheet `xslt` applied to the document `xml`, with values for its global parameters (see
    /// [`crate::transform_with`]). A stylesheet that cannot be read or compiled (or a parameter it does not declare) is an error at
    /// once; anything else ends the session with that result. The breakpoints are places in the stylesheet's text.
    pub fn start_xslt(xml: &str, xslt: &str, params: &[Param], settings: Settings) -> Result<Session, QueryError> {
        Self::start_xslt_from(xml, xslt, params, &Sources::default(), settings)
    }

    /// [`Debugger::start_xslt`] for a stylesheet and a document that have locations, reading the files they name through
    /// `sources`. The instructions of included and imported modules are not stepped through.
    pub fn start_xslt_from(xml: &str, xslt: &str, params: &[Param], sources: &Sources, settings: Settings) -> Result<Session, QueryError> {
        let compile_error = |message: String| QueryError { phase: Phase::Compile, code: String::new(), message, span: None };
        // (The engine can panic on input it does not expect: that is an error, not a crash.)
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prepare(xslt, params, sources).map(|_| ())));
        match checked {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(compile_error(e.message)),
            Err(_) => return Err(compile_error("the XSLT engine stopped on this stylesheet (it does not implement everything of XSLT)".to_owned())),
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (xml, settings);
            Err(QueryError {
                phase: Phase::Run,
                code: String::new(),
                message: "the debugger needs a thread to run on, and the web version has none".to_owned(),
                span: None,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let shared = Arc::new(Shared::default());
            let worker = shared.clone();
            let (xml, xslt, params, sources) = (xml.to_owned(), xslt.to_owned(), params.to_vec(), sources.clone());
            let handle = std::thread::Builder::new()
                .name("xslt debugger".into())
                // (A rule that applies itself runs the engine's loop inside itself on this stack, up to the engine's bound.)
                .stack_size(16 * 1024 * 1024)
                .spawn(move || work_with(&worker, || run_xslt(&worker, &xml, &xslt, &params, &sources, &settings)))
                .map_err(|e| QueryError {
                    phase: Phase::Run,
                    code: String::new(),
                    message: format!("the debugger could not start: {e}"),
                    span: None,
                })?;
            Ok(Session { shared, handle: Some(handle) })
        }
    }
}

/// What [`Debugger::start_program`]'s job is given: it runs the program, with the root of the document that is the context (whose
/// nodes have places in its text), by calling the run it is handed with the debugger's hook.
pub type ProgramStart<'r> = &'r mut dyn FnMut(&Program, Option<xot::Node>, &mut dyn FnMut(&mut dyn Hook) -> Result<Evaluated, QueryError>);

/// The work of a session on a compiled program: on the worker thread, it prepares the run (compiling, reading the documents) and
/// starts it once (see [`ProgramStart`]); an error before is the session's result.
pub type ProgramJob = Box<dyn FnOnce(ProgramStart<'_>) -> Result<(), QueryError> + Send>;

impl Debugger {
    /// Start debugging a program a language compiled to the engine (see the module): `source` is the text its spans are places in,
    /// `xml` the document that is its context (if any), and `job` runs it on the session's thread. The breakpoints are places in
    /// `source`.
    pub fn start_program(xml: Option<&str>, source: &str, info: ProgramInfo, settings: Settings, job: ProgramJob) -> Result<Session, QueryError> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (xml, source, info, settings, job);
            Err(QueryError {
                phase: Phase::Run,
                code: String::new(),
                message: "the debugger needs a thread to run on, and the web version has none".to_owned(),
                span: None,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let shared = Arc::new(Shared::default());
            let worker = shared.clone();
            let (xml, source) = (xml.map(str::to_owned), source.to_owned());
            let handle = std::thread::Builder::new()
                .name("program debugger".into())
                // (A function that calls itself runs the engine's loop inside itself on this stack, up to the engine's bound.)
                .stack_size(16 * 1024 * 1024)
                .spawn(move || work_with(&worker, || run_program(&worker, xml.as_deref(), &source, &info, &settings, job)))
                .map_err(|e| QueryError {
                    phase: Phase::Run,
                    code: String::new(),
                    message: format!("the debugger could not start: {e}"),
                    span: None,
                })?;
            Ok(Session { shared, handle: Some(handle) })
        }
    }
}

impl Session {
    /// Go on from a stop. False when the session is not paused (running or ended).
    pub fn step(&self, action: Action) -> bool {
        let mut inner = self.shared.lock();
        if inner.state.status != Status::Paused {
            return false;
        }
        inner.command = Some(action);
        inner.state.status = Status::Running;
        drop(inner);
        self.shared.changed.notify_all();
        true
    }

    /// Stop a running session at its next event.
    pub fn pause(&self) {
        self.shared.pause.store(true, Ordering::SeqCst);
    }

    /// End the run.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let mut inner = self.shared.lock();
        // A paused run is ending now: [`Session::wait`] waits for its end.
        if inner.state.status == Status::Paused {
            inner.state.status = Status::Running;
        }
        drop(inner);
        self.shared.changed.notify_all();
    }

    /// Replace the breakpoints (byte offsets in the expression); they apply from the next stop.
    pub fn set_breakpoints(&self, offsets: Vec<usize>) {
        self.shared.lock().breakpoints = Some(offsets);
    }

    /// A copy of what the session shows now.
    pub fn state(&self) -> DebugState {
        self.shared.lock().state.clone()
    }

    /// Wait until the session is not running (paused or ended), at most `timeout`; then what it shows.
    pub fn wait(&self, timeout: Duration) -> DebugState {
        let started = std::time::Instant::now();
        let mut inner = self.shared.lock();
        while inner.state.status == Status::Running {
            let Some(left) = timeout.checked_sub(started.elapsed()) else { break };
            inner = self.shared.changed.wait_timeout(inner, left.min(TICK)).unwrap_or_else(PoisonError::into_inner).0;
        }
        inner.state.clone()
    }

    /// The worker thread has ended.
    pub fn is_done(&self) -> bool {
        self.shared.lock().worker_done
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        #[cfg(not(target_arch = "wasm32"))]
        {
            // The worker sees the stop at its next instruction or tick; wait a little for it, and leave it to end on its own if a
            // built-in function is still busy (it ends when that returns).
            let started = std::time::Instant::now();
            let mut inner = self.shared.lock();
            while !inner.worker_done && started.elapsed() < Duration::from_secs(1) {
                inner = self.shared.changed.wait_timeout(inner, TICK).unwrap_or_else(PoisonError::into_inner).0;
            }
            let done = inner.worker_done;
            drop(inner);
            if done && let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn work_with(shared: &Arc<Shared>, run: impl FnOnce()) {
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    let mut inner = shared.lock();
    if run.is_err() {
        inner.state.status = Status::Finished;
        inner.state.result = Some(Err(QueryError {
            phase: Phase::Run,
            code: String::new(),
            message: "the debugged run failed (a bug); nothing was changed".to_owned(),
            span: None,
        }));
    }
    inner.worker_done = true;
    drop(inner);
    shared.changed.notify_all();
}

/// The run ended: say so, with what it returned (or why it was stopped).
fn finish(shared: &Shared, settings: &Settings, result: Result<Evaluated, QueryError>, stepper: Option<&Stepper<'_>>) {
    {
        let mut inner = shared.lock();
        let stopped = shared.stop.load(Ordering::SeqCst) || stepper.is_some_and(|s| s.over_limit);
        inner.state.status = if stopped { Status::Stopped } else { Status::Finished };
        inner.state.at = None;
        if let Some(s) = stepper {
            inner.state.events = s.ring.iter().cloned().collect();
            inner.state.instructions = s.tracker.instructions;
            inner.state.stops = s.stops;
        }
        inner.state.result = Some(if stepper.is_some_and(|s| s.over_limit) {
            Err(QueryError {
                phase: Phase::Run,
                code: String::new(),
                message: format!("the run was stopped after {} instructions (the limit)", settings.limits.max_instructions),
                span: None,
            })
        } else if stopped {
            Err(QueryError { phase: Phase::Run, code: String::new(), message: "the run was stopped".to_owned(), span: None })
        } else {
            result
        });
    }
    shared.changed.notify_all();
}

fn run(shared: &Arc<Shared>, xml: &str, expression: &str, options: &Options, settings: &Settings) {
    let finish = |result: Result<Evaluated, QueryError>, stepper: Option<&Stepper<'_>>| finish(shared, settings, result, stepper);
    let mut prepared = match Prepared::new(xml) {
        Ok(p) => p,
        Err(e) => return finish(Err(e), None),
    };
    let debug_options = Options { max_text: MAX_TEXT, max_items: MAX_SHOWN, ..options.clone() };
    let outcome = prepared.run_hooked(expression, options, |program, map, source, root| {
        let nodes = Nodes::of(program, expression);
        let mut stepper = Stepper {
            tracker: Tracker::default(),
            events: Vec::new(),
            mode: if settings.stop_at_start { Mode::Into } else { Mode::Continue },
            breakpoints: HashSet::new(),
            ring: VecDeque::new(),
            loops: Vec::new(),
            reads: Vec::new(),
            stops: 0,
            over_limit: false,
            limit: settings.limits.max_instructions,
            shared: shared.clone(),
            map,
            source,
            expression,
            options: debug_options,
            nodes,
            xslt: None,
            program: None,
            owner: root.map_or(Owner::None, Owner::Tree),
        };
        stepper.set_breakpoints(&settings.breakpoints);
        stepper
    });
    match outcome {
        Ok((result, stepper)) => finish(result, Some(&stepper)),
        Err(e) => finish(Err(e), None),
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn run_xslt(shared: &Arc<Shared>, xml: &str, xslt: &str, params: &[Param], sources: &Sources, settings: &Settings) {
    let fail = |phase: Phase, message: String| finish(shared, settings, Err(QueryError { phase, code: String::new(), message, span: None }), None);
    let (sheet, compiled) = match prepare(xslt, params, sources) {
        Ok(prepared) => prepared,
        Err(e) => return fail(Phase::Compile, e.message),
    };
    let crate::xslt::Compiled { program, declared, .. } = compiled;
    let mut xot = xot::Xot::new();
    let root = match crate::xslt::read_source(&mut xot, xml, &declared) {
        Ok(root) => root,
        Err(e) => return fail(Phase::Document, e.message),
    };
    let map = SourceMap::of(xml);
    let (rules, infos) = sheet.rules(&program);
    let nodes = Nodes::of_within(&program, &sheet.virtual_source, |s| sheet.is_mapped(s));
    let options = Options { max_text: MAX_TEXT, max_items: MAX_SHOWN, ..Options::default() };
    let mut stepper = Stepper {
        tracker: Tracker::default(),
        events: Vec::new(),
        mode: if settings.stop_at_start { Mode::Into } else { Mode::Continue },
        breakpoints: HashSet::new(),
        ring: VecDeque::new(),
        loops: Vec::new(),
        reads: Vec::new(),
        stops: 0,
        over_limit: false,
        limit: settings.limits.max_instructions,
        shared: shared.clone(),
        map: &map,
        source: xml,
        expression: &sheet.virtual_source,
        options,
        nodes,
        xslt: Some(XsltSide {
            sheet: &sheet,
            infos,
            activations: Activations::new(rules),
            instructions: Instructions::new(sheet.engine_names()),
            root,
            rule_breakpoints: HashSet::new(),
            instruction_breakpoints: HashSet::new(),
            bound: Vec::new(),
        }),
        program: None,
        owner: Owner::Tree(root),
    };
    stepper.set_breakpoints(&settings.breakpoints);
    let files = crate::xslt_files::run_files(sources, root, &declared);
    let mut said = crate::xslt::Messages::default();
    let outcome = crate::xslt::execute_with(&mut xot, root, &program, files, &sheet.given, Some(&mut stepper), &mut said);
    let failed = |message: String| Err(QueryError { phase: Phase::Run, code: String::new(), message, span: None });
    let result = match outcome {
        Ok(sequence) => {
            let items = crate::describe_items(&sequence, &program, &xot, Some((&map, xml, root)), &Options::default());
            // (The result is written only to find out whether it can be, as a plain run would.)
            match crate::xslt::finish(&sequence, &mut xot, &declared, said) {
                Ok(_) => Ok(items),
                Err(e) => failed(e.message),
            }
        }
        Err(e) => failed(said.told_with(e.message)),
    };
    finish(shared, settings, result, Some(&stepper));
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn run_program(shared: &Arc<Shared>, xml: Option<&str>, source: &str, info: &ProgramInfo, settings: &Settings, job: ProgramJob) {
    let map = SourceMap::of(xml.unwrap_or_default());
    let mut started = false;
    let outcome = job(&mut |program: &Program, root: Option<xot::Node>, run: &mut dyn FnMut(&mut dyn Hook) -> Result<Evaluated, QueryError>| {
        if std::mem::replace(&mut started, true) {
            return;
        }
        let nodes = Nodes::of_program(program, source, &info.read_map());
        let side = ProgramSide::new(info, program, xml.is_some());
        let mut stepper = Stepper {
            tracker: Tracker::default(),
            events: Vec::new(),
            mode: if settings.stop_at_start { Mode::Into } else { Mode::Continue },
            breakpoints: HashSet::new(),
            ring: VecDeque::new(),
            loops: Vec::new(),
            reads: Vec::new(),
            stops: 0,
            over_limit: false,
            limit: settings.limits.max_instructions,
            shared: shared.clone(),
            map: &map,
            source: xml.unwrap_or_default(),
            expression: source,
            options: Options { max_text: MAX_TEXT, max_items: MAX_SHOWN, ..Options::default() },
            nodes,
            xslt: None,
            program: Some(side),
            owner: root.map_or(Owner::None, Owner::Tree),
        };
        stepper.set_breakpoints(&settings.breakpoints);
        let result = run(&mut stepper);
        finish(shared, settings, result, Some(&stepper));
    });
    match outcome {
        Err(e) => finish(shared, settings, Err(e), None),
        Ok(()) if !started => {
            let e = QueryError { phase: Phase::Run, code: String::new(), message: "the program was not run".to_owned(), span: None };
            finish(shared, settings, Err(e), None);
        }
        Ok(()) => {}
    }
}

/// What a compiled program's run has besides (see [`Debugger::start_program`]).
struct ProgramSide {
    info: ProgramInfo,
    /// The engine functions that are declared functions, and which one each is.
    calls: HashMap<usize, usize>,
    /// The loops by their spans (indices into `info.loops`; `some $a in …, $b in …` has one span for both).
    loops: HashMap<(usize, usize), Vec<usize>>,
    /// The `let`s by the spans of their expressions (indices into `info.lets`).
    lets: HashMap<(usize, usize), Vec<usize>>,
    /// For each engine function, whether it has a place in the text (else it is the engine's or the language's helper).
    placed: Vec<bool>,
    /// The values `let` bound so far that are still alive.
    bound: Vec<LetSlot>,
    /// The span of the instruction before.
    last_span: Range<usize>,
    /// The document is the context item of the program's body.
    has_context: bool,
}

/// A variable a `let` bound: where its value is.
struct LetSlot {
    frame: usize,
    slot: usize,
    name: String,
    scope: Range<usize>,
}

impl ProgramSide {
    fn new(info: &ProgramInfo, program: &Program, has_context: bool) -> Self {
        let mut loops: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (i, l) in info.loops.iter().enumerate() {
            loops.entry((l.span.start, l.span.end)).or_default().push(i);
        }
        let mut lets: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (i, l) in info.lets.iter().enumerate() {
            lets.entry((l.expression.start, l.expression.end)).or_default().push(i);
        }
        ProgramSide {
            info: info.clone(),
            calls: info.calls(),
            loops,
            lets,
            placed: program.functions.iter().map(|f| f.spans.iter().any(|s| !s.range().is_empty())).collect(),
            bound: Vec::new(),
            last_span: 0..0,
            has_context,
        }
    }

    /// The node a breakpoint at `offset` of `text` stops at (see the module).
    fn resolve(&self, nodes: &Nodes, text: &str, offset: usize) -> Option<usize> {
        // In a declared function's signature: the outermost part of its body (the first, in the order of the text).
        if let Some(f) = self.info.functions.iter().find(|f| f.declaration.start <= offset && offset < f.body.start) {
            return nodes
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| f.body.start <= n.span.start && n.span.end <= f.body.end)
                .min_by_key(|(_, n)| (n.depth, n.span.start))
                .map(|(i, _)| i);
        }
        let line_start = text.get(..offset).and_then(|t| t.rfind('\n')).map_or(0, |i| i.saturating_add(1));
        let line_end = text.get(offset..).and_then(|t| t.find('\n')).map_or(text.len(), |i| offset.saturating_add(i));
        let on_line = |r: &Range<usize>| line_start <= r.start && r.start < line_end.max(line_start.saturating_add(1));
        if let Some(n) = nodes.at_offset(offset).filter(|&n| nodes.node(n).is_some_and(|n| on_line(&n.span))) {
            return Some(n);
        }
        nodes
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| offset <= n.span.start && n.span.start < line_end)
            .min_by_key(|(_, n)| (n.span.start, n.depth))
            .map(|(i, _)| i)
    }

    /// Follow the `let`s: a value is bound when the run leaves its expression (the instruction before was the expression's own).
    fn follow(&mut self, at: &At<'_, '_>) {
        let (depth, height) = (at.depth(), at.stack().len());
        self.bound.retain(|b| b.frame < depth || (b.frame == depth && b.slot < height));
        let span = at.span().map(|s| s.range()).unwrap_or(0..0);
        let last = std::mem::replace(&mut self.last_span, span.clone());
        let Some(found) = self.lets.get(&(last.start, last.end)) else { return };
        let inside = !span.is_empty() && last.start <= span.start && span.end <= last.end;
        if inside || last.is_empty() {
            return;
        }
        // (Several variables bound to values of one place, `$t(1)`, `$t(2)` … after an `order by`, are on the top of the stack in
        // the order they were bound.)
        let Some(first) = height.checked_sub(found.len()) else { return };
        for (k, &i) in found.iter().enumerate() {
            let Some(l) = self.info.lets.get(i) else { continue };
            // The same binding again (the next item of a loop) replaces itself; one of the same name further out stays (it is
            // shadowed while this one is in scope, and shown again after).
            self.bound.retain(|b| !(b.frame == depth && b.name == l.name && b.scope == l.scope));
            if self.bound.len() < MAX_VARIABLES {
                self.bound.push(LetSlot { frame: depth, slot: first.saturating_add(k), name: l.name.clone(), scope: l.scope.clone() });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Into,
    Over((usize, usize)),
    Out((usize, usize)),
    Continue,
}

/// A loop's current item: the context item of a step or predicate, or the variable of a `for`, `some` or `every`.
struct Loop {
    frame: usize,
    /// The stack slot of `last` (the loop is over once the stack is no longer above it).
    last_slot: usize,
    node: usize,
    item: Item,
    position: Option<u64>,
    last: Option<u64>,
    variable: Option<String>,
    /// The name of the variable bound to its position (`$i` of `for $x at $i`).
    position_name: Option<String>,
    /// A loop over a stream a language made (tuples, windows): not the context item.
    hidden: bool,
}

/// A variable the run read: where it lives.
enum Read {
    Local { frame: usize, slot: usize, name: u32 },
    Closure { frame: usize, index: u16, name: u32 },
}

struct Stepper<'p> {
    nodes: Nodes,
    tracker: Tracker,
    events: Vec<Event>,
    mode: Mode,
    breakpoints: HashSet<usize>,
    ring: VecDeque<EventRecord>,
    loops: Vec<Loop>,
    reads: Vec<Read>,
    stops: u64,
    over_limit: bool,
    limit: u64,
    shared: Arc<Shared>,
    map: &'p SourceMap,
    source: &'p str,
    expression: &'p str,
    options: Options,
    /// What an XSLT run has besides (none for an XPath expression).
    xslt: Option<XsltSide<'p>>,
    /// What a compiled program's run has besides.
    program: Option<ProgramSide>,
    /// Which nodes have places in `source`.
    owner: Owner,
}

/// The template rules of an XSLT run and where the stylesheet's places are.
struct XsltSide<'p> {
    sheet: &'p Sheet,
    /// The rules (the built-in ones, then the stylesheet's templates).
    infos: Vec<TemplateInfo>,
    activations: Activations,
    /// The instructions running.
    instructions: Instructions,
    /// The document the stylesheet is applied to (its nodes have places in its text; the others were built by the run).
    root: xot::Node,
    /// The rules a breakpoint stops at the start of.
    rule_breakpoints: HashSet<usize>,
    /// The instructions (elements) a breakpoint stops at the start of.
    instruction_breakpoints: HashSet<usize>,
    /// The `xsl:variable`s bound: their elements, frames and stack slots (at most [`MAX_VARIABLES`]).
    bound: Vec<(usize, usize, usize)>,
}

/// A parameter's value as an item is shown.
fn param_item(value: &ParamValue) -> ResultItem {
    let (kind, text) = match value {
        ParamValue::String(s) => ("xs:string", format!("\"{}\"", s.replace('"', "\"\""))),
        ParamValue::Number(n) if n.trim().parse::<i64>().is_ok() => ("xs:integer", n.trim().to_owned()),
        ParamValue::Number(n) => ("xs:double", n.trim().to_owned()),
        ParamValue::Boolean(b) => ("xs:boolean", format!("{b}()")),
    };
    ResultItem { kind: kind.to_owned(), name: String::new(), path: None, span: None, text, unmapped: false, cut: false }
}

/// The names a `for`, `some` or `every` binds, in order (`$a` and `$b` of `for $a in …, $b in …`), at the outermost level of its text.
fn binding_names(text: &str) -> Vec<String> {
    let t = text.trim_start();
    if !["for", "some", "every"].iter().any(|k| t.strip_prefix(k).is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace() || c == '$'))) {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut chars = t.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '(' | '[' | '{' => depth = depth.saturating_add(1),
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '$' if depth == 0 => {
                let rest = t.get(i + 1..).unwrap_or_default();
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')).collect();
                let after = rest.get(name.len()..).unwrap_or_default().trim_start();
                if !name.is_empty()
                    && after.starts_with("in")
                    && after.get(2..).is_some_and(|r| r.starts_with(|c: char| c.is_whitespace() || c == '('))
                {
                    names.push(format!("${name}"));
                }
            }
            _ => {}
        }
        let _ = chars.peek();
    }
    names
}

/// A whole number as an item is shown.
fn integer_item(n: u64) -> ResultItem {
    ResultItem { kind: "xs:integer".to_owned(), name: String::new(), path: None, span: None, text: n.to_string(), unmapped: false, cut: false }
}

fn number(item: Option<Item>) -> Option<u64> {
    match item {
        Some(Item::Atomic(a)) => a.xpath_representation().parse().ok(),
        _ => None,
    }
}

impl Stepper<'_> {
    fn set_breakpoints(&mut self, offsets: &[usize]) {
        if let Some(p) = &self.program {
            self.breakpoints = offsets.iter().filter_map(|&o| p.resolve(&self.nodes, self.expression, o)).collect();
            return;
        }
        let Some(x) = self.xslt.as_mut() else {
            self.breakpoints = offsets.iter().filter_map(|&o| self.nodes.at_offset(o)).collect();
            return;
        };
        self.breakpoints.clear();
        x.rule_breakpoints.clear();
        x.instruction_breakpoints.clear();
        let builtins = x.infos.iter().filter(|i| i.builtin).count();
        for &offset in offsets {
            match x.sheet.resolve(offset) {
                Some(Target::Template(t)) if builtins > 0 => {
                    x.rule_breakpoints.insert(builtins.saturating_add(t));
                }
                Some(Target::Instruction(i)) => {
                    x.instruction_breakpoints.insert(i);
                }
                Some(Target::At(v)) => {
                    if let Some(n) = self.nodes.at_offset(v) {
                        self.breakpoints.insert(n);
                    }
                }
                Some(Target::Expression(k)) => {
                    // The outermost part of the expression (the first, in the order of the text).
                    let window = x.sheet.expressions.get(k).and_then(|e| e.window.clone());
                    let outer = window.and_then(|w| {
                        self.nodes
                            .nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| w.start <= n.span.start && n.span.end <= w.end)
                            .min_by_key(|(_, n)| (n.depth, n.span.start))
                            .map(|(i, _)| i)
                    });
                    if let Some(n) = outer {
                        self.breakpoints.insert(n);
                    }
                }
                _ => {}
            }
        }
    }

    /// A span of the run as it is shown: for XSLT its place in the stylesheet.
    fn shown_span(&self, span: &Range<usize>) -> Option<Range<usize>> {
        match &self.xslt {
            Some(x) => x.sheet.place(span),
            None => Some(span.clone()),
        }
    }

    fn record(&self, event: &Event) -> Option<EventRecord> {
        let (kind, node, frame, items) = match *event {
            Event::Enter { node, frame } => (EventKind::Enter, node, frame, None),
            Event::Iterate { node, frame } => (EventKind::Iterate, node, frame, None),
            Event::Exit { node, frame, items } => (EventKind::Exit, node, frame, Some(items)),
            Event::Stepped { .. } => return None,
        };
        let n = self.nodes.node(node)?;
        let (span, text, depth) = match &self.xslt {
            // (One level below the template rule the part is in.)
            Some(x) => {
                // (Below the instruction it is in, or the template rule for a `match`.)
                let level = x.sheet.expression_at(n.span.start).and_then(|k| x.sheet.expressions.get(k)).map_or(0, |e| e.level);
                (x.sheet.place(&n.span)?, excerpt(x.sheet.text(&n.span), 80), level.saturating_add(1).saturating_add(n.depth))
            }
            None => match &self.program {
                Some(p) => (n.span.clone(), p.info.text(self.expression, &n.span), n.depth),
                None => (n.span.clone(), excerpt(self.expression.get(n.span.clone()).unwrap_or_default(), 80), n.depth),
            },
        };
        Some(EventRecord { kind, span, text, frame, depth, items })
    }

    /// The event of a template rule starting.
    fn rule_record(&self, rule: usize, frame: usize) -> Option<EventRecord> {
        let x = self.xslt.as_ref()?;
        let info = x.infos.get(rule)?;
        Some(EventRecord {
            kind: EventKind::Enter,
            span: info.span.clone().unwrap_or(0..0),
            text: format!("template {}", info.label),
            frame,
            depth: 0,
            items: None,
        })
    }

    /// The template rules running, the innermost first.
    fn template_calls(&self, at: &At<'_, '_>) -> Vec<TemplateCall> {
        let Some(x) = &self.xslt else { return Vec::new() };
        x.activations
            .stack
            .iter()
            .rev()
            .map(|a: &Activation| {
                let info = x.infos.get(a.rule);
                TemplateCall {
                    label: info.map_or_else(String::new, |i| i.label.clone()),
                    span: info.and_then(|i| i.span.clone()),
                    node: a.item.as_ref().map(|item| self.describe(at, item)),
                    position: a.position,
                    last: a.last,
                }
            })
            .collect()
    }

    fn describe(&self, at: &At<'_, '_>, item: &Item) -> ResultItem {
        crate::describe(item, at.xot(), self.map, &self.options, self.source, Some(at.dynamic_context()), self.owner)
    }

    /// XSLT: the nodes the run has built and holds (on the stack), outermost first, each once.
    fn built(&self, at: &At<'_, '_>) -> (Vec<ResultItem>, usize) {
        let Some(x) = &self.xslt else { return (Vec::new(), 0) };
        let xot = at.xot();
        let mut seen: Vec<xot::Node> = Vec::new();
        for value in at.stack() {
            let stack::Value::Sequence(s) = value else { continue };
            for item in s.iter().take(MAX_SHOWN.saturating_mul(4)) {
                let Item::Node(node) = item else { continue };
                let top = xot.root(node);
                if top != x.root && !seen.contains(&top) {
                    seen.push(top);
                }
            }
        }
        let count = seen.len();
        (seen.into_iter().take(MAX_SHOWN).map(|n| self.describe(at, &Item::Node(n))).collect(), count)
    }

    fn value(&self, at: &At<'_, '_>, value: Option<&stack::Value>) -> (Vec<ResultItem>, usize) {
        match value {
            Some(stack::Value::Sequence(s)) => (s.iter().take(MAX_SHOWN).map(|i| self.describe(at, &i)).collect(), s.len()),
            _ => (Vec::new(), 0),
        }
    }

    /// Forget the loops and variables whose frame returned or whose slots are gone.
    fn prune(&mut self, at: &At<'_, '_>) {
        let (depth, height) = (at.depth(), at.stack().len());
        self.loops.retain(|l| l.frame < depth || (l.frame == depth && l.last_slot < height));
        self.reads.retain(|r| match *r {
            Read::Local { frame, slot, .. } => frame < depth || (frame == depth && slot < height),
            Read::Closure { frame, .. } => frame <= depth,
        });
        if let Some(x) = self.xslt.as_mut() {
            x.bound.retain(|&(_, frame, slot)| frame < depth || (frame == depth && slot < height));
        }
    }

    /// What the stop shows.
    fn snapshot(&self, at: &At<'_, '_>, event: EventRecord) -> DebugState {
        let depth = at.depth();
        let stack = at.stack();
        let innermost_rule = self.xslt.as_ref().and_then(|x| x.activations.stack.last().map(|a| (x, a)));
        let context = match self.loops.iter().rev().find(|l| l.frame == depth && l.variable.is_none() && !l.hidden) {
            Some(l) => Some(Context {
                item: self.describe(at, &l.item),
                position: l.position,
                last: l.last,
                // (In XSLT the engine gives a loop no place of its own, so its part is not known.)
                from: if self.xslt.is_some() { None } else { self.nodes.node(l.node).map(|n| n.span.clone()) },
            }),
            // XSLT: the node the innermost rule was applied to.
            None if innermost_rule.is_some() => innermost_rule.and_then(|(x, a)| {
                Some(Context {
                    item: self.describe(at, a.item.as_ref()?),
                    position: a.position,
                    last: a.last,
                    from: x.infos.get(a.rule).and_then(|i| i.span.clone()),
                })
            }),
            None if self.xslt.is_some() => None,
            // A compiled program: its body's context is the document, when there is one (a function has none).
            None if self.program.as_ref().is_some_and(|p| !p.has_context) => None,
            // The expression starts with the document as its context: the bottom of the stack.
            None if depth == 1 => match stack.first() {
                Some(stack::Value::Sequence(s)) => {
                    s.get(0).map(|item| Context { item: self.describe(at, &item), position: Some(1), last: Some(1), from: None })
                }
                _ => None,
            },
            None => None,
        };
        let mut variables: Vec<Variable> = Vec::new();
        let mut add = |name: String, items: Vec<ResultItem>, count: usize| {
            variables.retain(|v| v.name != name);
            if variables.len() < MAX_VARIABLES {
                variables.push(Variable { name, items, count });
            }
        };
        if let Some(x) = &self.xslt {
            for (name, value) in &x.sheet.params {
                add(format!("${name}"), vec![param_item(value)], 1);
            }
            // The `xsl:variable`s of this frame in scope where the run is.
            let here = x.instructions.innermost(depth);
            for &(element, frame, slot) in &x.bound {
                if frame == depth
                    && x.sheet.in_scope(element, here)
                    && let Some(name) = x.sheet.variable_name(element)
                {
                    let (items, count) = self.value(at, stack.get(slot));
                    add(name.to_owned(), items, count);
                }
            }
        }
        if let Some(p) = &self.program {
            // The parameters of the declared function running in this frame.
            if let Some(f) = p.calls.get(&at.function()).and_then(|&i| p.info.functions.get(i)) {
                for (k, name) in f.params.iter().enumerate() {
                    let (items, count) = self.value(at, stack.get(at.base().saturating_add(f.hidden).saturating_add(k)));
                    add(name.clone(), items, count);
                }
            }
        }
        for l in self.loops.iter().filter(|l| l.frame == depth) {
            if let Some(name) = &l.variable {
                add(name.clone(), vec![self.describe(at, &l.item)], 1);
            }
            if let (Some(name), Some(position)) = (&l.position_name, l.position) {
                add(name.clone(), vec![integer_item(position)], 1);
            }
        }
        if let Some(p) = &self.program {
            let here = self.tracker.current().and_then(|n| self.nodes.node(n)).map(|n| n.span.clone());
            for b in p.bound.iter().filter(|b| b.frame == depth && b.slot < stack.len()) {
                if here.as_ref().is_some_and(|h| b.scope.start <= h.start && h.end <= b.scope.end) {
                    let (items, count) = self.value(at, stack.get(b.slot));
                    add(b.name.clone(), items, count);
                }
            }
        }
        for read in &self.reads {
            match *read {
                Read::Local { frame, slot, name } if frame == depth => {
                    let (items, count) = self.value(at, stack.get(slot));
                    add(self.nodes.names.get(name as usize).cloned().unwrap_or_default(), items, count);
                }
                Read::Closure { frame, index, name } if frame == depth => {
                    let value = at.closure_value(usize::from(index));
                    let (items, count) = self.value(at, value.as_ref());
                    add(self.nodes.names.get(name as usize).cloned().unwrap_or_default(), items, count);
                }
                _ => {}
            }
        }
        let span_of = |node: Option<usize>| node.and_then(|n| self.nodes.node(n)).and_then(|n| self.shown_span(&n.span));
        let templates = self.template_calls(at);
        let call_stack: Vec<CallFrame> = if let Some(x) = &self.xslt {
            // The rules running, innermost first, then the transformation itself.
            let mut out: Vec<CallFrame> = x
                .activations
                .stack
                .iter()
                .rev()
                .zip(&templates)
                .map(|(a, t)| CallFrame {
                    function: match &t.node {
                        Some(node) => format!("template {} on {}", t.label, node.path.clone().unwrap_or_else(|| node.kind.clone())),
                        None => format!("template {}", t.label),
                    },
                    definition: t.span.clone(),
                    call: None,
                    at: span_of(self.tracker.frames().get(a.frame.saturating_sub(1)).copied().flatten()),
                    arguments: Vec::new(),
                })
                .collect();
            out.push(CallFrame { function: "the transformation".to_owned(), definition: None, call: None, at: None, arguments: Vec::new() });
            out
        } else if self.program.is_some() {
            self.program_call_stack(at)
        } else {
            self.xpath_call_stack(at)
        };
        let (partial, partial_count) = if self.xslt.is_some() {
            self.built(at)
        } else {
            let builds = at.builds();
            // (A compiled program's result so far is its outermost sequence being built.)
            let build = if self.program.is_some() { builds.first() } else { builds.last() };
            match build {
                Some(items) => (items.iter().take(MAX_SHOWN).map(|i| self.describe(at, i)).collect(), items.len()),
                None => (Vec::new(), 0),
            }
        };
        let mut breakpoints: Vec<Range<usize>> =
            self.breakpoints.iter().filter_map(|&n| self.nodes.node(n)).filter_map(|n| self.shown_span(&n.span)).collect();
        if let Some(x) = &self.xslt {
            breakpoints.extend(x.rule_breakpoints.iter().filter_map(|&r| x.infos.get(r)).filter_map(|i| i.span.clone()));
            breakpoints.extend(x.instruction_breakpoints.iter().filter_map(|&i| x.sheet.instruction(i)).map(|i| i.1));
        }
        breakpoints.sort_by_key(|r| (r.start, r.end));
        DebugState {
            status: Status::Paused,
            at: Some(event),
            context,
            variables,
            call_stack,
            partial,
            partial_count,
            events: self.ring.iter().cloned().collect(),
            stops: self.stops,
            instructions: self.tracker.instructions,
            breakpoints,
            templates,
            result: None,
        }
    }

    /// The XPath call stack: the expression and the inline functions called from it, innermost first.
    fn xpath_call_stack(&self, at: &At<'_, '_>) -> Vec<CallFrame> {
        let frames = at.frames();
        let span_of = |node: Option<usize>| node.and_then(|n| self.nodes.node(n)).map(|n| n.span.clone());
        let mut call_stack: Vec<CallFrame> = frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let definition = if i == 0 { None } else { self.nodes.definitions.get(f.function).cloned().flatten() };
                let function = match &definition {
                    None => "the expression".to_owned(),
                    Some(span) => excerpt(self.expression.get(span.clone()).unwrap_or("function"), 60),
                };
                let call = i
                    .checked_sub(1)
                    .and_then(|below| frames.get(below))
                    .and_then(|caller| at.span_of(caller.function, caller.ip.checked_sub(1)?))
                    .map(|s| s.range())
                    .filter(|s| !s.is_empty());
                CallFrame { function, definition, call, at: span_of(self.tracker.frames().get(i).copied().flatten()), arguments: Vec::new() }
            })
            .collect();
        call_stack.reverse();
        call_stack
    }

    /// A compiled program's call stack: its body and the functions called from it that have places in its text, innermost first,
    /// a declared function with its arguments; at most [`MAX_FRAMES`].
    fn program_call_stack(&self, at: &At<'_, '_>) -> Vec<CallFrame> {
        let Some(p) = &self.program else { return Vec::new() };
        let frames = at.frames();
        let stack = at.stack();
        let span_of = |node: Option<usize>| node.and_then(|n| self.nodes.node(n)).map(|n| n.span.clone());
        let shown: Vec<usize> =
            (0..frames.len()).filter(|&i| i == 0 || frames.get(i).is_some_and(|f| p.placed.get(f.function).copied().unwrap_or(false))).collect();
        let skipped = shown.len().saturating_sub(MAX_FRAMES);
        let mut out: Vec<CallFrame> = shown
            .iter()
            .rev()
            .take(MAX_FRAMES)
            .filter_map(|&i| {
                let f = frames.get(i)?;
                let call = i
                    .checked_sub(1)
                    .and_then(|below| frames.get(below))
                    .and_then(|caller| at.span_of(caller.function, caller.ip.checked_sub(1)?))
                    .map(|s| s.range())
                    .filter(|s| !s.is_empty());
                let here = span_of(self.tracker.frames().get(i).copied().flatten());
                if i == 0 {
                    return Some(CallFrame { function: "the query".to_owned(), definition: None, call: None, at: here, arguments: Vec::new() });
                }
                let (function, definition, arguments) = match p.calls.get(&f.function).and_then(|&k| p.info.functions.get(k)) {
                    Some(d) => {
                        let arguments = d
                            .params
                            .iter()
                            .enumerate()
                            .map(|(k, name)| {
                                let (items, count) = self.value(at, stack.get(f.base.saturating_add(d.hidden).saturating_add(k)));
                                Variable { name: name.clone(), items, count }
                            })
                            .collect();
                        (d.name.clone(), Some(d.declaration.clone()), arguments)
                    }
                    None => {
                        let definition = self.nodes.definitions.get(f.function).cloned().flatten();
                        let text = definition.as_ref().map_or_else(|| "function".to_owned(), |d| p.info.text(self.expression, d));
                        (text, definition, Vec::new())
                    }
                };
                Some(CallFrame { function, definition, call, at: here, arguments })
            })
            .collect();
        if skipped > 0 {
            let function = format!("… {skipped} more calls");
            out.push(CallFrame { function, definition: None, call: None, at: None, arguments: Vec::new() });
        }
        out
    }

    fn wants_stop(&self, event: &Event, record: &EventRecord) -> bool {
        let node = match *event {
            Event::Enter { node, .. } | Event::Iterate { node, .. } | Event::Exit { node, .. } => node,
            Event::Stepped { .. } => return false,
        };
        let is_loop = self.nodes.node(node).is_some_and(|n| n.is_loop);
        let breakpoint = self.breakpoints.contains(&node)
            && match record.kind {
                EventKind::Iterate => is_loop,
                EventKind::Enter => !is_loop,
                EventKind::Exit => false,
            };
        self.stops_for(breakpoint, record)
    }

    /// Whether the run stops at an event: at a breakpoint, when the step asks for it, or when it was paused.
    fn stops_for(&self, breakpoint: bool, record: &EventRecord) -> bool {
        let level = (record.frame, record.depth);
        let stepping = match self.mode {
            Mode::Into => record.kind != EventKind::Exit,
            Mode::Over(at) => record.kind != EventKind::Exit && level <= at,
            Mode::Out(at) => level < at,
            Mode::Continue => false,
        };
        let paused = record.kind != EventKind::Exit && self.shared.pause.load(Ordering::SeqCst);
        breakpoint || stepping || paused
    }

    /// Publish the stop and wait for what to do. An error ends the run (stopped, or paused for too long).
    fn stop_here(&mut self, at: &At<'_, '_>, record: EventRecord) -> EngineResult<()> {
        self.stops = self.stops.saturating_add(1);
        self.shared.pause.store(false, Ordering::SeqCst);
        let level = (record.frame, record.depth);
        let snapshot = self.snapshot(at, record);
        let mut inner = self.shared.lock();
        inner.state = snapshot;
        inner.command = None;
        self.shared.changed.notify_all();
        let started = std::time::Instant::now();
        let action = loop {
            if self.shared.stop.load(Ordering::SeqCst) || started.elapsed() > MAX_PAUSE {
                return Err(stopped_error("the debugged run was stopped"));
            }
            if let Some(action) = inner.command.take() {
                break action;
            }
            inner = self.shared.changed.wait_timeout(inner, TICK).unwrap_or_else(PoisonError::into_inner).0;
        };
        let breakpoints = inner.breakpoints.take();
        inner.state.status = Status::Running;
        drop(inner);
        self.shared.changed.notify_all();
        if let Some(offsets) = breakpoints {
            self.set_breakpoints(&offsets);
        }
        self.mode = match action {
            Action::Into => Mode::Into,
            Action::Over => Mode::Over(level),
            Action::Out => Mode::Out(level),
            Action::Continue => Mode::Continue,
        };
        Ok(())
    }
}

impl Hook for Stepper<'_> {
    fn before(&mut self, at: &At<'_, '_>) -> EngineResult<()> {
        if self.shared.stop.load(Ordering::Relaxed) {
            return Err(stopped_error("the debugged run was stopped"));
        }
        if self.tracker.instructions >= self.limit {
            self.over_limit = true;
            return Err(stopped_error("the debugged run was stopped: it ran more instructions than its limit"));
        }
        let mut events = std::mem::take(&mut self.events);
        let code = self.tracker.observe(&self.nodes, at, &mut events);
        self.prune(at);
        if let Some(p) = self.program.as_mut() {
            p.follow(at);
        }
        let depth = at.depth();
        let mut started = None;
        if let Some(x) = self.xslt.as_mut() {
            x.activations.end(at, |_, _| {});
            started = x.activations.start(at, self.tracker.instructions, 0).map(|rule| (rule, x.rule_breakpoints.contains(&rule)));
        }
        if let Some((rule, breakpoint)) = started
            && let Some(record) = self.rule_record(rule, depth)
        {
            if self.ring.len() >= MAX_EVENTS {
                self.ring.pop_front();
            }
            self.ring.push_back(record.clone());
            if self.stops_for(breakpoint, &record)
                && let Err(e) = self.stop_here(at, record)
            {
                self.events = events;
                return Err(e);
            }
        }
        match code.op {
            Op::Var(slot, name) => {
                let slot = at.base().saturating_add(usize::from(slot));
                self.reads.retain(|r| !matches!(*r, Read::Local { frame, slot: s, .. } if frame == depth && s == slot));
                self.reads.push(Read::Local { frame: depth, slot, name });
            }
            Op::ClosureVar(index, name) => {
                self.reads.retain(|r| !matches!(*r, Read::Closure { frame, index: i, .. } if frame == depth && i == index));
                self.reads.push(Read::Closure { frame: depth, index, name });
            }
            _ => {}
        }
        let mut result = Ok(());
        for event in &events {
            if let Event::Iterate { node, frame } = *event {
                // (The loop's `last`, `position` and item are the top three values: see the engine's loops.)
                let stack = at.stack();
                let height = stack.len();
                let get = |back: usize| match height.checked_sub(back).and_then(|i| stack.get(i)) {
                    Some(stack::Value::Sequence(s)) => s.get(0),
                    _ => None,
                };
                if let (Some(item), Some(last_slot)) = (get(1), height.checked_sub(3)) {
                    let nested = self.loops.iter().filter(|l| l.frame == frame && l.node == node && l.last_slot < last_slot).count();
                    let span = self.nodes.node(node).map(|n| n.span.clone()).unwrap_or(0..0);
                    let (variable, position_name, hidden) = match &self.program {
                        // What the language says the loop binds (for one span, its bindings in order).
                        Some(p) => match p.loops.get(&(span.start, span.end)) {
                            Some(found) => {
                                let info = found.get(nested).or(found.last()).and_then(|&i| p.info.loops.get(i));
                                let variable = info.and_then(|l| l.variable.clone());
                                let hidden = info.is_some_and(|l| l.variable.is_none());
                                (variable, info.and_then(|l| l.position.clone()), hidden)
                            }
                            None => (None, None, false),
                        },
                        None => {
                            let names = binding_names(self.expression.get(span).unwrap_or_default());
                            (names.get(nested).or(names.last()).cloned(), None, false)
                        }
                    };
                    self.loops.retain(|l| !(l.frame == frame && l.last_slot == last_slot));
                    let (position, last) = (number(get(2)), number(get(3)));
                    self.loops.push(Loop { frame, last_slot, node, item, position, last, variable, position_name, hidden });
                }
                // XSLT: a loop the engine gives no place (`xsl:for-each`) takes the place of the part run last; it is followed for the
                // context, not shown as that part's.
                if self.xslt.is_some() && !self.nodes.node(node).is_some_and(|n| n.is_loop) {
                    continue;
                }
            }
            let Some(record) = self.record(event) else { continue };
            if self.ring.len() >= MAX_EVENTS {
                self.ring.pop_front();
            }
            self.ring.push_back(record.clone());
            if self.wants_stop(event, &record)
                && let Err(e) = self.stop_here(at, record)
            {
                result = Err(e);
                break;
            }
        }
        self.events = events;
        result?;
        self.instruction_event(at)
    }
}

impl Stepper<'_> {
    /// XSLT: an instruction mark about to run starts or ends its instruction (after the parts that ended before it): an event, and a
    /// variable bound when an `xsl:variable` ends.
    fn instruction_event(&mut self, at: &At<'_, '_>) -> EngineResult<()> {
        let depth = at.depth();
        let instructions = self.tracker.instructions;
        let Some(x) = self.xslt.as_mut() else { return Ok(()) };
        let Some(seen) = x.instructions.see(at, instructions, 0, |_, _| {}) else { return Ok(()) };
        let (element, kind) = match seen {
            Seen::Entered(e) => (e, EventKind::Enter),
            Seen::Left(e) => (e, EventKind::Exit),
        };
        let stack = at.stack();
        // (At its exit mark an instruction's value is the newest local.)
        let value = stack.len().checked_sub(1);
        if kind == EventKind::Exit
            && x.sheet.variable_name(element).is_some()
            && let Some(slot) = value
        {
            x.bound.retain(|&(_, frame, s)| !(frame == depth && s == slot));
            if x.bound.len() < MAX_VARIABLES {
                x.bound.push((element, depth, slot));
            }
        }
        let breakpoint = kind == EventKind::Enter && x.instruction_breakpoints.contains(&element);
        let Some((label, span, level, _)) = x.sheet.instruction(element) else { return Ok(()) };
        let items = match (kind, value.and_then(|v| stack.get(v))) {
            (EventKind::Exit, Some(stack::Value::Sequence(s))) => Some(s.len()),
            (EventKind::Exit, _) => Some(0),
            _ => None,
        };
        let record = EventRecord { kind, span, text: label.to_owned(), frame: depth, depth: level, items };
        if self.ring.len() >= MAX_EVENTS {
            self.ring.pop_front();
        }
        self.ring.push_back(record.clone());
        if self.stops_for(breakpoint, &record) {
            return self.stop_here(at, record);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::binding_names;

    #[test]
    fn the_names_a_for_binds_are_found_at_its_outermost_level() {
        assert_eq!(binding_names("for $x in 1 to 3 return $x"), ["$x"]);
        assert_eq!(binding_names("for $a in (1, 2), $b in (for $c in 1 return $c) return $a + $b"), ["$a", "$b"]);
        assert_eq!(binding_names("some $i in //item satisfies $i/price > 3"), ["$i"]);
        assert!(binding_names("//item[$x in 1]").is_empty(), "not a for");
        assert!(binding_names("format-number(1, '0')").is_empty());
    }
}
