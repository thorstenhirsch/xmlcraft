//! The XPath engine for the expressions of an XML Schema 1.1 schema: `xs:assert`, the `assertion` facet and `xs:alternative`
//! ([`xmlcraft_xsd::xdm::XPathHost`]).
//!
//! The expressions come from a schema, which is untrusted, and run while a document is validated (also as it is typed), so a run is
//! fenced in:
//! - **Nothing outside the tree.** The dynamic context has no documents, collections or environment variables and no base URI, so
//!   `fn:doc`, `fn:doc-available`, `fn:collection` and `fn:uri-collection` find nothing (FODC0002, a dynamic error: the assertion is
//!   false), `fn:environment-variable` gives the empty sequence and `fn:available-environment-variables` none. The dynamic context
//!   has no text resources either, so `fn:unparsed-text`, `fn:unparsed-text-lines` and `fn:json-doc` read nothing (FOUT1170) and
//!   `fn:unparsed-text-available` is false. `fn:transform` is refused (FOXT0001, so the assertion is false). The engine has no
//!   `fn:load-xquery-module`, and XPath imports no modules: a call is a static error (XPST0017).
//!   The tree is built from the element alone and has no parent.
//! - **Bounded.** Every instruction counts against a step budget ([`SchemaXPathLimits::max_steps`]), natively also against a clock;
//!   the frames of recursive inline functions are bounded by the engine (patch 6 of the vendored interpreter); a string, a sequence or
//!   an integer that one operation would build past [`SchemaXPathLimits`] is refused before it is built (`xee_interpreter::limits`,
//!   patch 12). A run stopped by a budget or a limit is [`Truth::NotChecked`], never true or false.
//!   The evaluations of one validation also share a budget ([`xmlcraft_xsd::xdm::begin_run`]), because a schema can have an
//!   expression run for every one of very many elements; past it they are not checked.
//! - **Never a panic.** A run that panics anyway is caught (where unwinding exists) and is [`Truth::NotChecked`].
//!
//! **Typed values.** The nodes of the tree are atomized to their typed values, as XSD 1.1 asks (Part 1 §3.13.4.1): the validator gives
//! them ([`Typed`]) and they are installed for the run (`xee_interpreter::typed`, patch 13). The type annotations themselves are not
//! known to the engine: `instance of element(*, xs:integer)` and `element(*, my:type)` tests do not see them.
//!
//! **No document node.** The tree has none, so a leading `/` or `//` is the dynamic error XPDY0050 (the engine raises it while typed
//! values are installed, patch 13). An explicit call `root(…)` or `fn:root(…)` still gives the root element: before it is compiled,
//! the expression's calls are rewritten to `((…)/ancestor-or-self::node()[last()])`, which is the same ([`rewrite_root_calls`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use xee_interpreter::atomic::Atomic;
use xee_interpreter::error::Error as EngineError;
use xee_interpreter::interpreter::hook::{At, Hook};
use xee_interpreter::limits::Limits as EngineLimits;
use xee_interpreter::sequence::{Item, Sequence};
use xee_interpreter::typed::TypedValue;
use xee_xpath::context::StaticContextBuilder;
use xee_xpath::query::SequenceQuery;
use xee_xpath::{Documents, Queries, Query};
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::xdm::{AssertionHost, Tree, TreeNode, Truth, Typed, TypedAtomic, XPathExpression, XPathHost, XPathKind};
use xot::Xot;
use xot::xmlname::OwnedName;

use crate::profile::clock::{Clock, TIMED};

/// What one evaluation may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaXPathLimits {
    /// The most instructions one evaluation runs.
    pub max_steps: u64,
    /// The most time one evaluation takes, in milliseconds (not checked on the web, which has no clock).
    pub max_millis: u64,
    /// The most bytes of one string a run builds.
    pub max_string_bytes: usize,
    /// The most items of one sequence (or members of one array) a run builds.
    pub max_items: usize,
    /// The most bits of one integer a run computes.
    pub max_integer_bits: usize,
}

impl Default for SchemaXPathLimits {
    fn default() -> Self {
        Self { max_steps: 2_000_000, max_millis: 2_000, max_string_bytes: 8 << 20, max_items: 1_000_000, max_integer_bits: 1 << 16 }
    }
}

/// The XPath engine of `xmlcraft-query` for the expressions of a schema.
#[derive(Clone, Copy, Debug, Default)]
pub struct SchemaXPath {
    pub limits: SchemaXPathLimits,
}

/// How often (in instructions) the clock is read.
const CLOCK_EVERY: u64 = 1024;

/// How many compiled expressions a thread keeps.
const CACHED: usize = 4096;

thread_local! {
    static COMPILED: RefCell<HashMap<XPathExpression, Rc<SequenceQuery>>> = RefCell::new(HashMap::new());
}

/// The name `$value` is bound to.
fn value_name() -> OwnedName {
    OwnedName::new("value".to_owned(), String::new(), String::new())
}

fn compile_uncached(expression: &XPathExpression) -> Result<SequenceQuery, String> {
    let mut builder = StaticContextBuilder::default();
    for (prefix, uri) in &expression.namespaces {
        if !prefix.is_empty() {
            builder.add_namespace(prefix, uri);
        }
    }
    if let Some(ns) = &expression.default_element_namespace {
        builder.default_element_namespace(ns);
    }
    if expression.kind != XPathKind::Alternative {
        builder.variable_names([value_name()]);
    }
    let queries = Queries::new(builder);
    let test = rewrite_root_calls(&expression.test, 0);
    // (On a stack sized for the expression: schema files are untrusted and validation runs on a worker thread, #220.)
    crate::stack::for_expression(&test, || queries.sequence(&test)).map_err(|e| crate::error_of(crate::Phase::Compile, &e).to_string())
}

/// Calls of `fn:root` nest at most this deep for [`rewrite_root_calls`]; deeper ones are left as they are.
const MOST_NESTED_ROOT_CALLS: usize = 16;

/// `test` with each call `root(A)` / `fn:root(A)` (one argument or none) replaced by `((A)/ancestor-or-self::node()[last()])` (or
/// `(ancestor-or-self::node()[last()])` for none), the root of `A` reached along the ancestor axis. String literals and comments are
/// skipped; anything the scanner does not understand is left as it is (the compiler then judges it).
pub(crate) fn rewrite_root_calls(test: &str, depth: usize) -> String {
    // Every bracket is matched in one pass, so that many unclosed calls do not each search to the end of the text.
    let closing = closing_parens(test);
    let mut out = String::with_capacity(test.len());
    let mut i = 0usize;
    let mut previous: Option<char> = None;
    while let Some(c) = test.get(i..).and_then(|rest| rest.chars().next()) {
        if c == '"' || c == '\'' {
            let end = skip_string(test, i);
            out.push_str(test.get(i..end).unwrap_or_default());
            i = end;
            previous = Some(c);
            continue;
        }
        if test.get(i..).is_some_and(|rest| rest.starts_with("(:")) {
            let end = skip_comment(test, i);
            out.push_str(test.get(i..end).unwrap_or_default());
            i = end;
            continue;
        }
        if is_name_start(c) && !previous.is_some_and(|p| is_name_char(p) || p == '$' || p == '}' || p == '@') {
            let mut end = i;
            while let Some(n) = test.get(end..).and_then(|rest| rest.chars().next()) {
                if is_name_char(n) || (n == ':' && test.get(end.saturating_add(1)..).and_then(|r| r.chars().next()).is_some_and(is_name_start)) {
                    end = end.saturating_add(n.len_utf8());
                } else {
                    break;
                }
            }
            let name = test.get(i..end).unwrap_or_default();
            if (name == "root" || name == "fn:root")
                && depth < MOST_NESTED_ROOT_CALLS
                && let Some(open) = next_significant(test, end).filter(|&o| test.get(o..).is_some_and(|r| r.starts_with('(')))
                && let Some(&(close, single)) = closing.get(&open)
                && single
            {
                let argument = test.get(open.saturating_add(1)..close).unwrap_or_default();
                let argument = rewrite_root_calls(argument, depth.saturating_add(1));
                if argument.trim().is_empty() || (argument.trim().starts_with("(:") && argument.trim().ends_with(":)")) {
                    out.push_str("(ancestor-or-self::node()[last()])");
                } else {
                    out.push_str("((");
                    out.push_str(&argument);
                    out.push_str(")/ancestor-or-self::node()[last()])");
                }
                i = close.saturating_add(1);
                previous = Some(')');
                continue;
            }
            out.push_str(name);
            i = end;
            previous = name.chars().last();
            continue;
        }
        out.push(c);
        i = i.saturating_add(c.len_utf8());
        previous = Some(c);
    }
    out
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '.'
}

/// The end of the string literal that starts at `at` (a doubled delimiter is part of it); the end of `text` when it is not closed.
fn skip_string(text: &str, at: usize) -> usize {
    let Some(delimiter) = text.get(at..).and_then(|r| r.chars().next()) else { return text.len() };
    let mut i = at.saturating_add(delimiter.len_utf8());
    while let Some(c) = text.get(i..).and_then(|r| r.chars().next()) {
        i = i.saturating_add(c.len_utf8());
        if c == delimiter {
            if text.get(i..).is_some_and(|r| r.starts_with(delimiter)) {
                i = i.saturating_add(delimiter.len_utf8());
                continue;
            }
            return i;
        }
    }
    text.len()
}

/// The end of the (nested) comment that starts at `at`; the end of `text` when it is not closed.
fn skip_comment(text: &str, at: usize) -> usize {
    let mut depth = 0usize;
    let mut i = at;
    while let Some(rest) = text.get(i..) {
        if rest.starts_with("(:") {
            depth = depth.saturating_add(1);
            i = i.saturating_add(2);
        } else if rest.starts_with(":)") {
            depth = depth.saturating_sub(1);
            i = i.saturating_add(2);
            if depth == 0 {
                return i;
            }
        } else if let Some(c) = rest.chars().next() {
            i = i.saturating_add(c.len_utf8());
        } else {
            break;
        }
    }
    text.len()
}

/// The position of the first character from `at` on that is neither white space nor in a comment.
fn next_significant(text: &str, at: usize) -> Option<usize> {
    let mut i = at;
    loop {
        let rest = text.get(i..)?;
        if rest.starts_with("(:") {
            i = skip_comment(text, i);
            continue;
        }
        let c = rest.chars().next()?;
        if !c.is_whitespace() {
            return Some(i);
        }
        i = i.saturating_add(c.len_utf8());
    }
}

/// For each `(` of `test` that is closed: the position of its `)`, and whether what is between is at most one argument (no comma
/// outside brackets). One pass; string literals and comments are skipped. A bracket closed by another kind closes nothing.
fn closing_parens(test: &str) -> HashMap<usize, (usize, bool)> {
    let mut closing = HashMap::new();
    // The open brackets: their position, their character and whether no comma has been seen directly in them.
    let mut open: Vec<(usize, char, bool)> = Vec::new();
    let mut i = 0usize;
    while let Some(c) = test.get(i..).and_then(|r| r.chars().next()) {
        if c == '"' || c == '\'' {
            i = skip_string(test, i);
            continue;
        }
        if test.get(i..).is_some_and(|r| r.starts_with("(:")) {
            i = skip_comment(test, i);
            continue;
        }
        match c {
            '(' | '[' | '{' => open.push((i, c, true)),
            ')' | ']' | '}' => {
                if let Some((at, bracket, single)) = open.pop()
                    && bracket == '('
                    && c == ')'
                {
                    closing.insert(at, (i, single));
                }
            }
            ',' => {
                if let Some(last) = open.last_mut() {
                    last.2 = false;
                }
            }
            _ => {}
        }
        i = i.saturating_add(c.len_utf8());
    }
    closing
}

fn compiled(expression: &XPathExpression) -> Result<Rc<SequenceQuery>, String> {
    let cached = COMPILED.try_with(|c| c.try_borrow().ok().and_then(|c| c.get(expression).cloned())).ok().flatten();
    if let Some(query) = cached {
        return Ok(query);
    }
    let query = Rc::new(compile_uncached(expression)?);
    let _ = COMPILED.try_with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            if c.len() >= CACHED {
                c.clear();
            }
            c.insert(expression.clone(), query.clone());
        }
    });
    Ok(query)
}

/// The step budget and the clock.
struct Budget {
    steps: u64,
    max_steps: u64,
    clock: Clock,
    max_nanos: u64,
    over: bool,
}

impl Hook for Budget {
    fn before(&mut self, _at: &At<'_, '_>) -> xee_interpreter::error::Result<()> {
        self.steps = self.steps.saturating_add(1);
        let late = TIMED && self.steps.is_multiple_of(CLOCK_EVERY) && self.clock.nanos() > self.max_nanos;
        if self.steps > self.max_steps || late {
            self.over = true;
            return Err(EngineError::XPDY0130);
        }
        Ok(())
    }
}

/// An atomic value of the engine for a typed value of the validator (as `xs:untypedAtomic` if the engine does not take it).
fn atomic(value: &TypedAtomic) -> Atomic {
    xee_interpreter::typed::atomic_from_lexical(value.type_name, &value.lexical, value.namespace.as_deref())
        .unwrap_or_else(|| Atomic::Untyped(value.lexical.as_str().into()))
}

fn typed_value(typed: &Typed) -> Option<TypedValue> {
    match typed {
        Typed::Untyped => None,
        Typed::Atomics(values) => Some(TypedValue::Atomics(values.iter().map(atomic).collect())),
        Typed::Absent => Some(TypedValue::Absent),
    }
}

fn name_id(xot: &mut Xot, name: &QName) -> xot::NameId {
    let ns = match name.namespace.as_deref() {
        Some(ns) if !ns.is_empty() => xot.add_namespace(ns),
        _ => xot.no_namespace(),
    };
    xot.add_name_ns(&name.local, ns)
}

/// Build `tree` in `xot`: its root element (parentless) and the typed values of its nodes.
fn build(xot: &mut Xot, tree: &Tree) -> Option<(xot::Node, Vec<(xot::Node, TypedValue)>)> {
    let mut typed = Vec::new();
    let mut root = None;
    // (index in the tree, the parent built for it)
    let mut stack: Vec<(usize, Option<xot::Node>)> = vec![(0, None)];
    while let Some((index, parent)) = stack.pop() {
        let node = match tree.nodes.get(index)? {
            TreeNode::Text(text) => xot.new_text(text),
            TreeNode::Element { name, attributes, namespaces, typed: element_typed, children, .. } => {
                let id = name_id(xot, name);
                let el = xot.new_element(id);
                for (prefix, uri) in namespaces {
                    if uri.is_empty() {
                        continue;
                    }
                    let prefix = match prefix {
                        Some(p) => xot.add_prefix(p),
                        None => xot.empty_prefix(),
                    };
                    let ns = xot.add_namespace(uri);
                    xot.namespaces_mut(el).insert(prefix, ns);
                }
                for attribute in attributes {
                    let id = name_id(xot, &attribute.name);
                    let a = xot.new_attribute_node(id, attribute.value.clone());
                    if let Ok(a) = xot.append_attribute_node(el, a)
                        && let Some(t) = typed_value(&attribute.typed)
                    {
                        typed.push((a, t));
                    }
                }
                if let Some(t) = typed_value(element_typed) {
                    typed.push((el, t));
                }
                // Children are pushed in reverse so that they are appended in order.
                for &child in children.iter().rev() {
                    if child > index {
                        stack.push((child, Some(el)));
                    }
                }
                el
            }
        };
        match parent {
            Some(p) => xot.append(p, node).ok()?,
            None => root = Some(node),
        }
    }
    Some((root?, typed))
}

impl SchemaXPath {
    pub fn new(limits: SchemaXPathLimits) -> Self {
        Self { limits }
    }

    /// Run `expression` with `tree`'s root as the context item (none without a tree) and `$value` bound to `value`.
    fn run(&self, expression: &XPathExpression, tree: Option<&Tree>, value: &[TypedAtomic]) -> Truth {
        let outcome = catch_unwind(AssertUnwindSafe(|| self.run_unguarded(expression, tree, value)));
        outcome.unwrap_or_else(|_| Truth::NotChecked("the XPath engine failed".to_owned()))
    }

    fn run_unguarded(&self, expression: &XPathExpression, tree: Option<&Tree>, value: &[TypedAtomic]) -> Truth {
        let query = match compiled(expression) {
            Ok(q) => q,
            Err(why) => return Truth::NotChecked(format!("the expression does not compile: {why}")),
        };
        if xmlcraft_xsd::xdm::run_is_spent() {
            return Truth::NotChecked("the XPath expressions of this validation have used up their budget".to_owned());
        }
        let mut documents = Documents::new();
        let built = match tree {
            Some(tree) => match build(documents.xot_mut(), tree) {
                Some(built) => Some(built),
                None => return Truth::NotChecked("the tree of the element could not be built".to_owned()),
            },
            None => None,
        };
        let mut builder = query.dynamic_context_builder(&documents);
        if let Some((root, _)) = &built {
            builder.context_item(Item::Node(*root));
        }
        if expression.kind != XPathKind::Alternative {
            let items: Vec<Item> = value.iter().map(|v| Item::Atomic(atomic(v))).collect();
            let mut variables = xee_interpreter::context::Variables::default();
            variables.insert(value_name(), Sequence::from(items));
            builder.variables(variables);
        }
        // (A schema's expression runs no other code.)
        builder.forbid_transforms();
        let context = builder.build();
        let _typed = xee_interpreter::typed::install(built.map(|(_, typed)| typed).unwrap_or_default());
        let _limits = xee_interpreter::limits::install(EngineLimits {
            max_string_bytes: self.limits.max_string_bytes,
            max_items: self.limits.max_items,
            max_integer_bits: self.limits.max_integer_bits,
        });
        let mut budget = Budget {
            steps: 0,
            max_steps: self.limits.max_steps,
            clock: Clock::start(),
            max_nanos: self.limits.max_millis.saturating_mul(1_000_000),
            over: false,
        };
        let result = query.program().runnable(&context).many_with_hook(documents.xot_mut(), &mut budget);
        xmlcraft_xsd::xdm::charge_run(budget.steps, budget.clock.nanos());
        match result {
            Ok(sequence) => match sequence.effective_boolean_value() {
                Ok(true) => Truth::True,
                Ok(false) | Err(_) => Truth::False,
            },
            Err(_) if budget.over => Truth::NotChecked(format!("it ran past its budget of {} steps", self.limits.max_steps)),
            Err(e) if matches!(e.error, EngineError::XPDY0130) => {
                Truth::NotChecked("it would build a value larger than the limits of a schema expression".to_owned())
            }
            // A back-reference pattern that could backtrack for ever on this input (#216).
            Err(e) if matches!(e.error, EngineError::XPDY0130Regex) => {
                Truth::NotChecked("its regular expression could run too long on this input".to_owned())
            }
            Err(e) if matches!(e.error, EngineError::XPDY0130Reluctant) => {
                Truth::NotChecked("its regular expression has a back-reference and a reluctant repetition, which cannot be run".to_owned())
            }
            Err(e) if matches!(e.error, EngineError::StackOverflow) => Truth::NotChecked("its functions call each other too deeply".to_owned()),
            Err(_) => Truth::False,
        }
    }
}

impl AssertionHost for SchemaXPath {
    fn assertion(&self, expression: &XPathExpression, value: &[TypedAtomic]) -> Truth {
        self.run(expression, None, value)
    }
}

impl XPathHost for SchemaXPath {
    fn compile(&self, expression: &XPathExpression) -> Result<(), String> {
        let outcome =
            catch_unwind(AssertUnwindSafe(|| compiled(expression).map(|_| ()))).unwrap_or_else(|_| Err("the XPath compiler failed".to_owned()));
        match outcome {
            // The engine does not apply the default element namespace to unprefixed type names (`castable as double` with
            // `xpathDefaultNamespace` the XML Schema namespace), which XPath 2.0 §2.1.1 says it is the default for. Such an
            // expression may be correct, so it is not said to be a mistake of the schema; it is not checked when it is evaluated.
            Err(why) if expression.default_element_namespace.is_some() && why.starts_with("XQST0052") => Ok(()),
            other => other,
        }
    }

    fn evaluate(&self, expression: &XPathExpression, tree: &Tree, value: &[TypedAtomic]) -> Truth {
        self.run(expression, Some(tree), value)
    }
}

#[cfg(test)]
mod tests {
    use super::rewrite_root_calls;

    #[test]
    fn root_calls_are_rewritten_and_nothing_else() {
        let r = |t: &str| rewrite_root_calls(t, 0);
        assert_eq!(r("root() is ."), "(ancestor-or-self::node()[last()]) is .");
        assert_eq!(r("fn:root(a) is root( )"), "((a)/ancestor-or-self::node()[last()]) is (ancestor-or-self::node()[last()])");
        assert_eq!(r("root(root(a))"), "((((a)/ancestor-or-self::node()[last()]))/ancestor-or-self::node()[last()])");
        // Not calls of fn:root: an element named root, a variable, another function, strings and comments, two arguments.
        for same in
            ["root/a", "$root", "myroot()", "x:root()", "'root()'", "\"root()\"", "(: root() :) 1", "root(a, b)", "@root", "Q{u}root()", "root#1"]
        {
            assert_eq!(r(same), same);
        }
        // Unclosed or odd input is left alone and never panics.
        for odd in ["root(", "root((", "'unclosed", "(: open", "root(]", "é root(é)", ""] {
            let _ = r(odd);
        }
        assert_eq!(r("root(\"a)\")"), "((\"a)\")/ancestor-or-self::node()[last()])");
        // A comma inside inner brackets is not a second argument.
        assert_eq!(r("root(f(a, b))"), "((f(a, b))/ancestor-or-self::node()[last()])");
        // Very many calls that are never closed: one pass over the text, not one per call.
        let many = "root(".repeat(40_000);
        let started = std::time::Instant::now();
        assert_eq!(r(&many), many);
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }
}
