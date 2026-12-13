//! XSD 1.1: the XPath expressions of a schema (`xs:assert`, the `assertion` facet, `xs:alternative`) and the trees they are evaluated
//! on.
//!
//! This crate has no XPath engine (it is below `xmlcraft-query` in the layering). The engine comes from above, as an [`XPathHost`]: the
//! schema is assembled with it ([`crate::assemble_with`]), which checks every expression for static errors, and the validator asks it
//! to evaluate them. A schema assembled without one keeps its expressions; a validator then says that what they decide was not checked,
//! never that it is valid.

use std::cell::Cell;
use std::fmt::Debug;

pub use xmlcraft_datatypes::{AssertionHost, Truth, TypedAtomic, XPathExpression, XPathKind};

use crate::model::QName;

/// The typed value of a node of a [`Tree`] (XDM `dm:typed-value`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// Not validated, or mixed content: its string value as `xs:untypedAtomic`.
    Untyped,
    /// A simple type's value (empty for an empty or nilled element).
    Atomics(Vec<TypedAtomic>),
    /// An element with element-only content: it has no typed value (atomizing it is an error).
    Absent,
}

/// An attribute of an element of a [`Tree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeAttribute {
    pub name: QName,
    /// The prefix it was written with (none for no prefix).
    pub prefix: Option<String>,
    pub value: String,
    pub typed: Typed,
}

/// A node of a [`Tree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeNode {
    Element {
        name: QName,
        prefix: Option<String>,
        attributes: Vec<TreeAttribute>,
        /// The namespace declarations of the element: `(prefix, namespace)`, none for the default namespace. The root element of a
        /// tree has all those in scope at it.
        namespaces: Vec<(Option<String>, String)>,
        typed: Typed,
        /// The nodes in it, as indexes into [`Tree::nodes`].
        children: Vec<usize>,
    },
    Text(String),
}

/// An element and what is in it, for an XPath evaluation: elements, attributes and text (no comments or processing instructions:
/// the `comments-and-PIs-excluded` behaviour of XSD 1.1). The first node is the element; it has no parent, so nothing outside it can
/// be reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub nodes: Vec<TreeNode>,
}

/// An XPath engine for the expressions of a schema. It must not reach files, the network or the environment, must bound the time and
/// memory one evaluation takes (a run over its budget is [`Truth::NotChecked`]) and must not panic.
pub trait XPathHost: AssertionHost + Send + Sync + Debug {
    /// Compile `expression` (with its kind's variables): `Err` with the reason for a static error, which is a mistake of the schema.
    fn compile(&self, expression: &XPathExpression) -> Result<(), String>;

    /// The effective boolean value of `expression` ([`XPathKind::Assert`] or [`XPathKind::Alternative`]) with the root element of
    /// `tree` as the context item and, for an assertion, `$value` bound to `value`. A dynamic error is [`Truth::False`].
    fn evaluate(&self, expression: &XPathExpression, tree: &Tree, value: &[TypedAtomic]) -> Truth;
}

/// The most instructions the expressions of one validation run take together.
pub const MAX_STEPS_PER_RUN: u64 = 100_000_000;
/// The most time the expressions of one validation run take together, in nanoseconds.
pub const MAX_NANOS_PER_RUN: u64 = 20_000_000_000;

thread_local! {
    /// What the run on this thread has spent: instructions and nanoseconds. `None` outside a run.
    static SPENT: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

/// A validation run on this thread, from [`begin_run`] until it is dropped.
#[must_use = "the run ends when the guard is dropped"]
#[derive(Debug)]
pub struct Run {
    previous: Option<(u64, u64)>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let previous = self.previous;
        let _ = SPENT.try_with(|s| s.set(previous));
    }
}

/// Start a validation run. Each evaluation has its host's own budget, but a schema can have it run for every one of very many
/// elements: the host also counts what the evaluations of the run take together ([`charge_run`]) and stops running them once that
/// is used up ([`run_is_spent`]).
pub fn begin_run() -> Run {
    Run { previous: SPENT.try_with(|s| s.replace(Some((0, 0)))).ok().flatten() }
}

/// Add what an evaluation took to the run, if one is on.
pub fn charge_run(steps: u64, nanos: u64) {
    let _ = SPENT.try_with(|s| {
        if let Some((so_far, time)) = s.get() {
            s.set(Some((so_far.saturating_add(steps), time.saturating_add(nanos))));
        }
    });
}

/// Whether the run has used up its budget.
pub fn run_is_spent() -> bool {
    SPENT.try_with(Cell::get).ok().flatten().is_some_and(|(steps, nanos)| steps > MAX_STEPS_PER_RUN || nanos > MAX_NANOS_PER_RUN)
}

static DEFAULT_HOST: std::sync::OnceLock<std::sync::Arc<dyn XPathHost>> = std::sync::OnceLock::new();

/// Make `host` the engine [`crate::assemble`] gives every schema it assembles (once per process; the first one stays). The layers
/// above this crate that have an engine install it (`xmlcraft-engine`, the command-line tools); `false` when one was installed
/// already.
pub fn install_default_host(host: std::sync::Arc<dyn XPathHost>) -> bool {
    DEFAULT_HOST.set(host).is_ok()
}

/// The engine installed with [`install_default_host`], if any.
pub fn default_host() -> Option<std::sync::Arc<dyn XPathHost>> {
    DEFAULT_HOST.get().cloned()
}
