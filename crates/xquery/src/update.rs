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
use crate::compile::CompileError;
use crate::parse::{ANNOTATION_NS, FN_NS};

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
