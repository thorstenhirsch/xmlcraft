//! The XSLT profiler: a stylesheet applied once with the engine telling about each instruction, and for each template rule and each
//! part of the stylesheet's expressions how often it ran and what it cost.
//!
//! - **Template rules**: the times each was applied (*hits*), the instructions and time spent while it was the innermost rule running
//!   (*self*: its own instructions and expressions, and finding the rules for the nodes it applies templates to) and from its start to
//!   its end (*total*: with the rules it applied, counted once when a rule runs inside itself). What ran outside every rule (the
//!   initial `apply-templates` and finding the rule for the document node) is counted on its own, so the self counts add up to the run's.
//! - **Expressions**: the parts of the `select`, `test`, `match` (… ) attributes, as the XPath profiler counts them ([`crate::profile`]),
//!   with their places in the stylesheet's text. An instruction that has no expression (a literal result element, `xsl:text`, an
//!   `xsl:apply-templates` without `select`) is not a part: its work is its template's.
//!
//! The run is bounded as the XPath profiler's is ([`Limits`]), and the engine's own bounds stop a rule that applies itself too deeply
//! (an error, not a crash). See [`crate::xslt_map`] for how the places are found.

use xee_interpreter::error::Result as EngineResult;
use xee_interpreter::interpreter::hook::{At, Hook};
use xot::Xot;

use crate::probe::{Nodes, excerpt};
use crate::profile::{Profiler, clock};
use crate::xslt::{Param, compile, execute, read_document, written};
use crate::xslt_map::{Activation, Activations, Sheet, TemplateInfo};
use crate::{Limits, Options, Phase, Profile, QueryError, SourceMap};

/// The most characters of a part's text.
const TEXT_CHARS: usize = 80;
/// The most bytes of the written result kept.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// A template rule and what its runs cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateProfile {
    pub template: TemplateInfo,
    /// The line of its start tag (1-based).
    pub line: Option<usize>,
    /// The times it was applied.
    pub hits: u64,
    pub self_instructions: u64,
    pub total_instructions: u64,
    /// Nanoseconds (0 without a clock).
    pub self_nanos: u64,
    pub total_nanos: u64,
}

/// A profiled transformation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XsltProfile {
    /// The parts of the stylesheet's expressions (each [`crate::ProfileNode::span`] a place in the stylesheet's text), the hot spots,
    /// the totals, and the items of the result (a node of the document with its place in the document's text).
    pub profile: Profile,
    /// The stylesheet's template rules in the order of its text, then the built-in rules that ran.
    pub templates: Vec<TemplateProfile>,
    /// The instructions and time outside every template rule.
    pub outside_instructions: u64,
    pub outside_nanos: u64,
    /// The result written out (as [`crate::transform`] writes it, cut at 4 MB), when the run ended.
    pub output: Option<String>,
    /// Expressions whose parts were not followed (a stylesheet over the padding the places need, see [`crate::xslt_map`]).
    pub unmapped: usize,
    /// The rules were matched to the stylesheet's templates (else they are numbered).
    pub templates_placed: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cost {
    hits: u64,
    self_instructions: u64,
    total_instructions: u64,
    self_nanos: u64,
    total_nanos: u64,
}

struct XsltProfiler {
    inner: Profiler,
    activations: Activations,
    costs: Vec<Cost>,
    outside: Cost,
    clock: clock::Clock,
    last: u64,
}

impl XsltProfiler {
    /// The instruction before and its time go to the innermost rule running (or to what is outside them).
    fn charge(&mut self, now: u64) {
        let spent = now.saturating_sub(self.last);
        self.last = now;
        let cost = match self.activations.stack.last() {
            Some(a) => self.costs.get_mut(a.rule),
            None => Some(&mut self.outside),
        };
        if let Some(c) = cost {
            c.self_instructions = c.self_instructions.saturating_add(1);
            c.self_nanos = c.self_nanos.saturating_add(spent);
        }
    }

    /// A rule ended: its total, unless it is still running further out (a rule that applies itself is counted once).
    fn close(costs: &mut [Cost], done: &Activation, running: &[Activation], instructions: u64, now: u64) {
        if running.iter().any(|a| a.rule == done.rule) {
            return;
        }
        if let Some(c) = costs.get_mut(done.rule) {
            c.total_instructions = c.total_instructions.saturating_add(instructions.saturating_sub(done.instructions));
            c.total_nanos = c.total_nanos.saturating_add(now.saturating_sub(done.nanos));
        }
    }

    /// The run ended.
    fn end(&mut self) {
        let now = self.clock.nanos();
        if !self.inner.stopped && self.inner.tracker.instructions > 0 {
            self.charge(now);
        }
        let instructions = self.inner.tracker.instructions;
        let costs = &mut self.costs;
        self.activations.end_all(|done, running| Self::close(costs, done, running, instructions, now));
    }
}

impl Hook for XsltProfiler {
    fn before(&mut self, at: &At<'_, '_>) -> EngineResult<()> {
        let now = self.clock.nanos();
        if self.inner.tracker.instructions > 0 {
            self.charge(now);
        }
        // (The instruction about to run is the one the inner profiler is about to count.)
        let instructions = self.inner.tracker.instructions;
        let costs = &mut self.costs;
        self.activations.end(at, |done, running| Self::close(costs, done, running, instructions, now));
        if let Some(rule) = self.activations.start(at, instructions, now)
            && let Some(c) = self.costs.get_mut(rule)
        {
            c.hits = c.hits.saturating_add(1);
        }
        self.inner.before(at)
    }
}

fn failed(phase: Phase, message: String) -> XsltProfile {
    XsltProfile {
        profile: Profile {
            result: Err(QueryError { phase, code: String::new(), message, span: None }),
            nodes: Vec::new(),
            hot: Vec::new(),
            instructions: 0,
            nanos: 0,
            timed: clock::TIMED,
            stopped: false,
        },
        templates: Vec::new(),
        outside_instructions: 0,
        outside_nanos: 0,
        output: None,
        unmapped: 0,
        templates_placed: false,
    }
}

/// Where each line of a text starts.
pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i.saturating_add(1))).collect()
}

/// The line (1-based) of an offset.
pub(crate) fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&s| s <= offset).max(1)
}

/// Apply the stylesheet `xslt` to the document `xml` with the profiler, with values for its global parameters (see
/// [`crate::transform_with`]).
pub fn xslt_profile(xml: &str, xslt: &str, params: &[Param], limits: &Limits) -> XsltProfile {
    // (The engine is early: it can panic on input it does not expect, so a panic is an error here, not a crash.)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(xml, xslt, params, limits))) {
        Ok(done) => done,
        Err(_) => {
            failed(Phase::Run, "the XSLT engine stopped on this input (it does not implement everything of XSLT); nothing was produced".to_owned())
        }
    }
}

fn run(xml: &str, xslt: &str, params: &[Param], limits: &Limits) -> XsltProfile {
    let started = clock::Clock::start();
    let sheet = match Sheet::new(xslt, params) {
        Ok(sheet) => sheet,
        Err(e) => return failed(Phase::Compile, e.message),
    };
    let program = match compile(&sheet.engine) {
        Ok(program) => program,
        Err(e) => return failed(Phase::Compile, e.message),
    };
    let mut xot = Xot::new();
    let root = match read_document(&mut xot, xml) {
        Ok(root) => root,
        Err(e) => return failed(Phase::Document, e.message),
    };
    let (rules, infos) = sheet.rules(&program);
    let placed = infos.iter().any(|t| t.builtin);
    let nodes = Nodes::of_within(&program, &sheet.virtual_source, |s| sheet.is_mapped(s));
    let mut hook = XsltProfiler {
        inner: Profiler::new(nodes, limits),
        activations: Activations::new(rules),
        costs: vec![Cost::default(); infos.len()],
        outside: Cost::default(),
        clock: clock::Clock::start(),
        last: 0,
    };
    let outcome = execute(&mut xot, root, &program, Some(&mut hook));
    let nanos = started.nanos();
    hook.end();
    hook.inner.finish(outcome.as_ref().map_or(0, |s| s.len()));
    let (result, output) = if hook.inner.stopped {
        (Err(QueryError { phase: Phase::Run, code: String::new(), message: hook.inner.stopped_message(limits), span: None }), None)
    } else {
        match outcome {
            Ok(sequence) => {
                let map = SourceMap::of(xml);
                let items = crate::describe_items(&sequence, &xot, Some((&map, xml, root)), &Options::default());
                let mut text = written(&sequence, &xot).map(|t| t.text).ok();
                if let Some(t) = text.as_mut()
                    && t.len() > MAX_OUTPUT
                {
                    let mut end = MAX_OUTPUT;
                    while !t.is_char_boundary(end) {
                        end -= 1;
                    }
                    t.truncate(end);
                }
                (Ok(items), text)
            }
            Err(e) => (Err(QueryError { phase: Phase::Run, code: String::new(), message: e.message, span: None }), None),
        }
    };
    let mut profile = hook.inner.profile(result, nanos, &sheet.virtual_source);
    let lines = line_starts(&sheet.original);
    for node in &mut profile.nodes {
        let virtual_span = node.span.clone();
        let Some(place) = sheet.place(&virtual_span) else { continue };
        let line = line_of(&lines, place.start);
        let text = excerpt(sheet.original.get(place.clone()).unwrap_or_default(), TEXT_CHARS);
        let label = sheet.expression_at(virtual_span.start).and_then(|k| sheet.expressions.get(k)).map(|e| e.label.as_str());
        node.text = match (node.depth, label) {
            // (The text first, so that a narrow list shows it; the instruction and attribute after.)
            (0, Some(label)) => format!("{line}: {text}  ({label})"),
            _ => format!("{line}: {text}"),
        };
        node.span = place;
    }
    let template = |(info, c): (&TemplateInfo, &Cost)| TemplateProfile {
        line: info.span.as_ref().map(|s| line_of(&lines, s.start)),
        template: info.clone(),
        hits: c.hits,
        self_instructions: c.self_instructions,
        total_instructions: c.total_instructions,
        self_nanos: c.self_nanos,
        total_nanos: c.total_nanos,
    };
    let mut templates: Vec<TemplateProfile> = infos.iter().zip(&hook.costs).filter(|(i, _)| !i.builtin).map(template).collect();
    templates.extend(infos.iter().zip(&hook.costs).filter(|(i, c)| i.builtin && c.hits > 0).map(template));
    XsltProfile {
        profile,
        templates,
        outside_instructions: hook.outside.self_instructions,
        outside_nanos: hook.outside.self_nanos,
        output,
        unmapped: sheet.unmapped,
        templates_placed: placed,
    }
}
