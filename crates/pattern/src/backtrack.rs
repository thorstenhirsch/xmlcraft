//! The XPath expressions no automaton can run: those with a back-reference, and those that count higher than
//! [`MAX_COUNT`](crate::MAX_COUNT). The same tree is compiled to a small program and matched by backtracking, with a bound on the
//! steps taken and on the choices held open, so a search ends whatever the pattern and the input are (`XPDY0130`).
//!
//! What a back-reference does is XPath and XQuery Functions and Operators 3.1, §5.6.1: it matches the text its group matched last
//! (§5.6.1.3: of a group in a repetition, the last round it took part in), and nothing if the group has matched nothing. Where
//! repetitions nest, the specification leaves to the implementation which text that is: here an optional part (`(.)?`, `(b)*`)
//! starts with its groups empty, so that `^((.)?a\2)+$` matches `babadad`, as the W3C tests expect.

use regex_syntax::hir::{ClassUnicode, Look};

use crate::classes::{contains, variants_of};
use crate::parse::Node;

/// The steps one call may take, besides [`STEPS_PER_BYTE`] for each byte of the input (a few tenths of a second).
const STEPS: u64 = 20_000_000;
const STEPS_PER_BYTE: u64 = 64;
/// The most steps one call may take, however long the input is.
const MAX_STEPS: u64 = 500_000_000;
/// The most choices to come back to, and notes of what to undo then, held at once.
const MAX_OPEN: usize = 1_000_000;

/// The places of the whole match (`[0]`) and of each group: `None` for a group that took no part.
pub(crate) type Spans = Vec<Option<(usize, usize)>>;

/// The steps one call has left.
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn for_input(input: &str) -> Self {
        let bytes = u64::try_from(input.len()).unwrap_or(u64::MAX);
        Self(STEPS.saturating_add(bytes.saturating_mul(STEPS_PER_BYTE)).min(MAX_STEPS))
    }

    fn spend(&mut self, steps: usize) -> Result<(), Spent> {
        self.0 = self.0.checked_sub(u64::try_from(steps).unwrap_or(u64::MAX)).ok_or(Spent)?;
        Ok(())
    }
}

/// The search would take more than it may.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Spent;

#[derive(Clone, Copy, Debug)]
enum Inst {
    /// One character of the class.
    Class(usize),
    /// What group `.0` matched last.
    BackReference(usize),
    Look(Look),
    /// Go on at `.0`; if nothing comes of that, at `.1`.
    Split(usize, usize),
    Jump(usize),
    /// Group `.0` starts, and ends.
    Open(usize),
    Close(usize),
    /// A repetition of one class. It keeps one choice open however far it goes.
    Many {
        class: usize,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
    /// Count repetition `.0` from nothing.
    Reset(usize),
    /// Another round of repetition `counter` (the instructions up to the jump back here), or on to `exit`. `groups` are those
    /// inside it, from the first to before the second.
    Round {
        counter: usize,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        exit: usize,
        groups: (usize, usize),
    },
    Match,
}

/// A pattern compiled for backtracking.
#[derive(Clone, Debug)]
pub(crate) struct Program {
    code: Vec<Inst>,
    classes: Vec<ClassUnicode>,
    counters: usize,
    groups: usize,
    /// The `i` flag: a back-reference matches the text of its group in any case.
    ignore_case: bool,
    /// The pattern begins with `^` (without the `m` flag), so it can match only at the start.
    anchored: bool,
}

impl Program {
    pub(crate) fn new(node: &Node, groups: u32, ignore_case: bool) -> Self {
        let first = match node {
            Node::Concat(nodes) => nodes.first(),
            other => Some(other),
        };
        let mut program = Self {
            code: Vec::new(),
            classes: Vec::new(),
            counters: 0,
            groups: usize::try_from(groups).unwrap_or(0),
            ignore_case,
            anchored: matches!(first, Some(Node::Look(Look::Start))),
        };
        program.emit(node);
        program.code.push(Inst::Match);
        program
    }

    fn class(&mut self, set: &ClassUnicode) -> usize {
        self.classes.push(set.clone());
        self.classes.len().saturating_sub(1)
    }

    /// Set the instruction at `at`, which was left open until its target was known.
    fn patch(&mut self, at: usize, inst: Inst) {
        if let Some(slot) = self.code.get_mut(at) {
            *slot = inst;
        }
    }

    /// The instructions of `node`. The tree is no deeper than the parser lets groups nest.
    fn emit(&mut self, node: &Node) {
        match node {
            Node::Empty => {}
            Node::Class(set) => {
                let class = self.class(set);
                self.code.push(Inst::Class(class));
            }
            Node::BackReference(group) => self.code.push(Inst::BackReference(usize::try_from(*group).unwrap_or(usize::MAX))),
            Node::Look(look) => self.code.push(Inst::Look(*look)),
            Node::Concat(nodes) => nodes.iter().for_each(|node| self.emit(node)),
            Node::Alt(nodes) => {
                let mut jumps = Vec::new();
                for (i, node) in nodes.iter().enumerate() {
                    if i.saturating_add(1) == nodes.len() {
                        self.emit(node);
                    } else {
                        let split = self.code.len();
                        self.code.push(Inst::Jump(0));
                        self.emit(node);
                        jumps.push(self.code.len());
                        self.code.push(Inst::Jump(0));
                        self.patch(split, Inst::Split(split.saturating_add(1), self.code.len()));
                    }
                }
                let end = self.code.len();
                jumps.into_iter().for_each(|at| self.patch(at, Inst::Jump(end)));
            }
            Node::Group { index, node } => {
                let group = usize::try_from(*index).unwrap_or(usize::MAX);
                self.code.push(Inst::Open(group));
                self.emit(node);
                self.code.push(Inst::Close(group));
            }
            Node::Repeat { node, min, max, greedy } => {
                let (min, max, greedy) = (*min, *max, *greedy);
                if let Node::Class(set) = node.as_ref() {
                    let class = self.class(set);
                    self.code.push(Inst::Many { class, min, max, greedy });
                    return;
                }
                let counter = self.counters;
                self.counters = self.counters.saturating_add(1);
                self.code.push(Inst::Reset(counter));
                let round = self.code.len();
                self.code.push(Inst::Jump(0));
                self.emit(node);
                self.code.push(Inst::Jump(round));
                let exit = self.code.len();
                self.patch(round, Inst::Round { counter, min, max, greedy, exit, groups: groups_in(node) });
            }
        }
    }

    /// The first match that starts at or after `from`.
    pub(crate) fn find(&self, input: &str, from: usize, budget: &mut Budget) -> Result<Option<Spans>, Spent> {
        let mut run = Run { program: self, input, open: Vec::new(), counters: Vec::new(), opened: Vec::new(), spans: Vec::new() };
        let mut start = from;
        while !(self.anchored && start > 0) {
            if let Some(end) = run.from(start, budget)? {
                if let Some(whole) = run.spans.first_mut() {
                    *whole = Some((start, end));
                }
                return Ok(Some(run.spans));
            }
            let Some(c) = input.get(start..).and_then(|rest| rest.chars().next()) else { break };
            start = start.saturating_add(c.len_utf8());
        }
        Ok(None)
    }
}

/// The first group inside `node` and one past the last (they are numbered in the order they open, so they are in a row).
fn groups_in(node: &Node) -> (usize, usize) {
    fn walk(node: &Node, range: &mut (usize, usize)) {
        match node {
            Node::Group { index, node } => {
                let group = usize::try_from(*index).unwrap_or(usize::MAX);
                *range = (range.0.min(group), range.1.max(group.saturating_add(1)));
                walk(node, range);
            }
            Node::Concat(nodes) | Node::Alt(nodes) => nodes.iter().for_each(|node| walk(node, range)),
            Node::Repeat { node, .. } => walk(node, range),
            Node::Empty | Node::Class(_) | Node::Look(_) | Node::BackReference(_) => {}
        }
    }
    let mut range = (usize::MAX, 0);
    walk(node, &mut range);
    if range.0 < range.1 { range } else { (0, 0) }
}

/// Something to do when the way being tried fails.
#[derive(Clone, Copy)]
enum Pending {
    /// Go on at `pc` from `pos`.
    Try {
        pc: usize,
        pos: usize,
    },
    /// A greedy repetition of one class gives back its last character; it keeps those before `floor`.
    GiveBack {
        pc: usize,
        end: usize,
        floor: usize,
    },
    /// A reluctant repetition of one class takes one more character.
    TakeMore {
        pc: usize,
        pos: usize,
        class: usize,
        left: Option<u32>,
    },
    /// A reluctant repetition takes another round.
    Enter {
        pc: usize,
        pos: usize,
        counter: usize,
    },
    /// Undo a change.
    Counter {
        counter: usize,
        was: (u32, usize),
    },
    Opened {
        group: usize,
        was: usize,
    },
    Span {
        group: usize,
        was: Option<(usize, usize)>,
    },
}

struct Run<'a> {
    program: &'a Program,
    input: &'a str,
    open: Vec<Pending>,
    /// For each repetition, the rounds it has begun and where the last one did.
    counters: Vec<(u32, usize)>,
    /// Where each group last started.
    opened: Vec<usize>,
    spans: Spans,
}

impl Run<'_> {
    /// The end of the match that starts at `start`, if there is one.
    fn from(&mut self, start: usize, budget: &mut Budget) -> Result<Option<usize>, Spent> {
        let program = self.program;
        let groups = program.groups.saturating_add(1);
        // Setting the tables up is work too, for a pattern of many groups on a long input.
        budget.spend(groups.saturating_add(program.counters))?;
        self.open.clear();
        self.counters.clear();
        self.counters.resize(program.counters, (0, 0));
        self.opened.clear();
        self.opened.resize(groups, 0);
        self.spans.clear();
        self.spans.resize(groups, None);
        let (mut pc, mut pos) = (0usize, start);
        loop {
            budget.spend(1)?;
            if self.open.len() > MAX_OPEN {
                return Err(Spent);
            }
            let next = pc.saturating_add(1);
            // Where to go on; `None` if this way has failed.
            let go: Option<(usize, usize)> = match program.code.get(pc).copied() {
                Some(Inst::Match) => return Ok(Some(pos)),
                Some(Inst::Class(class)) => self.one(pos, class).map(|after| (next, after)),
                Some(Inst::BackReference(group)) => self.again(pos, group, budget)?.map(|after| (next, after)),
                Some(Inst::Look(look)) => self.looks(look, pos).then_some((next, pos)),
                Some(Inst::Split(first, second)) => {
                    self.open.push(Pending::Try { pc: second, pos });
                    Some((first, pos))
                }
                Some(Inst::Jump(to)) => Some((to, pos)),
                Some(Inst::Open(group)) => {
                    if let Some(at) = self.opened.get_mut(group) {
                        self.open.push(Pending::Opened { group, was: std::mem::replace(at, pos) });
                    }
                    Some((next, pos))
                }
                Some(Inst::Close(group)) => {
                    let from = self.opened.get(group).copied().unwrap_or(pos);
                    if let Some(span) = self.spans.get_mut(group) {
                        self.open.push(Pending::Span { group, was: span.replace((from, pos)) });
                    }
                    Some((next, pos))
                }
                Some(Inst::Many { class, min, max, greedy: true }) => self.most(next, pos, class, (min, max), budget)?,
                Some(Inst::Many { class, min, max, greedy: false }) => self.least(next, pos, class, (min, max), budget)?,
                Some(Inst::Reset(counter)) => {
                    self.count(counter, (0, pos));
                    Some((next, pos))
                }
                Some(Inst::Round { counter, min, max, greedy, exit, groups }) => {
                    let (rounds, began) = self.counters.get(counter).copied().unwrap_or_default();
                    if rounds == 0 && min == 0 {
                        self.forget(groups, budget)?;
                    }
                    if rounds < min {
                        self.count(counter, (rounds.saturating_add(1), pos));
                        Some((next, pos))
                    } else if (rounds > 0 && began == pos) || max.is_some_and(|max| rounds >= max) {
                        // A round that took nothing is the last: another would do the same.
                        Some((exit, pos))
                    } else if greedy {
                        self.open.push(Pending::Try { pc: exit, pos });
                        self.count(counter, (rounds.saturating_add(1), pos));
                        Some((next, pos))
                    } else {
                        self.open.push(Pending::Enter { pc: next, pos, counter });
                        Some((exit, pos))
                    }
                }
                None => None,
            };
            match go {
                Some(to) => (pc, pos) = to,
                None => match self.back(budget)? {
                    Some(to) => (pc, pos) = to,
                    None => return Ok(None),
                },
            }
        }
    }

    /// Go back to the last choice that is left, undoing what was done since it.
    fn back(&mut self, budget: &mut Budget) -> Result<Option<(usize, usize)>, Spent> {
        while let Some(back) = self.open.pop() {
            budget.spend(1)?;
            match back {
                Pending::Try { pc, pos } => return Ok(Some((pc, pos))),
                Pending::GiveBack { pc, end, floor } => {
                    let Some(c) = self.input.get(..end).and_then(|taken| taken.chars().next_back()) else { continue };
                    let end = end.saturating_sub(c.len_utf8());
                    if end > floor {
                        self.open.push(Pending::GiveBack { pc, end, floor });
                    }
                    return Ok(Some((pc, end)));
                }
                Pending::TakeMore { pc, pos, class, left } => {
                    if left == Some(0) {
                        continue;
                    }
                    let Some(after) = self.one(pos, class) else { continue };
                    self.open.push(Pending::TakeMore { pc, pos: after, class, left: left.map(|left| left.saturating_sub(1)) });
                    return Ok(Some((pc, after)));
                }
                Pending::Enter { pc, pos, counter } => {
                    let rounds = self.counters.get(counter).map_or(0, |c| c.0);
                    self.count(counter, (rounds.saturating_add(1), pos));
                    return Ok(Some((pc, pos)));
                }
                Pending::Counter { counter, was } => {
                    if let Some(now) = self.counters.get_mut(counter) {
                        *now = was;
                    }
                }
                Pending::Opened { group, was } => {
                    if let Some(now) = self.opened.get_mut(group) {
                        *now = was;
                    }
                }
                Pending::Span { group, was } => {
                    if let Some(now) = self.spans.get_mut(group) {
                        *now = was;
                    }
                }
            }
        }
        Ok(None)
    }

    /// Empty the groups from `first` to before `end`.
    fn forget(&mut self, (first, end): (usize, usize), budget: &mut Budget) -> Result<(), Spent> {
        budget.spend(end.saturating_sub(first))?;
        for group in first..end {
            if let Some(span) = self.spans.get_mut(group)
                && span.is_some()
            {
                self.open.push(Pending::Span { group, was: span.take() });
            }
        }
        Ok(())
    }

    fn count(&mut self, counter: usize, to: (u32, usize)) {
        if let Some(now) = self.counters.get_mut(counter) {
            self.open.push(Pending::Counter { counter, was: std::mem::replace(now, to) });
        }
    }

    /// The place after the character at `pos`, if it is one of the class.
    fn one(&self, pos: usize, class: usize) -> Option<usize> {
        let c = self.input.get(pos..)?.chars().next()?;
        contains(self.program.classes.get(class)?, c).then(|| pos.saturating_add(c.len_utf8()))
    }

    /// A greedy repetition of one class.
    fn most(
        &mut self,
        next: usize,
        pos: usize,
        class: usize,
        (min, max): (u32, Option<u32>),
        budget: &mut Budget,
    ) -> Result<Option<(usize, usize)>, Spent> {
        let (mut end, mut taken) = (pos, 0u32);
        let mut floor = (min == 0).then_some(pos);
        while max.is_none_or(|max| taken < max) {
            let Some(after) = self.one(end, class) else { break };
            budget.spend(1)?;
            (end, taken) = (after, taken.saturating_add(1));
            if taken == min {
                floor = Some(end);
            }
        }
        Ok(floor.map(|floor| {
            if end > floor {
                self.open.push(Pending::GiveBack { pc: next, end, floor });
            }
            (next, end)
        }))
    }

    /// A reluctant repetition of one class.
    fn least(
        &mut self,
        next: usize,
        pos: usize,
        class: usize,
        (min, max): (u32, Option<u32>),
        budget: &mut Budget,
    ) -> Result<Option<(usize, usize)>, Spent> {
        let mut end = pos;
        for _ in 0..min {
            let Some(after) = self.one(end, class) else { return Ok(None) };
            budget.spend(1)?;
            end = after;
        }
        self.open.push(Pending::TakeMore { pc: next, pos: end, class, left: max.map(|max| max.saturating_sub(min)) });
        Ok(Some((next, end)))
    }

    /// The place after the text of `group` again, if it is at `pos`.
    fn again(&self, pos: usize, group: usize, budget: &mut Budget) -> Result<Option<usize>, Spent> {
        let Some((from, to)) = self.spans.get(group).copied().flatten() else { return Ok(Some(pos)) };
        let (Some(text), Some(rest)) = (self.input.get(from..to), self.input.get(pos..)) else { return Ok(None) };
        budget.spend(text.len())?;
        if !self.program.ignore_case {
            return Ok(rest.starts_with(text).then(|| pos.saturating_add(text.len())));
        }
        let (mut end, mut rest) = (pos, rest.chars());
        for wanted in text.chars() {
            let Some(c) = rest.next() else { return Ok(None) };
            if c != wanted && !variants_of(wanted).contains(&c) {
                return Ok(None);
            }
            end = end.saturating_add(c.len_utf8());
        }
        Ok(Some(end))
    }

    /// `^` and `$`: with the `m` flag also the places after and before a line end, but for the place after one that ends the input.
    fn looks(&self, look: Look, pos: usize) -> bool {
        let end = self.input.len();
        match look {
            Look::Start => pos == 0,
            Look::End => pos == end,
            Look::StartLF => pos == 0 || (pos < end && self.input.get(..pos).is_some_and(|before| before.ends_with('\n'))),
            Look::EndLF => pos == end || self.input.get(pos..).is_some_and(|rest| rest.starts_with('\n')),
            // The parser makes no other.
            _ => false,
        }
    }
}
