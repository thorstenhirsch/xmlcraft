//! The profiler and the debugger for a language that compiles to the engine itself (XQuery): it gives the compiled program, the text
//! the program's spans are places in, and what the engine cannot tell ([`ProgramInfo`]): which engine functions are its declared
//! functions, where its variables are read and bound, and what its parts are called. [`profile_program`] runs the program with the
//! profiler; [`crate::debug::Debugger::start_program`] runs it in the debugger.
//!
//! The spans of such a program are places in the language's own text, so the parts of the profile and the stops of the debugger
//! are places in it with no mapping. What the language makes around a reference to a variable (the atomizing of `{$x}`, the key of
//! an `order by`) can read variables of its own at the reference's place; [`crate::probe`] tells the variable's own read from them.

use std::collections::HashMap;
use std::ops::Range;

use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::hook::Hook;

use crate::calls::{CallProfiler, Cost};
use crate::probe::{Nodes, excerpt};
use crate::profile::{Profiler, clock};
use crate::xslt_map::Activations;
use crate::{Evaluated, Limits, Phase, Profile, QueryError};

/// The most characters of a part's text.
const TEXT_CHARS: usize = 80;

/// A function the program declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionInfo {
    /// The engine function its body is (an index into the program's functions); none when it was not found.
    pub function: Option<usize>,
    /// `local:fact#1`.
    pub name: String,
    /// The names of its parameters (`$n`). In the engine's frame of a call they follow the function's own hidden arguments.
    pub params: Vec<String>,
    /// How many hidden arguments come before the parameters (XQuery's environment: one).
    pub hidden: usize,
    /// Its declaration, and its body.
    pub declaration: Range<usize>,
    pub body: Range<usize>,
}

/// A loop that binds a variable (a `for` clause, `some`, `every`) or that runs over a stream the language made (the tuples after
/// `order by`): the context item of none of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopInfo {
    /// The span the engine gives the loop.
    pub span: Range<usize>,
    /// The variable bound to each item (`$x`), and the one bound to its position (`$i` of `at $i`).
    pub variable: Option<String>,
    pub position: Option<String>,
    /// Where the variables are in scope.
    pub scope: Range<usize>,
}

/// A variable bound to the value of an expression (`let $y := …`): it is in the slot that expression's value is left in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LetInfo {
    /// The expression whose value it is.
    pub expression: Range<usize>,
    /// `$y`.
    pub name: String,
    /// Where it is in scope.
    pub scope: Range<usize>,
}

/// What the language says about its program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramInfo {
    /// Its declared functions.
    pub functions: Vec<FunctionInfo>,
    /// The places of the references to its variables (`$x`), with the variable's name; a global variable's too.
    pub reads: Vec<(Range<usize>, String)>,
    pub loops: Vec<LoopInfo>,
    pub lets: Vec<LetInfo>,
    /// Parts with a name of their own, shown in place of their text when it does not say what they are (a `for` clause, whose span
    /// starts at its variable: `for $x in …`).
    pub labels: Vec<(Range<usize>, String)>,
    /// The engine function that is the program's body (its main function): the call stack names it.
    pub main: Option<usize>,
}

impl ProgramInfo {
    pub(crate) fn read_map(&self) -> HashMap<(usize, usize), String> {
        self.reads.iter().map(|(span, name)| ((span.start, span.end), name.clone())).collect()
    }

    /// The engine functions that are declared functions, and which one each is.
    pub(crate) fn calls(&self) -> HashMap<usize, usize> {
        self.functions.iter().enumerate().filter_map(|(i, f)| f.function.map(|k| (k, i))).collect()
    }

    /// A part's text: its label when it has one, else its text cut.
    pub(crate) fn text(&self, source: &str, span: &Range<usize>) -> String {
        match self.labels.iter().find(|(s, _)| s == span) {
            Some((_, label)) => label.clone(),
            None => excerpt(source.get(span.clone()).unwrap_or_default(), TEXT_CHARS),
        }
    }
}

/// What a declared function's calls cost.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FunctionCost {
    /// The times it was called.
    pub calls: u64,
    pub self_instructions: u64,
    /// From each call's start to its end, counted once when it runs inside itself (recursion).
    pub total_instructions: u64,
    /// Nanoseconds (0 without a clock).
    pub self_nanos: u64,
    pub total_nanos: u64,
}

impl From<&Cost> for FunctionCost {
    fn from(c: &Cost) -> Self {
        FunctionCost {
            calls: c.hits,
            self_instructions: c.self_instructions,
            total_instructions: c.total_instructions,
            self_nanos: c.self_nanos,
            total_nanos: c.total_nanos,
        }
    }
}

/// A profiled run of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramProfile {
    /// The parts (with their places in the language's text), the hot spots, the totals and the result.
    pub profile: Profile,
    /// The declared functions, in the order of [`ProgramInfo::functions`].
    pub functions: Vec<FunctionCost>,
    /// What ran outside every declared function (the body).
    pub outside: FunctionCost,
}

/// A profile of a run that did not happen.
pub fn failed_profile(error: QueryError) -> ProgramProfile {
    ProgramProfile {
        profile: Profile { result: Err(error), nodes: Vec::new(), hot: Vec::new(), instructions: 0, nanos: 0, timed: clock::TIMED, stopped: false },
        functions: Vec::new(),
        outside: FunctionCost::default(),
    }
}

/// The profiler's hook on a program's run: the engine is given it (`many_with_hook`), and [`ProfileHook::ended`] is called as soon
/// as the engine is done, so that turning its value into a result is not charged to the run.
pub struct ProfileHook {
    hook: CallProfiler,
    started: clock::Clock,
    /// The run's time and its number of items, once it ended.
    ended: Option<(u64, usize)>,
}

impl ProfileHook {
    /// The engine is done, with a value of `items` items (none when it failed). Only the first call counts.
    pub fn ended(&mut self, items: usize) {
        if self.ended.is_some() {
            return;
        }
        let nanos = self.started.nanos();
        self.hook.end();
        self.hook.inner.finish(items);
        self.ended = Some((nanos, items));
    }
}

impl Hook for ProfileHook {
    fn before(&mut self, at: &xee_interpreter::interpreter::hook::At<'_, '_>) -> xee_interpreter::error::Result<()> {
        self.hook.before(at)
    }
}

/// Run a compiled program with the profiler: `run` runs it with the hook it is given (the engine's `many_with_hook`), calls
/// [`ProfileHook::ended`] as soon as the engine is done, and returns what the run came to. The program's spans are places in
/// `source`.
pub fn profile_program(
    program: &Program,
    source: &str,
    info: &ProgramInfo,
    limits: &Limits,
    run: impl FnOnce(&mut ProfileHook) -> Result<Evaluated, QueryError>,
) -> ProgramProfile {
    let started = clock::Clock::start();
    let nodes = Nodes::of_program(program, source, &info.read_map());
    let mut hook = ProfileHook {
        hook: CallProfiler::new(Profiler::new(nodes, limits), Activations::new(info.calls()), info.functions.len()),
        started,
        ended: None,
    };
    let result = run(&mut hook);
    // (A run that did not say it ended ends here, with its result's items.)
    hook.ended(result.as_ref().map_or(0, |r| r.count));
    let nanos = hook.ended.map_or(0, |(n, _)| n);
    let hook = hook.hook;
    let result = if hook.inner.stopped {
        Err(QueryError { phase: Phase::Run, code: String::new(), message: hook.inner.stopped_message(limits), span: None })
    } else {
        result
    };
    let mut profile = hook.inner.profile(result, nanos, source);
    let labels: HashMap<(usize, usize), &str> = info.labels.iter().map(|(s, l)| ((s.start, s.end), l.as_str())).collect();
    for node in &mut profile.nodes {
        node.text = match labels.get(&(node.span.start, node.span.end)) {
            Some(label) => (*label).to_owned(),
            None => excerpt(source.get(node.span.clone()).unwrap_or_default(), TEXT_CHARS),
        };
    }
    ProgramProfile { profile, functions: hook.costs.iter().map(FunctionCost::from).collect(), outside: FunctionCost::from(&hook.outside) }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use xee_xpath::{Documents, Queries, Query};

    #[test]
    fn what_comes_after_the_engine_ended_is_not_charged_to_the_run() {
        let source = "for $i in 1 to 50 return $i * 2";
        let queries = Queries::default();
        let query = queries.sequence(source).expect("compiles");
        let mut documents = Documents::new();
        let builder = query.dynamic_context_builder(&documents);
        let context = builder.build();
        let program = query.program();
        let wait = std::time::Duration::from_millis(200);
        let p = profile_program(program, source, &ProgramInfo::default(), &Limits::default(), |hook| {
            let ran = program.runnable(&context).many_with_hook(documents.xot_mut(), hook).map(|s| s.len());
            hook.ended(*ran.as_ref().unwrap_or(&0));
            // (What turning the value into a result would take.)
            std::thread::sleep(wait);
            Ok(Evaluated { items: Vec::new(), count: ran.unwrap_or(0) })
        });
        let limit = u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX);
        assert!(p.profile.result.is_ok());
        assert!(p.profile.instructions > 0);
        assert!(p.profile.nanos < limit, "the run's time {} leaves out what came after it", p.profile.nanos);
        assert!(p.outside.self_nanos < limit, "and so does the time outside every function: {}", p.outside.self_nanos);
        let parts = p.profile.nodes.iter().fold(0u64, |t, n| t.saturating_add(n.self_nanos));
        assert!(parts < limit, "and the parts' time: {parts}");
    }
}
