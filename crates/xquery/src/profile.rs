//! The XQuery profiler: a query run once with the engine telling about each instruction (`xmlcraft_query::profile_program`), and
//! what each part of the query, each FLWOR clause and each declared function cost, with their places in the query's text.
//!
//! - **Parts**: the expressions of the query as the XPath profiler counts them (hits, items, instructions and time, self and total).
//! - **Clauses**: for each FLWOR clause and `return`, *hits* (a `for`: the items bound; `order by`, `group by`, `count` and a
//!   window: the tuples, groups or windows gone through after it; `let`, `where`, `return`: the times its expression was evaluated),
//!   *self* (what the clause did itself: binding, looping, testing, sorting) and *total* (with its expressions).
//! - **Functions**: for each declared function its calls, *self* (while it was the innermost declared function running) and *total*
//!   (from each call's start to its end, counted once when it calls itself); what ran outside every declared function is counted on
//!   its own.
//!
//! The run is bounded by [`Limits`] (instructions and, natively, time); the engine's own bound on the depth of calls stops runaway
//! recursion with an error. A panic of the engine is an error here, not a crash.

use std::ops::Range;

use xmlcraft_query::{FunctionCost, Limits, Profile, ProfileNode, failed_profile, profile_program};

use crate::inspect::{ClauseInfo, ClauseKind, inspect};
use crate::{Options, Phase, QueryError, compile_query, describe_result, documents_of, dynamic_context, fix_result_prefixes, run_error};

/// A declared function and what its calls cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionProfile {
    /// `local:fact#1`.
    pub name: String,
    /// Its declaration in the query, and the line it starts on (1-based).
    pub declaration: Range<usize>,
    pub line: usize,
    pub cost: FunctionCost,
    /// Its body was found in the compiled program (else it has no counts).
    pub placed: bool,
}

/// A FLWOR clause (or `return`) and what it cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClauseProfile {
    pub kind: ClauseKind,
    pub label: String,
    pub span: Range<usize>,
    pub line: usize,
    pub hits: u64,
    pub self_instructions: u64,
    pub total_instructions: u64,
    pub self_nanos: u64,
    pub total_nanos: u64,
}

/// A profiled run of a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XqueryProfile {
    /// The parts of the query (spans are places in the query), the hot spots, the totals and the result.
    pub profile: Profile,
    /// The FLWOR clauses in the order of the text.
    pub clauses: Vec<ClauseProfile>,
    /// The declared functions in the order of the prolog.
    pub functions: Vec<FunctionProfile>,
    /// What ran outside every declared function.
    pub outside: FunctionCost,
}

fn failed(error: QueryError) -> XqueryProfile {
    XqueryProfile { profile: failed_profile(error).profile, clauses: Vec::new(), functions: Vec::new(), outside: FunctionCost::default() }
}

/// Run `query` with the profiler, with the document `context` (XML text) as the context item when there is one. A query that does
/// not compile, a document that cannot be read and a run that fails or is stopped say so in the profile's result (the counts are
/// those until then).
pub fn profile(query: &str, context: Option<&str>, options: &Options, limits: &Limits) -> XqueryProfile {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(query, context, options, limits))) {
        Ok(done) => done,
        Err(_) => failed(QueryError {
            phase: Phase::Run,
            code: String::new(),
            message: "the engine stopped on this query (a bug); nothing was changed".to_owned(),
            span: None,
        }),
    }
}

fn run(query: &str, context: Option<&str>, options: &Options, limits: &Limits) -> XqueryProfile {
    let compiled = match compile_query(query, context.is_some(), options).and_then(crate::Compiled::simple) {
        Ok(c) => c,
        Err(e) => return failed(e),
    };
    let (mut documents, root) = match documents_of(context, options) {
        Ok(d) => d,
        Err(e) => return failed(e),
    };
    let (info, clauses) = inspect(&compiled.module, &compiled.program, query);
    let builder = dynamic_context(&compiled, &documents, root);
    let dynamic = builder.build();
    let profiled = profile_program(&compiled.program, query, &info, limits, |hook| {
        let ran = compiled.program.runnable(&dynamic).many_with_hook(documents.xot_mut(), hook);
        // (The run ends here: describing its value is not part of it.)
        hook.ended(ran.as_ref().map_or(0, |s| s.len()));
        match ran {
            Ok(sequence) => {
                fix_result_prefixes(&sequence, &mut documents, root);
                Ok(describe_result(&sequence, &compiled.program, &documents, context, root, options))
            }
            Err(e) => Err(run_error(&e)),
        }
    });
    let starts = line_starts(query);
    let functions = info
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| FunctionProfile {
            name: f.name.clone(),
            declaration: f.declaration.clone(),
            line: line_of(&starts, f.declaration.start),
            cost: profiled.functions.get(i).cloned().unwrap_or_default(),
            placed: f.function.is_some(),
        })
        .collect();
    let clauses = clauses.iter().map(|c| clause_profile(c, &profiled.profile, &starts)).collect();
    XqueryProfile { profile: profiled.profile, clauses, functions, outside: profiled.outside }
}

/// What a clause cost, from the parts inside it (see the module).
fn clause_profile(c: &ClauseInfo, p: &Profile, starts: &[usize]) -> ClauseProfile {
    let within = |outer: &Range<usize>, n: &ProfileNode| outer.start <= n.span.start && n.span.end <= outer.end;
    let own = p.nodes.iter().find(|n| n.span == c.span);
    // The outermost part of the clause's expression (the first of the least deep ones).
    let expression = c.expression.as_ref().and_then(|e| p.nodes.iter().filter(|n| within(e, n)).min_by_key(|n| (n.depth, n.span.start)));
    let hits = match (c.kind, own, expression) {
        (ClauseKind::For | ClauseKind::OrderBy | ClauseKind::GroupBy | ClauseKind::Count | ClauseKind::Window, Some(n), _) if n.is_loop => {
            n.iterations
        }
        (ClauseKind::Let | ClauseKind::Where | ClauseKind::Return, _, Some(n)) => n.entries,
        (_, Some(n), _) => n.entries,
        _ => 0,
    };
    let inside: Vec<&ProfileNode> = p.nodes.iter().filter(|n| within(&c.span, n)).collect();
    ClauseProfile {
        kind: c.kind,
        label: c.label.clone(),
        span: c.span.clone(),
        line: line_of(starts, c.span.start),
        hits,
        self_instructions: own.map_or(0, |n| n.self_instructions),
        total_instructions: inside.iter().fold(0u64, |t, n| t.saturating_add(n.self_instructions)),
        self_nanos: own.map_or(0, |n| n.self_nanos),
        total_nanos: inside.iter().fold(0u64, |t, n| t.saturating_add(n.self_nanos)),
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
