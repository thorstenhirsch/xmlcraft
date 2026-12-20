//! A profiler that follows calls: what the XSLT profiler counts per template rule and the XQuery profiler per declared function.

use xee_interpreter::error::Result as EngineResult;
use xee_interpreter::interpreter::hook::{At, Hook};

use crate::profile::{Profiler, clock};
use crate::xslt_map::{Activation, Activations, Instructions, Running, Seen};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cost {
    pub(crate) hits: u64,
    pub(crate) self_instructions: u64,
    pub(crate) total_instructions: u64,
    pub(crate) self_nanos: u64,
    pub(crate) total_nanos: u64,
}

/// A profiler that also follows the calls of some functions (XSLT's template rules, XQuery's declared functions): the run's own
/// costs as [`Profiler`] counts them, and for each function its calls, the instructions and time while it was the innermost one
/// running (*self*) and from its start to its end (*total*, counted once when it runs inside itself); what ran outside every one of
/// them is counted on its own, so that the self counts add up to the run's.
pub(crate) struct CallProfiler {
    pub(crate) inner: Profiler,
    activations: Activations,
    pub(crate) costs: Vec<Cost>,
    pub(crate) outside: Cost,
    /// XSLT: the instructions running (a stylesheet compiled with marks), and what each instruction element cost (indexed as the
    /// elements; self: while it was the innermost instruction running).
    pub(crate) instructions: Option<Instructions>,
    pub(crate) instruction_costs: Vec<Cost>,
    clock: clock::Clock,
    last: u64,
}

impl CallProfiler {
    /// A profiler for `functions` callables, `activations` saying which engine function is which.
    pub(crate) fn new(inner: Profiler, activations: Activations, functions: usize) -> Self {
        Self {
            inner,
            activations,
            costs: vec![Cost::default(); functions],
            outside: Cost::default(),
            instructions: None,
            instruction_costs: Vec::new(),
            clock: clock::Clock::start(),
            last: 0,
        }
    }

    /// Also follow the instructions of a stylesheet compiled with marks, with `elements` instruction elements.
    pub(crate) fn with_instructions(mut self, instructions: Instructions, elements: usize) -> Self {
        self.instructions = Some(instructions);
        self.instruction_costs = vec![Cost::default(); elements];
        self
    }

    /// The instruction before and its time go to the innermost function running (or to what is outside them).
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
        if let Some(c) = self.instructions.as_ref().and_then(|i| i.stack.last()).and_then(|r| self.instruction_costs.get_mut(r.element)) {
            c.self_instructions = c.self_instructions.saturating_add(1);
            c.self_nanos = c.self_nanos.saturating_add(spent);
        }
    }

    /// An instruction ended: its total, unless it is still running further out (in a rule that applied itself).
    fn close_instruction(costs: &mut [Cost], done: &Running, running: &[Running], instructions: u64, now: u64) {
        if running.iter().any(|r| r.element == done.element) {
            return;
        }
        if let Some(c) = costs.get_mut(done.element) {
            c.total_instructions = c.total_instructions.saturating_add(instructions.saturating_sub(done.instructions));
            c.total_nanos = c.total_nanos.saturating_add(now.saturating_sub(done.nanos));
        }
    }

    /// A call ended: its total, unless the function is still running further out (one that calls itself is counted once).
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
    pub(crate) fn end(&mut self) {
        let now = self.clock.nanos();
        if !self.inner.stopped && self.inner.tracker.instructions > 0 {
            self.charge(now);
        }
        let instructions = self.inner.tracker.instructions;
        let costs = &mut self.costs;
        self.activations.end_all(|done, running| Self::close(costs, done, running, instructions, now));
        let costs = &mut self.instruction_costs;
        if let Some(i) = self.instructions.as_mut() {
            i.end_all(|done, running| Self::close_instruction(costs, done, running, instructions, now));
        }
    }
}

impl Hook for CallProfiler {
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
        let costs = &mut self.instruction_costs;
        let seen = self
            .instructions
            .as_mut()
            .and_then(|i| i.see(at, instructions, now, |done, running| Self::close_instruction(costs, done, running, instructions, now)));
        if let Some(Seen::Entered(element)) = seen
            && let Some(c) = self.instruction_costs.get_mut(element)
        {
            c.hits = c.hits.saturating_add(1);
        }
        self.inner.before(at)
    }
}
