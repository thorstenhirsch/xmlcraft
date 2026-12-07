//! The XQuery Update Facility 3.0 in the syntax tree: the static rules (the categories of expressions, §2.2 and §7, and the static
//! errors of the prolog, §2.3, §4) and the rewriting of updating expressions into ordinary XQuery that the compiler already knows.
//!
//! **The categories.** An updating expression returns a pending update list as well as a value. Each expression is classified as
//! the specification says (an insert, delete, replace, rename or `invoke updating` is updating; a comma, a FLWOR's `return`, the
//! branches of `if`, `switch`, `typeswitch` and `try`, and the `return` of `copy … modify` pass the category of their operands on;
//! a static call of an updating function is updating), and an updating expression where the rules forbid one is XUST0001.
//!
//! **The rewriting.** An expression of the updating category is compiled to one that returns a *pair*: an array
//! `[value, primitives]`, whose second member is the pending update list as a sequence of arrays, one per update primitive
//! (`[kind, target, nodes, string, name]`, built by the functions of [`crate::update_prelude`]). A comma joins pairs, a FLWOR's
//! pairs are joined after it, a branch that is simple is paired with an empty list. Updating functions return pairs too. The main
//! body of an updating query returns one pair; [`crate::pul`] reads it. `copy … modify … return` and `transform with` become a
//! FLWOR that copies (through the host function `fn:xmlcraft-host`), evaluates the modify clause to a pair, applies its list to the
//! copies ([`crate::pul`] again) and binds the variables to the modified copies.
//!
//! **Not supported** (refused with XMLC0005, never run wrongly): updating operands where the 3.0 rules allow any category but the
//! rewriting would have to change the expression's scope (node constructors, function arguments, the operands of the basic
//! updating expressions, the sources of `copy`), updating function items (an inline `%updating` function, a reference or partial
//! application of an updating function; so `invoke updating` only ever calls simple functions), external updating functions, and
//! `fn:put`.

use xot::xmlname::NameStrInfo;

use crate::ast::*;
use crate::compile::{CompileError, INTERNAL_NS};
use crate::parse::{ANNOTATION_NS, FN_NS};

/// The namespace of the variables the rewriting introduces. Their local names (`#1`, `#2`, …) are not NCNames, so no query can
/// write them, in this namespace or any other (a query that binds `$x:u1` with `x` bound to it keeps its own variable).
const UPDATE_VAR_NS: &str = "http://xmlcraft.org/ns/xquery-update-internal";

/// How deep the walks over the tree may recurse (the parser bounds the tree; chains lean left and are deeper).
const MAX_WALK: usize = 600;

/// What the static rules found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Analysis {
    /// The query uses the Update Facility's syntax somewhere (the update functions of the prelude are compiled with it).
    pub uses_update: bool,
    /// The query body is an updating expression: it returns a pending update list.
    pub updating: bool,
}

fn cerr(code: &str, message: impl Into<String>, span: &Span) -> CompileError {
    CompileError { code: code.to_owned(), message: message.into(), span: Some(span.clone()) }
}

fn unsupported(what: &str, span: &Span) -> CompileError {
    cerr("XMLC0005", format!("{what} is not supported by XmlCraft's XQuery Update"), span)
}

/// `%updating` (or the bare `updating`) and `%simple` among annotations: whether it says updating, after checking that at most one
/// is given (XUST0033).
fn updating_annotation(annotations: &[Annotation], span: &Span) -> Result<Option<bool>, CompileError> {
    let mut found = None;
    for a in annotations {
        if a.name.namespace() != ANNOTATION_NS {
            continue;
        }
        let updating = match a.name.local_name() {
            "updating" => true,
            "simple" => false,
            _ => continue,
        };
        if found.is_some() {
            return Err(cerr("XUST0033", "more than one %updating or %simple annotation", span));
        }
        found = Some(updating);
    }
    Ok(found)
}

/// The Update Facility's internal functions are the rewriter's (they copy and change nodes through the engine's host function):
/// a query cannot name them.
fn internal(name: &Name, span: &Span) -> Result<(), CompileError> {
    if name.namespace() == INTERNAL_NS && name.local_name().starts_with("upd-") {
        return Err(CompileError {
            code: "XPST0017".into(),
            message: format!("there is no function {}", name.local_name()),
            span: Some(span.clone()),
        });
    }
    Ok(())
}

fn is_put(name: &Name) -> bool {
    name.namespace() == FN_NS && name.local_name() == "put"
}

/// The static rules of a module.
struct Checker {
    /// The updating functions declared in the prolog: name and arity.
    updating: Vec<(Name, usize)>,
    uses_update: bool,
    depth: usize,
}

impl Checker {
    fn is_updating_fn(&self, name: &Name, arity: usize) -> bool {
        self.updating.iter().any(|(n, a)| n == name && *a == arity)
    }

    /// A simple operand: an updating one is XUST0001.
    fn simple(&mut self, e: &ExprS) -> Result<(), CompileError> {
        if self.category(e)? {
            return Err(cerr("XUST0001", "an updating expression is not allowed here (only a simple expression is)", &e.span));
        }
        Ok(())
    }

    /// An operand the 3.0 rules allow to be updating but XmlCraft does not.
    fn simple_here(&mut self, e: &ExprS, what: &str) -> Result<(), CompileError> {
        if self.category(e)? {
            return Err(unsupported(&format!("an updating expression as {what}"), &e.span));
        }
        Ok(())
    }

    /// The category of an expression (true: updating), checking the rules inside it.
    fn category(&mut self, e: &ExprS) -> Result<bool, CompileError> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_WALK {
            return Err(cerr("XPST0003", "the query is nested too deeply", &e.span));
        }
        let r = self.category_inner(e);
        self.depth = self.depth.saturating_sub(1);
        r
    }

    fn category_inner(&mut self, e: &ExprS) -> Result<bool, CompileError> {
        match &e.value {
            Expr::Insert { source, target, .. } => {
                self.uses_update = true;
                self.simple_here(source, "the source of an insert")?;
                self.simple_here(target, "the target of an insert")?;
                Ok(true)
            }
            Expr::Delete(target) => {
                self.uses_update = true;
                self.simple_here(target, "the target of a delete")?;
                Ok(true)
            }
            Expr::Replace { target, with, .. } => {
                self.uses_update = true;
                self.simple_here(target, "the target of a replace")?;
                self.simple_here(with, "the replacement of a replace")?;
                Ok(true)
            }
            Expr::Rename { target, name } => {
                self.uses_update = true;
                self.simple_here(target, "the target of a rename")?;
                self.simple_here(name, "the new name of a rename")?;
                Ok(true)
            }
            Expr::UpdatingCall { function, args } => {
                self.uses_update = true;
                self.simple_here(function, "the function of invoke updating")?;
                for a in args {
                    self.simple_here(a, "an argument of invoke updating")?;
                }
                Ok(true)
            }
            Expr::CopyModify { copies, modify, ret } => {
                self.uses_update = true;
                for (_, source) in copies {
                    self.simple_here(source, "the source of a copy clause")?;
                }
                // The modify clause may be of either category (its value is dropped).
                self.category(modify)?;
                self.category(ret)
            }
            Expr::TransformWith { base, body } => {
                self.uses_update = true;
                self.simple_here(base, "the node of transform with")?;
                if let Some(b) = body {
                    self.category(b)?;
                }
                Ok(false)
            }
            Expr::Sequence(items) => {
                let mut any = false;
                for i in items {
                    any |= self.category(i)?;
                }
                Ok(any)
            }
            Expr::Flwor { clauses, ret } => {
                for c in clauses {
                    match &c.value {
                        Clause::For { expr, .. } | Clause::Let { expr, .. } | Clause::Where(expr) => self.simple(expr)?,
                        Clause::Window(w) => {
                            self.simple(&w.expr)?;
                            self.simple(&w.start.when)?;
                            if let Some((_, end)) = &w.end {
                                self.simple(&end.when)?;
                            }
                        }
                        Clause::GroupBy(specs) => {
                            for s in specs {
                                if let Some(e) = &s.expr {
                                    self.simple(e)?;
                                }
                            }
                        }
                        Clause::OrderBy { specs, .. } => {
                            for s in specs {
                                self.simple(&s.expr)?;
                            }
                        }
                        Clause::Count(_) => {}
                    }
                }
                self.category(ret)
            }
            Expr::If { condition, then, else_ } => {
                self.simple(condition)?;
                let a = self.category(then)?;
                let b = self.category(else_)?;
                Ok(a || b)
            }
            Expr::Switch { operand, cases, default } => {
                self.simple(operand)?;
                let mut any = false;
                for (values, ret) in cases {
                    for v in values {
                        self.simple(v)?;
                    }
                    any |= self.category(ret)?;
                }
                any |= self.category(default)?;
                Ok(any)
            }
            Expr::Typeswitch { operand, cases, default, .. } => {
                self.simple(operand)?;
                let mut any = false;
                for c in cases {
                    any |= self.category(&c.ret)?;
                }
                any |= self.category(default)?;
                Ok(any)
            }
            Expr::Try { body, catches } => {
                let mut any = self.category(body)?;
                for c in catches {
                    any |= self.category(&c.body)?;
                }
                Ok(any)
            }
            Expr::FunctionCall { name, args } => {
                let placeholder = args.iter().any(|a| matches!(a, Arg::Placeholder(_)));
                internal(name, &e.span)?;
                if is_put(name) {
                    return Err(unsupported("fn:put (storing a document)", &e.span));
                }
                for a in args {
                    if let Arg::Expr(x) = a {
                        self.simple_here(x, "a function argument")?;
                    }
                }
                let updating = self.is_updating_fn(name, args.len());
                if updating && placeholder {
                    return Err(unsupported("a partial application of an updating function (an updating function item)", &e.span));
                }
                if updating {
                    self.uses_update = true;
                }
                Ok(updating)
            }
            Expr::NamedFunctionRef { name, arity } => {
                internal(name, &e.span)?;
                if is_put(name) {
                    return Err(unsupported("fn:put (storing a document)", &e.span));
                }
                if self.is_updating_fn(name, usize::from(*arity)) {
                    return Err(unsupported("a reference to an updating function (an updating function item)", &e.span));
                }
                Ok(false)
            }
            Expr::InlineFunction { body, annotations, .. } => {
                let declared = updating_annotation(annotations, &e.span)?;
                if declared == Some(true) {
                    return Err(unsupported("an %updating inline function (an updating function item)", &e.span));
                }
                if self.category(body)? {
                    if declared == Some(false) {
                        return Err(cerr("XUST0001", "the body of a %simple function is an updating expression", &body.span));
                    }
                    return Err(unsupported("an inline function with an updating body (an updating function item)", &body.span));
                }
                Ok(false)
            }
            Expr::Arrow { base, function, args } => {
                if let ArrowTarget::Name(n) = function.as_ref() {
                    internal(n, &e.span)?;
                }
                if let ArrowTarget::Name(n) = function.as_ref()
                    && (is_put(n) || self.is_updating_fn(n, args.len().saturating_add(1)))
                {
                    return Err(unsupported("an arrow call of an updating function", &e.span));
                }
                self.simple(base)?;
                if let ArrowTarget::Expr(f) = function.as_ref() {
                    self.simple(f)?;
                }
                for a in args {
                    if let Arg::Expr(x) = a {
                        self.simple(x)?;
                    }
                }
                Ok(false)
            }
            Expr::DirElement { .. }
            | Expr::CompDocument(_)
            | Expr::CompElement { .. }
            | Expr::CompAttribute { .. }
            | Expr::CompNamespace { .. }
            | Expr::CompText(_)
            | Expr::CompComment(_)
            | Expr::CompPi { .. } => {
                for c in e.value.children() {
                    self.simple_here(c, "the content or name of a node constructor")?;
                }
                Ok(false)
            }
            // §7.13: every other expression is simple, and its operands must be.
            other => {
                for c in other.children() {
                    self.simple(c)?;
                }
                Ok(false)
            }
        }
    }
}

/// Whether a query's text needs [`analyse`]: each of the Update Facility's expressions, its declarations, the `%updating` and
/// `%simple` annotations and `fn:put` is written with one of these words, and so is a call of a reserved `xqi:upd-*` helper
/// (refused there, XPST0017, whatever else the query uses). A local name cannot be escaped. A query without any of them is not
/// analysed, so its path through the compiler stays the one of XQuery 3.1, with no walk of its own over the tree.
pub(crate) fn may_use(query: &str) -> bool {
    ["insert", "delete", "replace", "rename", "copy", "transform", "updating", "simple", "revalidation", "put", "upd-"]
        .iter()
        .any(|w| query.contains(w))
}

/// The static rules of the Update Facility for a module: the prolog's declarations (XUST0003, XUST0026, XUST0032, XUST0033, the
/// bodies of simple functions and the values of variables are simple: XUST0001) and the categories of the body's expressions.
pub(crate) fn analyse(module: &Module) -> Result<Analysis, CompileError> {
    let mut checker = Checker { updating: Vec::new(), uses_update: false, depth: 0 };
    let mut revalidation: Option<&Span> = None;
    for decl in &module.prolog {
        match &decl.value {
            Decl::Revalidation(mode) => {
                checker.uses_update = true;
                if revalidation.is_some() {
                    return Err(cerr("XUST0003", "the prolog has more than one revalidation declaration", &decl.span));
                }
                revalidation = Some(&decl.span);
                if mode != "skip" {
                    return Err(cerr(
                        "XUST0026",
                        format!("the revalidation mode '{mode}' is not supported (the engine is not schema-aware): only 'skip' is"),
                        &decl.span,
                    ));
                }
            }
            Decl::Variable { annotations, .. }
                if annotations.iter().any(|a| a.name.namespace() == ANNOTATION_NS && matches!(a.name.local_name(), "updating" | "simple")) =>
            {
                return Err(cerr("XUST0032", "%updating and %simple cannot annotate a variable", &decl.span));
            }
            Decl::Function(f) if updating_annotation(&f.annotations, &decl.span)? == Some(true) => {
                checker.uses_update = true;
                if f.body.is_none() {
                    return Err(unsupported("an external updating function", &decl.span));
                }
                checker.updating.push((f.name.clone(), f.params.len()));
            }
            _ => {}
        }
    }
    for decl in &module.prolog {
        match &decl.value {
            Decl::Variable { value: Some(v), .. } | Decl::ContextItem { value: Some(v), .. } => checker.simple(v)?,
            Decl::Function(f) => {
                if let Some(body) = &f.body {
                    let updating = checker.is_updating_fn(&f.name, f.params.len());
                    let category = checker.category(body)?;
                    if category && !updating {
                        return Err(cerr("XUST0001", "the body of a simple function is an updating expression (declare it %updating)", &body.span));
                    }
                }
            }
            _ => {}
        }
    }
    let updating = match &module.body {
        Some(b) => checker.category(b)?,
        None => false,
    };
    Ok(Analysis { uses_update: checker.uses_update, updating })
}

// ---- the rewriting ----

fn sp(value: Expr, span: &Span) -> ExprS {
    Spanned::new(value, span.clone())
}

fn call(local: &str, args: Vec<ExprS>, span: &Span) -> ExprS {
    sp(
        Expr::FunctionCall {
            name: Box::new(Name::new(local.to_owned(), INTERNAL_NS.to_owned(), String::new())),
            args: args.into_iter().map(Arg::Expr).collect(),
        },
        span,
    )
}

fn string(s: &str, span: &Span) -> ExprS {
    sp(Expr::Literal(Literal::String(s.to_owned())), span)
}

fn empty(span: &Span) -> ExprS {
    sp(Expr::Sequence(Vec::new()), span)
}

fn var(name: &Name, span: &Span) -> ExprS {
    sp(Expr::VarRef(name.clone()), span)
}

fn member(name: &Name, i: u32, span: &Span) -> ExprS {
    sp(Expr::Lookup { base: Box::new(var(name, span)), key: Key::Integer(i.into()) }, span)
}

fn let_clause(name: &Name, expr: ExprS, span: &Span) -> Spanned<Clause> {
    Spanned::new(Clause::Let { var: VarBinding { name: name.clone(), type_: None, span: span.clone() }, expr }, span.clone())
}

fn take(e: &mut ExprS) -> ExprS {
    std::mem::replace(e, Spanned::new(Expr::Sequence(Vec::new()), e.span.clone()))
}

fn take_box(e: &mut Box<ExprS>) -> ExprS {
    take(e.as_mut())
}

struct Rewriter {
    updating: Vec<(Name, usize)>,
    counter: usize,
    depth: usize,
}

impl Rewriter {
    fn fresh(&mut self) -> Name {
        self.counter = self.counter.saturating_add(1);
        Name::new(format!("#{}", self.counter), UPDATE_VAR_NS.to_owned(), String::new())
    }

    /// Whether an expression (already checked) is updating.
    fn is_updating(&self, e: &ExprS) -> bool {
        match &e.value {
            Expr::Insert { .. } | Expr::Delete(_) | Expr::Replace { .. } | Expr::Rename { .. } | Expr::UpdatingCall { .. } => true,
            Expr::Sequence(items) => items.iter().any(|i| self.is_updating(i)),
            Expr::Flwor { ret, .. } | Expr::CopyModify { ret, .. } => self.is_updating(ret),
            Expr::If { then, else_, .. } => self.is_updating(then) || self.is_updating(else_),
            Expr::Switch { cases, default, .. } => cases.iter().any(|(_, r)| self.is_updating(r)) || self.is_updating(default),
            Expr::Typeswitch { cases, default, .. } => cases.iter().any(|c| self.is_updating(&c.ret)) || self.is_updating(default),
            Expr::Try { body, catches } => self.is_updating(body) || catches.iter().any(|c| self.is_updating(&c.body)),
            Expr::FunctionCall { name, args } => self.updating.iter().any(|(n, a)| n == name.as_ref() && *a == args.len()),
            _ => false,
        }
    }

    fn enter(&mut self, span: &Span) -> Result<(), CompileError> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_WALK {
            return Err(cerr("XPST0003", "the query is nested too deeply", span));
        }
        Ok(())
    }

    /// Rewrite the copy-modify and transform-with expressions inside a simple expression (in place).
    fn simple(&mut self, e: &mut ExprS) -> Result<(), CompileError> {
        self.enter(&e.span)?;
        let r = self.simple_inner(e);
        self.depth = self.depth.saturating_sub(1);
        r
    }

    fn simple_inner(&mut self, e: &mut ExprS) -> Result<(), CompileError> {
        let span = e.span.clone();
        match &mut e.value {
            Expr::CopyModify { .. } => {
                let rewritten = self.copy_modify(e, false)?;
                *e = rewritten;
                Ok(())
            }
            Expr::TransformWith { base, body } => {
                let mut base = take_box(base);
                self.simple(&mut base)?;
                let copied = call("upd-copy", vec![base], &span);
                let Some(body) = body.as_mut() else {
                    *e = copied;
                    return Ok(());
                };
                // copy $v := N modify $v!(U) return $v
                let v = self.fresh();
                let m = self.fresh();
                let body = take_box(body);
                let pair = self.pair(body)?;
                let mapped = sp(Expr::SimpleMap { left: Box::new(var(&v, &span)), right: Box::new(pair) }, &span);
                let joined = call("upd-join", vec![mapped], &span);
                let applied = call("upd-apply", vec![var(&m, &span), var(&v, &span)], &span);
                *e = sp(Expr::Flwor { clauses: vec![let_clause(&v, copied, &span), let_clause(&m, joined, &span)], ret: Box::new(applied) }, &span);
                Ok(())
            }
            other => {
                for c in children_mut(other) {
                    self.simple(c)?;
                }
                Ok(())
            }
        }
    }

    /// An expression of either category as one that returns a pair.
    fn pair(&mut self, mut e: ExprS) -> Result<ExprS, CompileError> {
        if self.is_updating(&e) {
            return self.updating(e);
        }
        self.simple(&mut e)?;
        let span = e.span.clone();
        Ok(sp(Expr::SquareArray(vec![e, empty(&span)]), &span))
    }

    /// An updating expression as one that returns a pair.
    fn updating(&mut self, mut e: ExprS) -> Result<ExprS, CompileError> {
        self.enter(&e.span)?;
        let r = self.updating_inner(&mut e);
        self.depth = self.depth.saturating_sub(1);
        r
    }

    fn updating_inner(&mut self, e: &mut ExprS) -> Result<ExprS, CompileError> {
        let span = e.span.clone();
        match &mut e.value {
            Expr::Insert { source, position, target } => {
                let mut s = take_box(source);
                let mut t = take_box(target);
                self.simple(&mut s)?;
                self.simple(&mut t)?;
                let pos = match position {
                    InsertPosition::Into => "into",
                    InsertPosition::First => "first",
                    InsertPosition::Last => "last",
                    InsertPosition::Before => "before",
                    InsertPosition::After => "after",
                };
                Ok(call("upd-insert", vec![s, string(pos, &span), t], &span))
            }
            Expr::Delete(target) => {
                let mut t = take_box(target);
                self.simple(&mut t)?;
                Ok(call("upd-delete", vec![t], &span))
            }
            Expr::Replace { value_of, target, with } => {
                let mut t = take_box(target);
                let mut w = take_box(with);
                self.simple(&mut t)?;
                self.simple(&mut w)?;
                if *value_of {
                    // §5.3.2: the new value as the content of a text node constructor.
                    let text = sp(Expr::CompText(Box::new(w)), &span);
                    Ok(call("upd-replace-value", vec![t, text], &span))
                } else {
                    Ok(call("upd-replace", vec![t, w], &span))
                }
            }
            Expr::Rename { target, name } => {
                // §5.4: the new name as the name of a computed element, attribute or processing-instruction constructor would
                // take it, by the kind of the target (`xqi:upd-name` is compiled here, so names resolve against the query's
                // namespaces).
                let mut t = take_box(target);
                let mut n = take_box(name);
                self.simple(&mut t)?;
                self.simple(&mut n)?;
                let tv = self.fresh();
                let nv = self.fresh();
                let element = call("upd-name", vec![var(&nv, &span), string("element", &span)], &span);
                let attribute = call("upd-name", vec![var(&nv, &span), string("attribute", &span)], &span);
                let pi = sp(Expr::CompPi { target: CompName::Expr(Box::new(var(&nv, &span))), content: None }, &span);
                let qname = call("upd-new-name", vec![var(&tv, &span), thunk(element, &span), thunk(attribute, &span), thunk(pi, &span)], &span);
                let flwor = Expr::Flwor {
                    clauses: vec![let_clause(&tv, t, &span), let_clause(&nv, n, &span)],
                    ret: Box::new(call("upd-rename", vec![var(&tv, &span), qname], &span)),
                };
                Ok(sp(flwor, &span))
            }
            Expr::UpdatingCall { function, args } => {
                // No updating function items exist (see the module), so this calls a simple function.
                let mut f = take_box(function);
                self.simple(&mut f)?;
                let mut out = Vec::new();
                for a in args.iter_mut() {
                    let mut x = take(a);
                    self.simple(&mut x)?;
                    out.push(Arg::Expr(x));
                }
                let dynamic = sp(Expr::DynamicCall { function: Box::new(f), args: out }, &span);
                Ok(sp(Expr::SquareArray(vec![dynamic, empty(&span)]), &span))
            }
            Expr::Sequence(items) => {
                let mut pairs = Vec::new();
                for i in items.iter_mut() {
                    pairs.push(self.pair(take(i))?);
                }
                Ok(call("upd-join", vec![sp(Expr::Sequence(pairs), &span)], &span))
            }
            Expr::Flwor { clauses, ret } => {
                for c in clauses.iter_mut() {
                    for x in clause_exprs_mut(&mut c.value) {
                        self.simple(x)?;
                    }
                }
                let r = take_box(ret);
                let r = self.pair(r)?;
                let clauses = std::mem::take(clauses);
                let flwor = sp(Expr::Flwor { clauses, ret: Box::new(r) }, &span);
                Ok(call("upd-join", vec![flwor], &span))
            }
            Expr::If { condition, then, else_ } => {
                let mut c = take_box(condition);
                self.simple(&mut c)?;
                let t = self.pair(take_box(then))?;
                let f = self.pair(take_box(else_))?;
                Ok(sp(Expr::If { condition: Box::new(c), then: Box::new(t), else_: Box::new(f) }, &span))
            }
            Expr::Switch { operand, cases, default } => {
                let mut o = take_box(operand);
                self.simple(&mut o)?;
                let mut out = Vec::new();
                for (values, ret) in cases.iter_mut() {
                    let mut vs = std::mem::take(values);
                    for v in vs.iter_mut() {
                        self.simple(v)?;
                    }
                    out.push((vs, self.pair(take(ret))?));
                }
                let d = self.pair(take_box(default))?;
                Ok(sp(Expr::Switch { operand: Box::new(o), cases: out, default: Box::new(d) }, &span))
            }
            Expr::Typeswitch { operand, cases, default_var, default } => {
                let mut o = take_box(operand);
                self.simple(&mut o)?;
                let mut out = Vec::new();
                for c in cases.iter_mut() {
                    let ret = self.pair(take(&mut c.ret))?;
                    out.push(TypeCase { var: c.var.clone(), types: c.types.clone(), ret });
                }
                let d = self.pair(take_box(default))?;
                Ok(sp(Expr::Typeswitch { operand: Box::new(o), cases: out, default_var: default_var.clone(), default: Box::new(d) }, &span))
            }
            Expr::Try { body, catches } => {
                // §7.5: the pending update list of the try body is checked for compatibility inside the try, so that its errors
                // can be caught.
                let b = self.pair(take_box(body))?;
                let b = call("upd-check", vec![b], &span);
                let mut out = Vec::new();
                for c in catches.iter_mut() {
                    let body = self.pair(take(&mut c.body))?;
                    out.push(Catch { tests: c.tests.clone(), body, span: c.span.clone() });
                }
                Ok(sp(Expr::Try { body: Box::new(b), catches: out }, &span))
            }
            Expr::CopyModify { .. } => self.copy_modify(e, true),
            Expr::FunctionCall { args, .. } => {
                // A static call of an updating function: it returns a pair already.
                for a in args.iter_mut() {
                    if let Arg::Expr(x) = a {
                        self.simple(x)?;
                    }
                }
                Ok(take(e))
            }
            _ => Err(cerr("XMLC0002", "an updating expression the rewriting does not know", &span)),
        }
    }

    /// `copy $a := A, … modify M return R`: a FLWOR that copies, evaluates `M` to a pair, applies its list to the copies and
    /// binds the variables again to the modified copies, then `R` (as a pair when `updating`).
    fn copy_modify(&mut self, e: &mut ExprS, updating: bool) -> Result<ExprS, CompileError> {
        let span = e.span.clone();
        let Expr::CopyModify { copies, modify, ret } = &mut e.value else {
            return Err(cerr("XMLC0002", "not a copy modify expression", &span));
        };
        let mut clauses = Vec::new();
        let mut names = Vec::new();
        for (binding, source) in copies.iter_mut() {
            let mut s = take(source);
            self.simple(&mut s)?;
            clauses.push(Spanned::new(
                Clause::Let {
                    var: VarBinding { name: binding.name.clone(), type_: None, span: binding.span.clone() },
                    expr: call("upd-copy", vec![s], &binding.span),
                },
                binding.span.clone(),
            ));
            names.push((binding.name.clone(), binding.span.clone()));
        }
        let m = self.fresh();
        let pair = self.pair(take_box(modify))?;
        clauses.push(let_clause(&m, pair, &span));
        let copies_seq = sp(Expr::Sequence(names.iter().map(|(n, s)| var(n, s)).collect()), &span);
        let n = self.fresh();
        clauses.push(let_clause(&n, call("upd-apply", vec![var(&m, &span), copies_seq], &span), &span));
        for (i, (name, s)) in names.iter().enumerate() {
            let index = sp(Expr::Literal(Literal::Integer(i.saturating_add(1).into())), s);
            let pick = sp(Expr::Filter { base: Box::new(var(&n, s)), predicate: Box::new(index) }, s);
            clauses.push(Spanned::new(Clause::Let { var: VarBinding { name: name.clone(), type_: None, span: s.clone() }, expr: pick }, s.clone()));
        }
        let r = take_box(ret);
        let r = if updating {
            self.pair(r)?
        } else {
            let mut r = r;
            self.simple(&mut r)?;
            r
        };
        Ok(sp(Expr::Flwor { clauses, ret: Box::new(r) }, &span))
    }
}

/// `function() { e }`: the rename's constructors are passed as functions, so that only the one for the target's kind is built.
fn thunk(body: ExprS, span: &Span) -> ExprS {
    sp(Expr::InlineFunction { params: Vec::new(), return_type: None, body: Box::new(body), annotations: Vec::new() }, span)
}

/// The expressions of a FLWOR clause, to rewrite in place.
fn clause_exprs_mut(c: &mut Clause) -> Vec<&mut ExprS> {
    match c {
        Clause::For { expr, .. } | Clause::Let { expr, .. } | Clause::Where(expr) => vec![expr],
        Clause::Window(w) => {
            let Window { expr, start, end, .. } = w.as_mut();
            let mut out = vec![expr, &mut start.when];
            if let Some((_, e)) = end {
                out.push(&mut e.when);
            }
            out
        }
        Clause::GroupBy(specs) => specs.iter_mut().filter_map(|s| s.expr.as_mut()).collect(),
        Clause::OrderBy { specs, .. } => specs.iter_mut().map(|s| &mut s.expr).collect(),
        Clause::Count(_) => Vec::new(),
    }
}

/// The direct sub-expressions of an expression, to rewrite in place (as [`Expr::children`]).
fn children_mut(e: &mut Expr) -> Vec<&mut ExprS> {
    let mut out: Vec<&mut ExprS> = Vec::new();
    fn args<'a>(out: &mut Vec<&'a mut ExprS>, args: &'a mut [Arg]) {
        for a in args {
            if let Arg::Expr(e) = a {
                out.push(e);
            }
        }
    }
    fn key<'a>(out: &mut Vec<&'a mut ExprS>, key: &'a mut Key) {
        if let Key::Expr(e) = key {
            out.push(e);
        }
    }
    fn name<'a>(out: &mut Vec<&'a mut ExprS>, name: &'a mut CompName) {
        if let CompName::Expr(e) = name {
            out.push(e);
        }
    }
    match e {
        Expr::Sequence(v) | Expr::SquareArray(v) => out.extend(v.iter_mut()),
        Expr::Literal(_) | Expr::VarRef(_) | Expr::ContextItem | Expr::Root | Expr::NamedFunctionRef { .. } => {}
        Expr::DirComment(_) | Expr::DirPi { .. } => {}
        Expr::FunctionCall { args: a, .. } => args(&mut out, a),
        Expr::InlineFunction { body, .. } => out.push(body),
        Expr::DynamicCall { function, args: a } => {
            out.push(function);
            args(&mut out, a);
        }
        Expr::Filter { base, predicate } => {
            out.push(base);
            out.push(predicate);
        }
        Expr::Lookup { base, key: k } => {
            out.push(base);
            key(&mut out, k);
        }
        Expr::UnaryLookup(k) => key(&mut out, k),
        Expr::Path { left, right } | Expr::Binary { left, right, .. } | Expr::SimpleMap { left, right } => {
            out.push(left);
            out.push(right);
        }
        Expr::AxisStep { predicates, .. } => out.extend(predicates.iter_mut()),
        Expr::Unary { expr, .. }
        | Expr::InstanceOf { expr, .. }
        | Expr::Treat { expr, .. }
        | Expr::Castable { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Validate(expr)
        | Expr::CompDocument(expr)
        | Expr::CompText(expr)
        | Expr::CompComment(expr) => out.push(expr),
        Expr::Arrow { base, function, args: a } => {
            out.push(base);
            if let ArrowTarget::Expr(f) = function.as_mut() {
                out.push(f);
            }
            args(&mut out, a);
        }
        Expr::If { condition, then, else_ } => {
            out.push(condition);
            out.push(then);
            out.push(else_);
        }
        Expr::Switch { operand, cases, default } => {
            out.push(operand);
            for (values, ret) in cases.iter_mut() {
                out.extend(values.iter_mut());
                out.push(ret);
            }
            out.push(default);
        }
        Expr::Typeswitch { operand, cases, default, .. } => {
            out.push(operand);
            out.extend(cases.iter_mut().map(|c| &mut c.ret));
            out.push(default);
        }
        Expr::Try { body, catches } => {
            out.push(body);
            out.extend(catches.iter_mut().map(|c| &mut c.body));
        }
        Expr::Quantified { bindings, satisfies, .. } => {
            out.extend(bindings.iter_mut().map(|(_, e)| e));
            out.push(satisfies);
        }
        Expr::Flwor { clauses, ret } => {
            for c in clauses.iter_mut() {
                out.extend(clause_exprs_mut(&mut c.value));
            }
            out.push(ret);
        }
        Expr::MapConstructor(entries) => {
            for (k, v) in entries.iter_mut() {
                out.push(k);
                out.push(v);
            }
        }
        Expr::CurlyArray(x) => out.extend(x.as_deref_mut()),
        Expr::StringConstructor(parts) => {
            for p in parts.iter_mut() {
                if let StringPart::Expr(Some(x)) = p {
                    out.push(x);
                }
            }
        }
        Expr::DirElement { attributes, content, .. } => {
            for a in attributes.iter_mut() {
                for p in a.value.iter_mut() {
                    if let AttrPart::Expr(x) = p {
                        out.push(x);
                    }
                }
            }
            for c in content.iter_mut() {
                match c {
                    DirContent::Enclosed(Some(x)) | DirContent::Node(x) => out.push(x),
                    _ => {}
                }
            }
        }
        Expr::CompElement { name: n, content } | Expr::CompAttribute { name: n, content } | Expr::CompPi { target: n, content } => {
            name(&mut out, n);
            out.extend(content.as_deref_mut());
        }
        Expr::CompNamespace { prefix, uri } => {
            name(&mut out, prefix);
            out.extend(uri.as_deref_mut());
        }
        Expr::Insert { source, target, .. } => {
            out.push(source);
            out.push(target);
        }
        Expr::Delete(target) => out.push(target),
        Expr::Replace { target, with, .. } => {
            out.push(target);
            out.push(with);
        }
        Expr::Rename { target, name: n } => {
            out.push(target);
            out.push(n);
        }
        Expr::CopyModify { copies, modify, ret } => {
            out.extend(copies.iter_mut().map(|(_, e)| e));
            out.push(modify);
            out.push(ret);
        }
        Expr::TransformWith { base, body } => {
            out.push(base);
            out.extend(body.as_deref_mut());
        }
        Expr::UpdatingCall { function, args: a } => {
            out.push(function);
            out.extend(a.iter_mut());
        }
    }
    out
}

/// Rewrite the Update Facility's expressions of a module (checked by [`analyse`]) into ordinary XQuery: the body returns a pair
/// when it is updating; updating functions return pairs (their declared type checks the value).
pub(crate) fn rewrite(module: &mut Module, analysis: &Analysis) -> Result<(), CompileError> {
    if !analysis.uses_update {
        return Ok(());
    }
    let mut updating = Vec::new();
    for decl in &module.prolog {
        if let Decl::Function(f) = &decl.value
            && updating_annotation(&f.annotations, &decl.span)? == Some(true)
        {
            updating.push((f.name.clone(), f.params.len()));
        }
    }
    let mut rw = Rewriter { updating, counter: 0, depth: 0 };
    for decl in module.prolog.iter_mut() {
        let span = decl.span.clone();
        match &mut decl.value {
            Decl::Variable { value: Some(v), .. } | Decl::ContextItem { value: Some(v), .. } => rw.simple(v)?,
            Decl::Function(f) => {
                let is_updating = rw.updating.iter().any(|(n, a)| *n == f.name && *a == f.params.len());
                let Some(body) = f.body.as_mut() else { continue };
                if !is_updating {
                    rw.simple(body)?;
                    continue;
                }
                // The body returns a pair; the declared type (function conversion rules) applies to its value, through an inline
                // function with that return type.
                let b = take(body);
                let bspan = b.span.clone();
                let pair = rw.pair(b)?;
                let r = rw.fresh();
                let value = member(&r, 1, &bspan);
                let value = match f.return_type.take() {
                    Some(t) => {
                        let inline = sp(
                            Expr::InlineFunction {
                                params: Vec::new(),
                                return_type: Some(Box::new(t)),
                                body: Box::new(value),
                                annotations: Vec::new(),
                            },
                            &bspan,
                        );
                        sp(Expr::DynamicCall { function: Box::new(inline), args: Vec::new() }, &bspan)
                    }
                    None => value,
                };
                let ret = sp(Expr::SquareArray(vec![value, member(&r, 2, &bspan)]), &bspan);
                *body = sp(Expr::Flwor { clauses: vec![let_clause(&r, pair, &bspan)], ret: Box::new(ret) }, &span);
            }
            _ => {}
        }
    }
    if let Some(body) = module.body.as_mut() {
        if analysis.updating {
            let b = take(body);
            *body = rw.pair(b)?;
        } else {
            rw.simple(body)?;
        }
    }
    Ok(())
}
