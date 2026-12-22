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

use std::ops::Range;

use xot::Xot;

use crate::calls::{CallProfiler, Cost};
use crate::probe::{Nodes, excerpt};
use crate::profile::{Profiler, clock};
use crate::xslt::{Compiled, Messages, Param, execute_with, finish, read_source};
use crate::xslt_files::{Sources, run_files};
use crate::xslt_map::{Activations, Instructions, TemplateInfo, prepare};
use crate::{Limits, Options, Phase, Profile, QueryError, SourceMap};

/// The most characters of a part's text.
const TEXT_CHARS: usize = 80;
/// The most bytes of the written result kept.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// The most instructions listed (the stylesheet's elements bound them; this keeps a huge one's list readable).
pub const MAX_INSTRUCTIONS: usize = 10_000;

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

/// An instruction of the stylesheet (an XSLT instruction, a literal result element, an `xsl:when` or `xsl:otherwise`) and what its runs
/// cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionProfile {
    /// `xsl:for-each select="item"` (the value cut), or `<li>` for a literal result element.
    pub label: String,
    /// Its start tag in the stylesheet (bytes).
    pub span: Range<usize>,
    /// The line of its start tag (1-based).
    pub line: usize,
    /// How deep it is in its template (1 for a child of the template).
    pub level: usize,
    /// The template it is in (an index into [`XsltProfile::templates`]).
    pub template: Option<usize>,
    /// The times it ran.
    pub hits: u64,
    /// The engine instructions and time while it was the innermost instruction running (its own work, its expressions, and finding
    /// and starting the rules it applies) and from its start to its end (counted once when it runs inside itself).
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
    /// The instructions of the stylesheet that ran, in the order of its text (at most [`MAX_INSTRUCTIONS`]). The engine instruction
    /// counts of the run include one more for each time an instruction was entered and left (the marks the profiler follows).
    pub instructions: Vec<InstructionProfile>,
    /// The instructions and time outside every template rule.
    pub outside_instructions: u64,
    pub outside_nanos: u64,
    /// The result written out (as [`crate::transform`] writes it, cut at 4 MB), when the run ended.
    pub output: Option<String>,
    /// The output method it was written with.
    pub method: crate::OutputMethod,
    /// Expressions whose parts were not followed (a stylesheet over the padding the places need, see [`crate::xslt_map`]).
    pub unmapped: usize,
    /// The rules were matched to the stylesheet's templates (else they are numbered).
    pub templates_placed: bool,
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
        instructions: Vec::new(),
        outside_instructions: 0,
        outside_nanos: 0,
        output: None,
        method: crate::OutputMethod::default(),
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
    xslt_profile_from(xml, xslt, params, &Sources::default(), limits)
}

/// [`xslt_profile`] for a stylesheet and a document that have locations, reading the files they name through `sources`. The
/// instructions of included and imported modules are not profiled one by one.
pub fn xslt_profile_from(xml: &str, xslt: &str, params: &[Param], sources: &Sources, limits: &Limits) -> XsltProfile {
    // (The engine is early: it can panic on input it does not expect, so a panic is an error here, not a crash.)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(xml, xslt, params, sources, limits))) {
        Ok(done) => done,
        Err(_) => {
            failed(Phase::Run, "the XSLT engine stopped on this input (it does not implement everything of XSLT); nothing was produced".to_owned())
        }
    }
}

fn run(xml: &str, xslt: &str, params: &[Param], sources: &Sources, limits: &Limits) -> XsltProfile {
    let started = clock::Clock::start();
    let (sheet, compiled) = match prepare(xslt, params, sources) {
        Ok(prepared) => prepared,
        Err(e) => return failed(Phase::Compile, e.message),
    };
    let Compiled { program, declared, .. } = compiled;
    let mut xot = Xot::new();
    let root = match read_source(&mut xot, xml, &declared) {
        Ok(root) => root,
        Err(e) => return failed(Phase::Document, e.message),
    };
    let (rules, infos) = sheet.rules(&program);
    let placed = infos.iter().any(|t| t.builtin);
    let nodes = Nodes::of_within(&program, &sheet.virtual_source, |s| sheet.is_mapped(s));
    let mut hook = CallProfiler::new(Profiler::new(nodes, limits), Activations::new(rules), infos.len())
        .with_instructions(Instructions::new(sheet.engine_names()), sheet.element_count());
    let mut said = Messages::default();
    let files = run_files(sources, root, &declared);
    let outcome = execute_with(&mut xot, root, &program, files, &sheet.given, Some(&mut hook), &mut said);
    let nanos = started.nanos();
    hook.end();
    hook.inner.finish(outcome.as_ref().map_or(0, |s| s.len()));
    let mut method = crate::OutputMethod::default();
    let (result, output) = if hook.inner.stopped {
        (Err(QueryError { phase: Phase::Run, code: String::new(), message: hook.inner.stopped_message(limits), span: None }), None)
    } else {
        match outcome {
            Ok(sequence) => {
                let map = SourceMap::of(xml);
                let items = crate::describe_items(&sequence, &program, &xot, Some((&map, xml, root)), &Options::default());
                // (Written as a plain run writes it: what cannot be written fails here as it does there.)
                match finish(&sequence, &mut xot, &declared, said) {
                    Ok(done) => {
                        method = done.method;
                        let mut text = done.text;
                        if text.len() > MAX_OUTPUT {
                            let mut end = MAX_OUTPUT;
                            while !text.is_char_boundary(end) {
                                end -= 1;
                            }
                            text.truncate(end);
                        }
                        (Ok(items), Some(text))
                    }
                    Err(e) => (Err(QueryError { phase: Phase::Run, code: String::new(), message: e.message, span: None }), None),
                }
            }
            Err(e) => (Err(QueryError { phase: Phase::Run, code: String::new(), message: said.told_with(e.message), span: None }), None),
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
    let instructions: Vec<InstructionProfile> = hook
        .instruction_costs
        .iter()
        .enumerate()
        .filter(|(_, c)| c.hits > 0)
        .filter_map(|(element, c)| {
            let (label, span, level, template) = sheet.instruction(element)?;
            Some(InstructionProfile {
                label: label.to_owned(),
                line: line_of(&lines, span.start),
                span,
                level,
                template: template.filter(|_| placed),
                hits: c.hits,
                self_instructions: c.self_instructions,
                total_instructions: c.total_instructions,
                self_nanos: c.self_nanos,
                total_nanos: c.total_nanos,
            })
        })
        .take(MAX_INSTRUCTIONS)
        .collect();
    XsltProfile {
        profile,
        templates,
        instructions,
        outside_instructions: hook.outside.self_instructions,
        outside_nanos: hook.outside.self_nanos,
        output,
        method,
        unmapped: sheet.unmapped,
        templates_placed: placed,
    }
}
