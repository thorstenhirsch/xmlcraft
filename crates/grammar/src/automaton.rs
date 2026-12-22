//! Content models compiled to Glushkov (position) automata.
//!
//! Every occurrence of an element or wildcard in the (expanded) content model is a *position*; the automaton knows which positions may
//! come first, which may follow which, and which may come last. Reading a child element moves from a set of positions to the positions
//! that follow and match it. For a deterministic model (which both DTD and XML Schema require) the set has one position, so the cost of
//! a step is the size of one follow list, looked up by name when the list is long.
//!
//! A counted occurrence (`{m,n}`) is unrolled into copies of the particle while the copies hold at most [`UNROLL_UP_TO`] positions.
//! A larger one is compiled once and *counted*: the particle gets a counter, and a state is a set of configurations (a position and
//! the values of the counters around it). An edge of the automaton says what it does to the counters: it leaves the counted particles
//! the position before it is in, below the level where the edge was made (each must have occurred at least its minimum), it may start
//! another occurrence of the particle at that level (which must not have reached its maximum), and it enters the counted particles of
//! the position after it (each at its first occurrence). This is the Glushkov construction with counters; a model of any count then
//! has as many positions as it is written with, and reading it costs time and memory in what was read, not in its counts.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::name::{Name, Term};
use crate::particle::{Occurs, Particle, ParticleKind};

/// The most positions one content model may unroll to.
pub const MAX_POSITIONS: usize = 100_000;
/// The most work (edges made, positions copied) building one automaton may take.
pub const MAX_WORK: u64 = 10_000_000;
/// How deep particles may nest.
pub const MAX_DEPTH: usize = 256;
/// A counted particle is unrolled while its copies hold at most this many positions; past that it is counted.
pub const UNROLL_UP_TO: usize = 1_000;
/// The most configurations a state keeps (a model that is not deterministic, with counters, can be in many at once, even with
/// their counts kept as ranges). Past that, or when one step would take more than [`MAX_STEP_WORK`], the state gives its counters up:
/// it is then read on the positions alone, which lets in every content the model allows (and maybe more), and says so
/// ([`State::is_exact`]).
pub const MAX_CONFIGURATIONS: usize = 1_000;
/// The most edges one step may look at before the state gives its counters up.
pub const MAX_STEP_WORK: usize = 200_000;
/// The most configurations [`Automaton::shortest_completion`] looks at before it gives up.
pub const MAX_SEARCH: usize = 200_000;
/// A follow list longer than this is looked up by name.
const INDEX_FROM: usize = 8;
/// `expected` says what is mandatory only where there are at most this many different things to say it of.
const MANDATORY_CANDIDATES: usize = 32;

/// Why a content model cannot be compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    /// A particle that may occur at least `min` and at most `max` times, with `min` more than `max`.
    BadOccurs { min: u32, max: u32 },
    /// The model has more than [`MAX_POSITIONS`] positions (counted particles that are unrolled count as often as they are copied),
    /// or building the automaton takes more than [`MAX_WORK`].
    TooLarge,
    /// The particles nest deeper than [`MAX_DEPTH`].
    TooDeep,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::BadOccurs { min, max } => write!(f, "a particle cannot occur at least {min} and at most {max} times"),
            CompileError::TooLarge => write!(f, "the content model is too large (more than {MAX_POSITIONS} positions)"),
            CompileError::TooDeep => write!(f, "the content model nests deeper than {MAX_DEPTH} levels"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Two particles of a model that can both match the same element: the model is not deterministic ("Unique Particle Attribution").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ambiguity {
    /// The tokens of the two particles.
    pub first: usize,
    pub second: usize,
    /// What they compete for (the term of the first).
    pub term: Term,
}

/// What may come next, as far as [`Automaton::expected`] tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected<'a> {
    pub term: &'a Term,
    /// The token of the particle (of the first one, if the term is in the model more than once).
    pub token: usize,
    /// The content cannot be finished without this one: every way on passes through it.
    pub mandatory: bool,
}

/// An element or wildcard of the model, as it comes in a completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol<'a> {
    pub term: &'a Term,
    pub token: usize,
}

/// Where a read of the children has got to: before the first, or after one of a set of configurations.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    at_start: bool,
    configs: Vec<Config>,
    /// How many different particles those configurations are at.
    particles: usize,
    /// The counters were given up (too many configurations): the configurations are positions alone.
    loose: bool,
}

/// A position, with the values the counters of the counted particles it is in (outermost first) may have, as ranges (`lo..=hi`):
/// how many occurrences of each have been started. A configuration stands for every combination of values in its ranges. Without
/// counters it is the position alone.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Config {
    at: u32,
    counts: Vec<(u32, u32)>,
}

/// A counted particle that is not unrolled.
#[derive(Clone, Copy, Debug)]
struct Counter {
    /// The fewest occurrences after which it may be left (1 at most when an occurrence may be empty: the rest can be empty ones).
    min: u32,
    max: Option<u32>,
}

impl Counter {
    /// The highest value the counter needs: past its minimum, an unbounded particle is the same however often it occurred.
    fn cap(&self) -> u32 {
        self.max.unwrap_or(self.min.max(1))
    }
}

/// The counters of a model.
#[derive(Clone, Debug)]
struct Counting {
    /// The counters of the counted particles each position is in, outermost first (empty without counters).
    chain_of: Vec<Vec<u32>>,
    counters: Vec<Counter>,
    /// The most configurations a state keeps before it gives its counters up ([`MAX_CONFIGURATIONS`]).
    max_configurations: usize,
}

/// An edge to a position: made where the counters of the two positions are the first `level` of each, and starting another
/// occurrence of the counted particle at `level - 1` when `again`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Edge {
    to: u32,
    level: u16,
    again: bool,
}

impl State {
    /// How many particles the last child read may have been taken by: one for a deterministic model (and for the start). (The copies
    /// of a counted particle are one particle: `(a?){1,3}` after `a` is at the first or the second copy of `a`, which is one particle.)
    pub fn alternatives(&self) -> usize {
        if self.at_start { 1 } else { self.particles }
    }

    /// Whether the state is exact. It is not once its counters were given up (more than [`MAX_CONFIGURATIONS`] configurations, or
    /// a step of more than [`MAX_STEP_WORK`]): from then on the children are read on the positions alone, so nothing the model allows
    /// is refused, but some counts it does not allow may be taken. A validator says the content was checked only in part.
    pub fn is_exact(&self) -> bool {
        !self.loose
    }
}

/// A step that was possible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub state: State,
    /// The token of the particle that took the element (the first, in position order, if more than one could).
    pub token: usize,
}

#[derive(Clone, Debug)]
struct Leaf {
    term: Term,
    token: usize,
}

/// Positions that may come next, with a way to find those that match a name quickly when there are many.
#[derive(Clone, Debug, Default)]
struct Follow {
    items: Vec<Edge>,
    index: Option<Index>,
}

#[derive(Clone, Debug)]
struct Index {
    /// The edges (indexes into the items) to elements, by local name.
    by_local: HashMap<String, Vec<u32>>,
    /// The edges to wildcards.
    wildcards: Vec<u32>,
}

/// What happens when an element particle and a wildcard particle can both take an element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Competition {
    /// The model is not deterministic (XML 1.0, XML Schema 1.0).
    #[default]
    Forbidden,
    /// The element particle takes it (XML Schema 1.1, Structures §3.8.4.2: a validation path attributes an element to a wildcard only
    /// when no element particle could take it there). Two element particles, or two wildcards, still may not compete.
    ElementWins,
}

/// A content model, compiled.
#[derive(Clone, Debug)]
pub struct Automaton {
    competition: Competition,
    leaves: Vec<Leaf>,
    /// The leaf each position is an occurrence of.
    leaf_of: Vec<u32>,
    /// The counted particles (boxed: most models have none).
    counting: Box<Counting>,
    start: Follow,
    follow: Vec<Follow>,
    accepting: Vec<bool>,
    nullable: bool,
}

// --- the expanded expression -----------------------------------------------------------------------------------------------

/// The content model with its counts unrolled.
enum Re {
    /// Nothing: the empty sequence.
    Eps,
    /// No sequence at all.
    Fail,
    /// An element or wildcard (an index into the leaves).
    Leaf(usize),
    Seq(Vec<Re>),
    Alt(Vec<Re>),
    /// `x*`
    Star(Box<Re>),
    /// `x+`
    Plus(Box<Re>),
    /// `x?`
    Opt(Box<Re>),
    /// `(c1 (c2 (c3)?)?)?`: the optional copies of a counted particle, kept flat so that a count of a thousand is not a nesting of a
    /// thousand.
    Tail(Vec<Re>),
    /// `x{min,max}` with a counter, not unrolled (`max` above 1).
    Count {
        body: Box<Re>,
        min: u32,
        max: Option<u32>,
    },
}

struct Expander {
    leaves: Vec<Leaf>,
    /// Counted particles whose copies would hold more positions than this are counted instead.
    unroll_up_to: usize,
}

/// `(x{a,b}){c,d}` as one count of `x`, where that is exact: the numbers of `x` it allows, every `k*a..=k*b` for `k` from `c` to
/// `d`, are a range (or `0` and a range, which is the range made optional: the `bool`). They are when `(k+1)*a <= k*b + 1` for the
/// smallest `k` that is followed by another (the condition only gets easier as `k` grows). A maximum past `u32::MAX` is `u32::MAX`.
fn merged_counts(inner: Occurs, outer: Occurs) -> Option<(Occurs, bool)> {
    let (a, b, c, d) = (u64::from(inner.min), inner.max.map(u64::from), u64::from(outer.min), outer.max.map(u64::from));
    if b.is_some_and(|b| b < a || b == 0) || d.is_some_and(|d| d < c || d == 0) {
        return None;
    }
    let max = match (b, d) {
        (Some(b), Some(d)) => Some(u32::try_from(b.saturating_mul(d)).unwrap_or(u32::MAX)),
        _ => None,
    };
    // Whether the ranges for `k` and `k + 1` meet, when there is a `k + 1`.
    let meets = |k: u64| d.is_some_and(|d| k >= d) || b.is_none_or(|b| (k + 1).saturating_mul(a) <= k.saturating_mul(b).saturating_add(1));
    if c == 0 {
        if a <= 1 {
            return Some((Occurs::new(0, max), false));
        }
        return meets(1).then_some((Occurs::new(inner.min, max), true));
    }
    let min = u32::try_from(c.saturating_mul(a)).unwrap_or(u32::MAX);
    meets(c).then_some((Occurs::new(min, max), false))
}

impl Expander {
    /// The particle unrolled, and the number of positions that gives.
    fn expand(&mut self, particle: &Particle, depth: usize) -> Result<(Re, usize), CompileError> {
        self.expand_as(particle, particle.occurs, depth)
    }

    /// The particle unrolled as if it occurred as `occurs` says.
    fn expand_as(&mut self, particle: &Particle, occurs: Occurs, depth: usize) -> Result<(Re, usize), CompileError> {
        if depth > MAX_DEPTH {
            return Err(CompileError::TooDeep);
        }
        // A counted group of one counted particle is one count of that particle where that is exact: `(a{2,3}){0,1000000}` is
        // `(a{2,3000000})?`, one counter instead of a counter for each.
        if let ParticleKind::Sequence(items) | ParticleKind::Choice(items) = &particle.kind
            && let [child] = items.as_slice()
            && occurs != Occurs::ONCE
            && occurs != Occurs::OPTIONAL
            && let Some((merged, optional)) = merged_counts(child.occurs, occurs)
        {
            let (re, size) = self.expand_as(child, merged, depth + 1)?;
            return if optional { occurring(re, size, Occurs::OPTIONAL, self.unroll_up_to) } else { Ok((re, size)) };
        }
        let (inner, size) = match &particle.kind {
            ParticleKind::Term { term, token } => {
                self.leaves.push(Leaf { term: term.clone(), token: *token });
                (Re::Leaf(self.leaves.len() - 1), 1)
            }
            ParticleKind::Sequence(items) => {
                let mut parts = Vec::with_capacity(items.len());
                let mut size = 0usize;
                for item in items {
                    let (re, n) = self.expand(item, depth + 1)?;
                    size = size.checked_add(n).filter(|&n| n <= MAX_POSITIONS).ok_or(CompileError::TooLarge)?;
                    parts.push(re);
                }
                // A sequence of one is that one (so that a count around it meets a count it can merge with).
                (if parts.len() == 1 { parts.pop().unwrap_or(Re::Eps) } else { Re::Seq(parts) }, size)
            }
            ParticleKind::Choice(items) => {
                if items.is_empty() {
                    (Re::Fail, 0)
                } else {
                    let mut parts = Vec::with_capacity(items.len());
                    let mut size = 0usize;
                    for item in items {
                        let (re, n) = self.expand(item, depth + 1)?;
                        size = size.checked_add(n).filter(|&n| n <= MAX_POSITIONS).ok_or(CompileError::TooLarge)?;
                        parts.push(re);
                    }
                    (if parts.len() == 1 { parts.pop().unwrap_or(Re::Eps) } else { Re::Alt(parts) }, size)
                }
            }
        };
        occurring(inner, size, occurs, self.unroll_up_to)
    }
}

/// `re` (which has `size` positions) occurring as `occurs` says: unrolled, or counted when the copies would hold more than
/// `unroll_up_to` positions.
fn occurring(re: Re, size: usize, occurs: Occurs, unroll_up_to: usize) -> Result<(Re, usize), CompileError> {
    let Occurs { min, max } = occurs;
    if let Some(max) = max
        && min > max
    {
        return Err(CompileError::BadOccurs { min, max });
    }
    if max == Some(0) {
        return Ok((Re::Eps, 0));
    }
    // Something without positions is the empty sequence or nothing at all, however often it occurs; something that cannot occur occurs
    // zero times or not at all.
    if size == 0 {
        return Ok((if min > 0 && matches_nothing(&re) { Re::Fail } else { Re::Eps }, 0));
    }
    // The number of copies of the particle that the unrolled expression holds.
    let copies = u64::from(match max {
        Some(n) => n,
        None => min.max(1),
    });
    if (min, max) == (1, Some(1)) {
        return Ok((re, size));
    }
    // A count of a count that may occur at most once each time is one count: `(x{a,b}){c,d}` with `a` at most 1 is `x{a*c, b*d}`,
    // as every number of `x` from `a*c` to `b*d` is some `k` occurrences of `a` to `b` for `k` from `c` to `d`.
    // (Past `u32::MAX` the maximum is `u32::MAX`: no document has that many children.)
    let re = match re {
        Re::Count { body, min: a, max: b } if a <= 1 => {
            let max = match (b, max) {
                (Some(b), Some(d)) => Some(b.saturating_mul(d)),
                _ => None,
            };
            return Ok((Re::Count { body, min: a.saturating_mul(min), max }, size));
        }
        other => other,
    };
    let plain = matches!((min, max), (0, Some(1)) | (0, None) | (1, None));
    if !plain && (size as u64).saturating_mul(copies) > unroll_up_to as u64 {
        return Ok((Re::Count { body: Box::new(re), min, max }, size));
    }
    let total = (size as u64).checked_mul(copies).filter(|&t| t <= MAX_POSITIONS as u64).ok_or(CompileError::TooLarge)?;
    let total = total as usize;
    let repeat = |n: u32, re: &Re| -> Vec<Re> { (0..n).map(|_| copy(re)).collect() };
    let out = match (min, max) {
        (1, Some(1)) => re,
        (0, Some(1)) => Re::Opt(Box::new(re)),
        (0, None) => Re::Star(Box::new(re)),
        (1, None) => Re::Plus(Box::new(re)),
        (m, None) => {
            let mut parts = repeat(m - 1, &re);
            parts.push(Re::Plus(Box::new(re)));
            Re::Seq(parts)
        }
        (m, Some(n)) => {
            let mut parts = repeat(m, &re);
            if n > m {
                parts.push(Re::Tail(repeat(n - m, &re)));
            }
            if parts.len() == 1 { parts.pop().unwrap_or(Re::Eps) } else { Re::Seq(parts) }
        }
    };
    Ok((out, total))
}

/// Whether an expression with no positions has no sequence at all (rather than only the empty one).
fn matches_nothing(re: &Re) -> bool {
    match re {
        Re::Fail => true,
        Re::Seq(items) => items.iter().any(matches_nothing),
        Re::Alt(items) => items.iter().all(matches_nothing),
        Re::Plus(x) => matches_nothing(x),
        Re::Count { body, min, .. } => *min > 0 && matches_nothing(body),
        Re::Eps | Re::Leaf(_) | Re::Star(_) | Re::Opt(_) | Re::Tail(_) => false,
    }
}

/// A copy of an expression (a leaf stays the same leaf: the copies are different positions of it).
fn copy(re: &Re) -> Re {
    match re {
        Re::Eps => Re::Eps,
        Re::Fail => Re::Fail,
        Re::Leaf(i) => Re::Leaf(*i),
        Re::Seq(items) => Re::Seq(items.iter().map(copy).collect()),
        Re::Alt(items) => Re::Alt(items.iter().map(copy).collect()),
        Re::Star(x) => Re::Star(Box::new(copy(x))),
        Re::Plus(x) => Re::Plus(Box::new(copy(x))),
        Re::Opt(x) => Re::Opt(Box::new(copy(x))),
        Re::Tail(items) => Re::Tail(items.iter().map(copy).collect()),
        Re::Count { body, min, max } => Re::Count { body: Box::new(copy(body)), min: *min, max: *max },
    }
}

// --- the position sets -------------------------------------------------------------------------------------------------------

/// What the Glushkov construction needs of an expression: whether it matches the empty sequence, and which positions may come first
/// and last.
#[derive(Default)]
struct Summary {
    nullable: bool,
    first: Vec<u32>,
    last: Vec<u32>,
}

struct Builder {
    follow: Vec<Vec<Edge>>,
    leaf_of: Vec<u32>,
    chain_of: Vec<Vec<u32>>,
    counters: Vec<Counter>,
    /// The counters of the counted particles being built, outermost first.
    active: Vec<u32>,
    work: u64,
}

impl Builder {
    fn spend(&mut self, amount: usize) -> Result<(), CompileError> {
        self.work = self.work.saturating_add(amount as u64);
        if self.work > MAX_WORK { Err(CompileError::TooLarge) } else { Ok(()) }
    }

    /// Every position of `last` may be followed by every position of `first`, at the level of the counted particles being built;
    /// `again` when this starts another occurrence of the innermost of them.
    fn connect(&mut self, last: &[u32], first: &[u32], again: bool) -> Result<(), CompileError> {
        self.spend(last.len().saturating_mul(first.len()))?;
        let level = u16::try_from(self.active.len()).map_err(|_| CompileError::TooLarge)?;
        for &p in last {
            if let Some(list) = self.follow.get_mut(p as usize) {
                list.extend(first.iter().map(|&to| Edge { to, level, again }));
            }
        }
        Ok(())
    }

    fn summarize(&mut self, re: &Re) -> Result<Summary, CompileError> {
        match re {
            Re::Eps => Ok(Summary { nullable: true, ..Summary::default() }),
            Re::Fail => Ok(Summary::default()),
            Re::Leaf(leaf) => {
                let position = u32::try_from(self.leaf_of.len()).map_err(|_| CompileError::TooLarge)?;
                self.leaf_of.push(u32::try_from(*leaf).map_err(|_| CompileError::TooLarge)?);
                self.follow.push(Vec::new());
                self.spend(self.active.len())?;
                self.chain_of.push(self.active.clone());
                Ok(Summary { nullable: false, first: vec![position], last: vec![position] })
            }
            Re::Seq(items) => {
                let mut acc = Summary { nullable: true, ..Summary::default() };
                for item in items {
                    let s = self.summarize(item)?;
                    self.connect(&acc.last, &s.first, false)?;
                    self.spend(s.first.len())?;
                    if acc.nullable {
                        acc.first.extend_from_slice(&s.first);
                    }
                    if s.nullable {
                        self.spend(s.last.len())?;
                        acc.last.extend_from_slice(&s.last);
                    } else {
                        acc.last = s.last;
                    }
                    acc.nullable &= s.nullable;
                }
                Ok(acc)
            }
            Re::Alt(items) => {
                let mut acc = Summary::default();
                for item in items {
                    let s = self.summarize(item)?;
                    acc.nullable |= s.nullable;
                    acc.first.extend_from_slice(&s.first);
                    acc.last.extend_from_slice(&s.last);
                }
                Ok(acc)
            }
            Re::Star(x) | Re::Plus(x) => {
                let mut s = self.summarize(x)?;
                self.connect(&s.last, &s.first, false)?;
                if matches!(re, Re::Star(_)) {
                    s.nullable = true;
                }
                Ok(s)
            }
            Re::Opt(x) => {
                let mut s = self.summarize(x)?;
                s.nullable = true;
                Ok(s)
            }
            Re::Tail(copies) => {
                // From the last copy to the first: tail = (copy tail')?.
                let mut tail = Summary { nullable: true, ..Summary::default() };
                for copy in copies.iter().rev() {
                    let s = self.summarize(copy)?;
                    self.connect(&s.last, &tail.first, false)?;
                    self.spend(s.first.len().saturating_add(s.last.len()))?;
                    let mut first = s.first;
                    if s.nullable {
                        self.spend(tail.first.len())?;
                        first.extend_from_slice(&tail.first);
                    }
                    // `tail` can be empty, so the end may come after the copy or after the rest.
                    let mut last = tail.last;
                    last.extend_from_slice(&s.last);
                    tail = Summary { nullable: true, first, last };
                }
                Ok(tail)
            }
            Re::Count { body, min, max } => {
                let id = u32::try_from(self.counters.len()).map_err(|_| CompileError::TooLarge)?;
                self.counters.push(Counter { min: *min, max: *max });
                self.active.push(id);
                let s = self.summarize(body)?;
                // Another occurrence follows one that ended, while the counter is below its maximum.
                self.connect(&s.last, &s.first, true)?;
                self.active.pop();
                if s.nullable
                    && let Some(counter) = self.counters.get_mut(id as usize)
                {
                    counter.min = counter.min.min(1);
                }
                Ok(Summary { nullable: s.nullable || *min == 0, first: s.first, last: s.last })
            }
        }
    }
}

// --- the automaton -----------------------------------------------------------------------------------------------------------

impl Automaton {
    /// Compile a content model.
    pub fn compile(particle: &Particle) -> Result<Self, CompileError> {
        Self::compile_with(particle, Competition::Forbidden)
    }

    /// Compile a content model in which element and wildcard particles compete as `competition` says.
    pub fn compile_with(particle: &Particle, competition: Competition) -> Result<Self, CompileError> {
        Self::compile_unrolling(particle, competition, UNROLL_UP_TO)
    }

    /// As [`Automaton::compile_with`], unrolling a counted particle only while its copies hold at most `unroll_up_to` positions
    /// (0: every count other than `?`, `*` and `+` is counted). For tests that read the same model both ways.
    #[doc(hidden)]
    pub fn compile_unrolling(particle: &Particle, competition: Competition, unroll_up_to: usize) -> Result<Self, CompileError> {
        let mut expander = Expander { leaves: Vec::new(), unroll_up_to };
        let (re, _) = expander.expand(particle, 0)?;
        let mut builder =
            Builder { follow: Vec::new(), leaf_of: Vec::new(), chain_of: Vec::new(), counters: Vec::new(), active: Vec::new(), work: 0 };
        let whole = builder.summarize(&re)?;
        drop(re);
        let Builder { follow, leaf_of, chain_of, counters, .. } = builder;
        let n = leaf_of.len();

        // Only the positions that can be reached and can lead to the end (the counters left aside) are kept: a step that works is
        // then on the way to a content that is valid.
        let mut reachable = vec![false; n];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for &p in &whole.first {
            if let Some(seen) = reachable.get_mut(p as usize)
                && !*seen
            {
                *seen = true;
                queue.push_back(p);
            }
        }
        while let Some(p) = queue.pop_front() {
            for edge in follow.get(p as usize).map(Vec::as_slice).unwrap_or_default() {
                if let Some(seen) = reachable.get_mut(edge.to as usize)
                    && !*seen
                {
                    *seen = true;
                    queue.push_back(edge.to);
                }
            }
        }
        let mut before: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (p, list) in follow.iter().enumerate() {
            if reachable.get(p).copied().unwrap_or(false) {
                for edge in list {
                    if let Some(back) = before.get_mut(edge.to as usize) {
                        back.push(p as u32);
                    }
                }
            }
        }
        let mut leads_to_end = vec![false; n];
        for &p in &whole.last {
            if reachable.get(p as usize).copied().unwrap_or(false)
                && let Some(seen) = leads_to_end.get_mut(p as usize)
                && !*seen
            {
                *seen = true;
                queue.push_back(p);
            }
        }
        while let Some(q) = queue.pop_front() {
            for &p in before.get(q as usize).map(Vec::as_slice).unwrap_or_default() {
                if let Some(seen) = leads_to_end.get_mut(p as usize)
                    && !*seen
                {
                    *seen = true;
                    queue.push_back(p);
                }
            }
        }
        drop(before);
        let useful: Vec<bool> = (0..n).map(|p| reachable.get(p).copied().unwrap_or(false) && leads_to_end.get(p).copied().unwrap_or(false)).collect();
        let keep = |list: &[Edge]| -> Vec<Edge> {
            let mut out: Vec<Edge> = list.iter().copied().filter(|e| useful.get(e.to as usize).copied().unwrap_or(false)).collect();
            out.sort_unstable();
            out.dedup();
            out
        };
        let mut accepting = vec![false; n];
        for &p in &whole.last {
            if useful.get(p as usize).copied().unwrap_or(false)
                && let Some(flag) = accepting.get_mut(p as usize)
            {
                *flag = true;
            }
        }
        let leaves = expander.leaves;
        let entries: Vec<Edge> = whole.first.iter().map(|&to| Edge { to, level: 0, again: false }).collect();
        let start = Follow::new(keep(&entries), &leaf_of, &leaves);
        let follow: Vec<Follow> = follow
            .iter()
            .enumerate()
            .map(|(p, list)| {
                let items = if useful.get(p).copied().unwrap_or(false) { keep(list) } else { Vec::new() };
                Follow::new(items, &leaf_of, &leaves)
            })
            .collect();
        let counting = Box::new(Counting { chain_of, counters, max_configurations: MAX_CONFIGURATIONS });
        Ok(Self { leaves, leaf_of, counting, start, follow, accepting, nullable: whole.nullable, competition })
    }

    /// The number of positions (occurrences of elements and wildcards once the counts that are unrolled are).
    pub fn position_count(&self) -> usize {
        self.leaf_of.len()
    }

    /// The same automaton, giving its counters up past `configurations` configurations instead of [`MAX_CONFIGURATIONS`]. For tests
    /// of what happens then.
    #[doc(hidden)]
    pub fn giving_up_past(mut self, configurations: usize) -> Self {
        self.counting.max_configurations = configurations;
        self
    }

    /// Whether the model counts the occurrences of some particle rather than unrolling them.
    pub fn has_counters(&self) -> bool {
        !self.counting.counters.is_empty()
    }

    fn leaf(&self, position: u32) -> Option<&Leaf> {
        self.leaf_of.get(position as usize).and_then(|&leaf| self.leaves.get(leaf as usize))
    }

    /// The term and token of a position.
    pub fn symbol(&self, position: u32) -> Option<Symbol<'_>> {
        self.leaf(position).map(|leaf| Symbol { term: &leaf.term, token: leaf.token })
    }

    /// Whether no content at all is valid.
    pub fn matches_nothing(&self) -> bool {
        !self.nullable && self.start.items.is_empty()
    }

    /// Where reading the children starts.
    pub fn start(&self) -> State {
        State { at_start: true, configs: Vec::new(), particles: 0, loose: false }
    }

    /// The counter of the counted particle at `index` of the chain of position `at`.
    fn counter_at(&self, at: u32, index: usize) -> Option<&Counter> {
        let k = *self.counting.chain_of.get(at as usize)?.get(index)?;
        self.counting.counters.get(k as usize)
    }

    /// Whether a configuration is at the end of a complete content: at a position that may come last, with every counted particle it
    /// is in able to be at its minimum.
    fn config_accepts(&self, config: &Config) -> bool {
        self.accepting.get(config.at as usize).copied().unwrap_or(false) && self.counts_reach_min(config, 0)
    }

    /// Whether the counters of `config` from `level` on can be at their minimum (so the particles they count may be left): the
    /// highest value of each range reaches it.
    fn counts_reach_min(&self, config: &Config, level: usize) -> bool {
        config.counts.iter().enumerate().skip(level).all(|(i, &(_, hi))| self.counter_at(config.at, i).is_some_and(|c| hi >= c.min))
    }

    /// Whether the children read so far are a complete content.
    pub fn is_accepting(&self, state: &State) -> bool {
        if state.at_start { self.nullable } else { state.configs.iter().any(|c| self.config_accepts(c)) }
    }

    /// Where `edge` leads from `from` (`None`: the start), or `None` when the counters do not let it be taken. Each range is taken
    /// as far as the edge allows: the counters it leaves must reach their minimum, and the one it starts another occurrence of is
    /// kept below its maximum and moved up by one. `loose`: the counters are left aside.
    fn take(&self, from: Option<&Config>, edge: &Edge, loose: bool) -> Option<Config> {
        if loose {
            return Some(Config { at: edge.to, counts: Vec::new() });
        }
        let chain_to = self.counting.chain_of.get(edge.to as usize)?;
        let level = edge.level as usize;
        let mut counts: Vec<(u32, u32)> = match from {
            None => Vec::new(),
            Some(config) => {
                if !self.counts_reach_min(config, level) {
                    return None;
                }
                let mut kept = config.counts.get(..level)?.to_vec();
                if edge.again {
                    let i = level.checked_sub(1)?;
                    let counter = self.counter_at(config.at, i)?;
                    let (lo, hi) = kept.get_mut(i)?;
                    let below = match counter.max {
                        Some(max) => (*hi).min(max.checked_sub(1)?),
                        None => *hi,
                    };
                    if *lo > below {
                        return None;
                    }
                    let cap = counter.cap();
                    (*lo, *hi) = (lo.saturating_add(1).min(cap), below.saturating_add(1).min(cap));
                }
                kept
            }
        };
        if chain_to.len() < counts.len() {
            return None;
        }
        counts.resize(chain_to.len(), (1, 1));
        Some(Config { at: edge.to, counts })
    }

    /// The configurations of a state with their follow lists (the start has one, of no configuration).
    fn sources<'s>(&'s self, state: &'s State) -> Vec<(Option<&'s Config>, &'s Follow)> {
        if state.at_start {
            vec![(None, &self.start)]
        } else {
            state.configs.iter().filter_map(|c| Some((Some(c), self.follow.get(c.at as usize)?))).collect()
        }
    }

    /// Whether a step from `state` is to leave its counters aside: they are already, or the step would look at too many edges.
    fn steps_loose(&self, state: &State) -> bool {
        if state.loose || !self.has_counters() {
            return state.loose;
        }
        let work: usize = self.sources(state).iter().map(|(_, f)| f.items.len()).fold(0, usize::saturating_add);
        work > MAX_STEP_WORK
    }

    /// The configurations that may come next, in order (by position first).
    fn successors(&self, state: &State) -> Vec<Config> {
        let loose = self.steps_loose(state);
        let mut out: Vec<Config> = Vec::new();
        for (from, follow) in self.sources(state) {
            out.extend(follow.items.iter().filter_map(|edge| self.take(from, edge, loose)));
        }
        merge_ranges(&mut out);
        out
    }

    /// The state of a set of configurations: their ranges merged where that is exact, and the counters given up past
    /// [`MAX_CONFIGURATIONS`].
    fn state_of(&self, mut configs: Vec<Config>, mut loose: bool) -> State {
        merge_ranges(&mut configs);
        if !loose && configs.len() > self.counting.max_configurations {
            loose = true;
            for config in &mut configs {
                config.counts.clear();
            }
            merge_ranges(&mut configs);
        }
        let mut particles: Vec<u32> = configs.iter().filter_map(|c| self.leaf_of.get(c.at as usize).copied()).collect();
        particles.sort_unstable();
        particles.dedup();
        State { at_start: false, configs, particles: particles.len(), loose }
    }

    /// Read a child element called `name`: where that gets to and which particle took it, or `None` when it cannot come here.
    pub fn step(&self, state: &State, name: &Name) -> Option<Step> {
        let loose = self.steps_loose(state);
        let mut next: Vec<Config> = Vec::new();
        for (from, follow) in self.sources(state) {
            follow.matching(self, name, |edge| {
                if let Some(config) = self.take(from, edge, loose) {
                    next.push(config);
                }
            });
        }
        if self.competition == Competition::ElementWins
            && next.iter().any(|c| self.leaf(c.at).is_some_and(|leaf| matches!(leaf.term, Term::Element(_))))
        {
            next.retain(|c| self.leaf(c.at).is_some_and(|leaf| matches!(leaf.term, Term::Element(_))));
        }
        let state = self.state_of(next, loose);
        let token = self.leaf(state.configs.first()?.at)?.token;
        Some(Step { state, token })
    }

    /// What may come next. `mandatory` is set for what the content cannot be finished without (every way on passes through it); it is
    /// worked out where there are few things to choose from (at most 32 different ones), and is false otherwise. (With counters it
    /// is worked out on the positions alone, so it can be false for what is mandatory, never true for what is not.)
    pub fn expected(&self, state: &State) -> Vec<Expected<'_>> {
        let mut candidates: Vec<u32> = self.successors(state).iter().map(|c| c.at).collect();
        candidates.sort_unstable();
        candidates.dedup();
        let mut distinct: Vec<(&Term, usize)> = Vec::new();
        for &p in &candidates {
            if let Some(leaf) = self.leaf(p)
                && !distinct.iter().any(|(term, _)| **term == leaf.term)
            {
                distinct.push((&leaf.term, leaf.token));
            }
        }
        let decide = !self.is_accepting(state) && distinct.len() <= MANDATORY_CANDIDATES;
        distinct.into_iter().map(|(term, token)| Expected { term, token, mandatory: decide && !self.can_finish_without(&candidates, term) }).collect()
    }

    /// Whether the content can be finished from `from` without passing through a position of `avoid` (the counters left aside).
    fn can_finish_without(&self, from: &[u32], avoid: &Term) -> bool {
        let mut seen = vec![false; self.position_count()];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for &p in from {
            if self.leaf(p).is_some_and(|leaf| leaf.term != *avoid)
                && let Some(flag) = seen.get_mut(p as usize)
            {
                *flag = true;
                queue.push_back(p);
            }
        }
        while let Some(p) = queue.pop_front() {
            if self.accepting.get(p as usize).copied().unwrap_or(false) {
                return true;
            }
            for edge in self.follow.get(p as usize).map(|f| f.items.as_slice()).unwrap_or_default() {
                if self.leaf(edge.to).is_some_and(|leaf| leaf.term != *avoid)
                    && let Some(flag) = seen.get_mut(edge.to as usize)
                    && !*flag
                {
                    *flag = true;
                    queue.push_back(edge.to);
                }
            }
        }
        false
    }

    /// The shortest content that finishes what was read: empty when it is complete already, `None` when nothing finishes it (or when
    /// finding it takes more than [`MAX_SEARCH`] configurations, as a minimum count of a million would).
    pub fn shortest_completion(&self, state: &State) -> Option<Vec<Symbol<'_>>> {
        if self.is_accepting(state) {
            return Some(Vec::new());
        }
        if !self.has_counters() || state.loose {
            return self.shortest_by_positions(state);
        }
        // Breadth first over configurations: each node is a configuration and the node it was reached from.
        let mut nodes: Vec<(Config, Option<usize>)> = Vec::new();
        let mut seen: HashSet<Config> = HashSet::new();
        for config in self.successors(state) {
            if seen.insert(config.clone()) {
                nodes.push((config, None));
            }
        }
        let mut next = 0usize;
        while let Some((config, _)) = nodes.get(next) {
            if self.config_accepts(config) {
                let mut path = Vec::new();
                let mut at = Some(next);
                while let Some(i) = at {
                    let (c, before) = nodes.get(i)?;
                    path.push(c.at);
                    at = *before;
                }
                path.reverse();
                return path.into_iter().map(|p| self.symbol(p)).collect();
            }
            let config = config.clone();
            for edge in self.follow.get(config.at as usize).map(|f| f.items.as_slice()).unwrap_or_default() {
                if let Some(after) = self.take(Some(&config), edge, false)
                    && !seen.contains(&after)
                {
                    if nodes.len() >= MAX_SEARCH {
                        return None;
                    }
                    seen.insert(after.clone());
                    nodes.push((after, Some(next)));
                }
            }
            next += 1;
        }
        None
    }

    /// [`Automaton::shortest_completion`] of a model without counters, where a configuration is its position: breadth first over
    /// the positions.
    fn shortest_by_positions(&self, state: &State) -> Option<Vec<Symbol<'_>>> {
        let n = self.position_count();
        let mut came_from: Vec<Option<u32>> = vec![None; n];
        let mut seen = vec![false; n];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for config in self.successors(state) {
            if let Some(flag) = seen.get_mut(config.at as usize)
                && !*flag
            {
                *flag = true;
                queue.push_back(config.at);
            }
        }
        while let Some(p) = queue.pop_front() {
            if self.accepting.get(p as usize).copied().unwrap_or(false) {
                let mut path = vec![p];
                let mut at = p;
                while let Some(Some(before)) = came_from.get(at as usize) {
                    path.push(*before);
                    at = *before;
                }
                path.reverse();
                return path.into_iter().map(|p| self.symbol(p)).collect();
            }
            for edge in self.follow.get(p as usize).map(|f| f.items.as_slice()).unwrap_or_default() {
                if let Some(flag) = seen.get_mut(edge.to as usize)
                    && !*flag
                {
                    *flag = true;
                    if let Some(slot) = came_from.get_mut(edge.to as usize) {
                        *slot = Some(p);
                    }
                    queue.push_back(edge.to);
                }
            }
        }
        None
    }

    /// Whether the model is deterministic: whatever has been read, an element can be taken by at most one particle ("Unique Particle
    /// Attribution" in XML Schema; the same rule of XML 1.0 for content models). The first two particles that compete are the error.
    /// Two copies of one counted particle do not compete: whichever takes the element, the particle is the same (XML Schema 1.0
    /// §3.8.6 cos-nonambig and 1.1 §3.8.6.4 ask that the *particle* be determined, so `(a{1,2}, b?){2}` is deterministic). Two
    /// edges whose counters cannot let both be taken do not compete either: leaving a counted particle that occurs exactly `n` times
    /// and starting another occurrence of it.
    pub fn check_deterministic(&self) -> Result<(), Ambiguity> {
        if let Some(ambiguity) = self.ambiguity_in(None, &self.start.items) {
            return Err(ambiguity);
        }
        for (p, follow) in self.follow.iter().enumerate() {
            if let Some(ambiguity) = self.ambiguity_in(u32::try_from(p).ok(), &follow.items) {
                return Err(ambiguity);
            }
        }
        Ok(())
    }

    /// What an edge from a position asks of the counter at `index` of the position's chain: `Some(true)` that it reached its minimum
    /// (it is left), `Some(false)` that it is below its maximum (another occurrence starts), `None` nothing.
    fn asks(edge: &Edge, index: usize) -> Option<bool> {
        let level = edge.level as usize;
        if index >= level {
            Some(true)
        } else if edge.again && index + 1 == level {
            Some(false)
        } else {
            None
        }
    }

    /// Whether two edges from `from` can both be taken from some configuration.
    fn compatible(&self, from: Option<u32>, a: &Edge, b: &Edge) -> bool {
        let Some(chain) = from.and_then(|p| self.counting.chain_of.get(p as usize)) else { return true };
        chain.iter().enumerate().all(|(i, &k)| {
            let Some(counter) = self.counting.counters.get(k as usize) else { return true };
            let fixed = counter.max.is_some_and(|max| max <= counter.min);
            !(fixed && matches!((Self::asks(a, i), Self::asks(b, i)), (Some(true), Some(false)) | (Some(false), Some(true))))
        })
    }

    fn ambiguity_in(&self, from: Option<u32>, items: &[Edge]) -> Option<Ambiguity> {
        let ambiguity = |a: u32, b: u32| {
            let (a, b) = (a.min(b), a.max(b));
            let first = self.leaf(a)?;
            Some(Ambiguity { first: first.token, second: self.leaf(b)?.token, term: first.term.clone() })
        };
        let particle = |p: u32| self.leaf_of.get(p as usize).copied();
        // The edges that differ in particle or in what they ask of the counters: the copies of a particle are one.
        let mut kinds: Vec<(Option<u32>, u16, bool, Edge)> = Vec::new();
        let mut seen: HashSet<(Option<u32>, u16, bool)> = HashSet::new();
        for edge in items {
            if seen.insert((particle(edge.to), edge.level, edge.again)) {
                kinds.push((particle(edge.to), edge.level, edge.again, *edge));
            }
        }
        let mut by_name: HashMap<&Name, Vec<&Edge>> = HashMap::new();
        let mut wildcards: Vec<&Edge> = Vec::new();
        for (_, _, _, edge) in &kinds {
            match &self.leaf(edge.to)?.term {
                Term::Element(name) => by_name.entry(name).or_default().push(edge),
                Term::Wildcard(_) => wildcards.push(edge),
            }
        }
        let competes = |a: &Edge, b: &Edge| particle(a.to) != particle(b.to) && self.compatible(from, a, b);
        let mut groups: Vec<&Vec<&Edge>> = by_name.values().collect();
        groups.sort_unstable_by_key(|group| group.first().map(|e| e.to));
        for group in groups {
            for (i, a) in group.iter().enumerate() {
                if let Some(b) = group.iter().skip(i + 1).find(|b| competes(a, b)) {
                    return ambiguity(a.to, b.to);
                }
            }
        }
        let element_wins = self.competition == Competition::ElementWins;
        for w in &wildcards {
            let term = &self.leaf(w.to)?.term;
            for (_, _, _, other) in &kinds {
                if competes(w, other)
                    && self.leaf(other.to).is_some_and(|o| term.overlaps(&o.term) && !(element_wins && matches!(o.term, Term::Element(_))))
                {
                    return ambiguity(w.to, other.to);
                }
            }
        }
        None
    }
}

/// Sort the configurations, drop the repeated ones and merge those that differ in one range only, where the two ranges overlap or
/// meet: the merged configuration stands for exactly what the two did. A few rounds, one per counter level each.
fn merge_ranges(configs: &mut Vec<Config>) {
    configs.sort_unstable();
    configs.dedup();
    let width = configs.iter().map(|c| c.counts.len()).max().unwrap_or(0);
    for _round in 0..4 {
        let mut changed = false;
        for j in 0..width {
            // Sorted by everything but range `j`, then by range `j`: what can merge along `j` is then side by side.
            configs.sort_unstable_by(|x, y| {
                x.at.cmp(&y.at)
                    .then(x.counts.len().cmp(&y.counts.len()))
                    .then_with(|| {
                        fn others(c: &Config, j: usize) -> impl Iterator<Item = (u32, u32)> + '_ {
                            c.counts.iter().enumerate().filter(move |(i, _)| *i != j).map(|(_, r)| *r)
                        }
                        others(x, j).cmp(others(y, j))
                    })
                    .then(x.counts.get(j).cmp(&y.counts.get(j)))
            });
            let mut out: Vec<Config> = Vec::with_capacity(configs.len());
            for config in configs.drain(..) {
                if let Some(last) = out.last_mut()
                    && last.at == config.at
                    && last.counts.len() == config.counts.len()
                    && last.counts.iter().zip(&config.counts).enumerate().all(|(i, (x, y))| i == j || x == y)
                    && let (Some(&(_, hi)), Some(&(lo2, hi2))) = (last.counts.get(j), config.counts.get(j))
                    && lo2 <= hi.saturating_add(1)
                {
                    if let Some(range) = last.counts.get_mut(j) {
                        range.1 = hi.max(hi2);
                    }
                    changed = true;
                    continue;
                }
                out.push(config);
            }
            *configs = out;
        }
        if !changed {
            break;
        }
    }
    configs.sort_unstable();
    configs.dedup();
}

impl Follow {
    fn new(items: Vec<Edge>, leaf_of: &[u32], leaves: &[Leaf]) -> Self {
        let term_of = |p: u32| leaf_of.get(p as usize).and_then(|&l| leaves.get(l as usize)).map(|leaf| &leaf.term);
        let index = (items.len() > INDEX_FROM).then(|| {
            let mut by_local: HashMap<String, Vec<u32>> = HashMap::new();
            let mut wildcards = Vec::new();
            for (i, edge) in items.iter().enumerate() {
                let Ok(i) = u32::try_from(i) else { break };
                match term_of(edge.to) {
                    Some(Term::Element(name)) => by_local.entry(name.local.clone()).or_default().push(i),
                    Some(Term::Wildcard(_)) => wildcards.push(i),
                    None => {}
                }
            }
            Index { by_local, wildcards }
        });
        Self { items, index }
    }

    /// Call `found` with the edges of this list to positions that take an element called `name`.
    fn matching(&self, automaton: &Automaton, name: &Name, mut found: impl FnMut(&Edge)) {
        let takes = |edge: &Edge| automaton.leaf(edge.to).is_some_and(|leaf| leaf.term.matches(name));
        match &self.index {
            Some(index) => {
                let named = index.by_local.get(name.local.as_str()).map(Vec::as_slice).unwrap_or_default();
                for &i in named.iter().chain(&index.wildcards) {
                    if let Some(edge) = self.items.get(i as usize)
                        && takes(edge)
                    {
                        found(edge);
                    }
                }
            }
            None => self.items.iter().filter(|e| takes(e)).for_each(found),
        }
    }
}
