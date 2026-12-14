// XmlCraft patch (#220): deep code without a deep stack.
//
// The code the converters make is as deep as an expression is long, not only
// as deep as it nests: every operand of `1 + 1 + …`, every item of `(1, 1, …)`
// and every predicate of `a[1][1]…` wraps the code before it in one more
// `Let`, `Map` or `Filter`. Cloning it (`Bindings::expr`), compiling it and
// dropping it recursed once per level, and about 2,000 levels overflowed a
// 2 MiB thread stack and aborted the process. Cloning and compiling now run
// each level on a stack with room left (a new segment once less than
// `RED_ZONE` is left), and `Binding`s and the code `compile_xpath` is given are
// taken apart with a work list instead of recursively.
//
// On wasm32 the stack left cannot be measured, and stacker would allocate a
// new segment for every level, so there the recursion stays on the one stack
// and its size limits the depth (the caller's limits, such as the parser's
// `MAX_EXPRESSION_TOKENS`, keep within it).

use crate::ir::{Expr, ExprS};

/// The stack each level may use before the next one gets a new segment.
#[cfg(not(target_arch = "wasm32"))]
const RED_ZONE: usize = 128 * 1024;

/// The size of each new segment.
#[cfg(not(target_arch = "wasm32"))]
const SEGMENT: usize = 2 * 1024 * 1024;

/// `f()` with at least `RED_ZONE` bytes of stack left.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_room<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, SEGMENT, f)
}

/// `f()` (see the module comment for wasm32).
#[cfg(target_arch = "wasm32")]
pub(crate) fn with_room<R>(f: impl FnOnce() -> R) -> R {
    f()
}

impl Clone for Expr {
    fn clone(&self) -> Self {
        with_room(|| match self {
            Expr::Atom(x) => Expr::Atom(x.clone()),
            Expr::Let(x) => Expr::Let(x.clone()),
            Expr::If(x) => Expr::If(x.clone()),
            Expr::Binary(x) => Expr::Binary(x.clone()),
            Expr::Unary(x) => Expr::Unary(x.clone()),
            Expr::FunctionDefinition(x) => Expr::FunctionDefinition(x.clone()),
            Expr::FunctionCall(x) => Expr::FunctionCall(x.clone()),
            Expr::Lookup(x) => Expr::Lookup(x.clone()),
            Expr::WildcardLookup(x) => Expr::WildcardLookup(x.clone()),
            Expr::Step(x) => Expr::Step(x.clone()),
            Expr::Deduplicate(x) => Expr::Deduplicate(x.clone()),
            Expr::Map(x) => Expr::Map(x.clone()),
            Expr::Filter(x) => Expr::Filter(x.clone()),
            Expr::PatternPredicate(x) => Expr::PatternPredicate(x.clone()),
            Expr::Quantified(x) => Expr::Quantified(x.clone()),
            Expr::Cast(x) => Expr::Cast(x.clone()),
            Expr::Castable(x) => Expr::Castable(x.clone()),
            Expr::InstanceOf(x) => Expr::InstanceOf(x.clone()),
            Expr::Treat(x) => Expr::Treat(x.clone()),
            Expr::MapConstructor(x) => Expr::MapConstructor(x.clone()),
            Expr::ArrayConstructor(x) => Expr::ArrayConstructor(x.clone()),
            Expr::XmlName(x) => Expr::XmlName(x.clone()),
            Expr::XmlDocument(x) => Expr::XmlDocument(x.clone()),
            Expr::XmlElement(x) => Expr::XmlElement(x.clone()),
            Expr::XmlAttribute(x) => Expr::XmlAttribute(x.clone()),
            Expr::XmlNamespace(x) => Expr::XmlNamespace(x.clone()),
            Expr::XmlText(x) => Expr::XmlText(x.clone()),
            Expr::XmlComment(x) => Expr::XmlComment(x.clone()),
            Expr::XmlProcessingInstruction(x) => Expr::XmlProcessingInstruction(x.clone()),
            Expr::XmlAppend(x) => Expr::XmlAppend(x.clone()),
            Expr::ApplyTemplates(x) => Expr::ApplyTemplates(x.clone()),
            Expr::CopyShallow(x) => Expr::CopyShallow(x.clone()),
            Expr::CopyDeep(x) => Expr::CopyDeep(x.clone()),
        })
    }
}

/// Drop `expr` without recursing: the expressions it holds are moved to a work
/// list and dropped from there, each once its own have been moved out.
pub(crate) fn dismantle(expr: Expr) {
    let mut work = vec![expr];
    while let Some(expr) = work.pop() {
        let mut hold = |e: Box<ExprS>| work.push(e.value);
        match expr {
            Expr::Let(x) => {
                hold(x.var_expr);
                hold(x.return_expr);
            }
            Expr::If(x) => {
                hold(x.then);
                hold(x.else_);
            }
            Expr::FunctionDefinition(x) => hold(x.body),
            Expr::Deduplicate(x) => hold(x),
            Expr::Map(x) => hold(x.return_expr),
            Expr::Filter(x) => hold(x.return_expr),
            Expr::PatternPredicate(x) => hold(x.expr),
            Expr::Quantified(x) => hold(x.satisifies_expr),
            // (The others hold no expressions.)
            _ => {}
        }
    }
}

/// Takes `expr` apart without recursing when it is dropped (see [`dismantle`]).
pub(crate) struct Dismantled(pub(crate) ExprS);

impl Drop for Dismantled {
    fn drop(&mut self) {
        let placeholder = Expr::Atom(crate::ir::AtomS::new(
            crate::ir::Atom::Const(crate::ir::Const::EmptySequence),
            (0..0).into(),
        ));
        dismantle(std::mem::replace(&mut self.0.value, placeholder));
    }
}
