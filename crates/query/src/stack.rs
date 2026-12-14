//! Compiling on a stack sized for what is compiled (#220).
//!
//! The engine's compiler recurses through the code an expression makes, and that code is as deep as the expression is long, not
//! only as deep as it nests: `1 + 1 + …`, `(1, 1, …)`, `/a/a/…` and a template of many instructions each make a chain of bindings
//! one level per operand. About 2,000 operators overflowed a 2 MiB thread stack (the size of the validator's and the debugger's
//! worker threads) and aborted the process. The parser refuses expressions of more than [`MAX_EXPRESSION_TOKENS`] tokens, and
//! parsing, compiling and dropping what was built run here on a stack of [`STACK_PER_UNIT`] bytes for each token (or, in a
//! stylesheet, each instruction, attribute and text) on top of [`STACK_BASE`]: the deepest the code can get fits with room to spare.
//! The worst form measured (a chain of unions in XmlCraft's debug build) took about 1.4 KiB a token; `tests/long.rs` runs every
//! form at the limit on a 2 MiB thread.
//!
//! The stack is only grown when the thread's own has less left than that (`stacker::maybe_grow`). On native targets the new stack
//! is mapped memory with a guard page, which the system commits only as it is used. On `wasm32` it is allocated from the heap
//! without a guard page, so there the bound is all that protects it (stacker cannot tell how much stack is left on wasm32, so every
//! compile gets its own stack there).

use xee_xpath_ast::MAX_EXPRESSION_TOKENS;

/// The stack every compile gets, whatever its size.
pub(crate) const STACK_BASE: usize = 1024 * 1024;

/// The stack for each token of an expression (or unit of a stylesheet declaration, see [`crate::transform`]).
pub(crate) const STACK_PER_UNIT: usize = 4 * 1024;

/// How many tokens `expression` has, counting at most one past [`MAX_EXPRESSION_TOKENS`] (the parser reads no further).
pub(crate) fn tokens(expression: &str) -> usize {
    xee_xpath_lexer::lexer(expression).take(MAX_EXPRESSION_TOKENS.saturating_add(1)).count()
}

/// `f()` on a stack big enough to compile something of `units` tokens (at most [`MAX_EXPRESSION_TOKENS`] of them count).
pub(crate) fn with_stack_for<R>(units: usize, f: impl FnOnce() -> R) -> R {
    let size = STACK_BASE.saturating_add(units.min(MAX_EXPRESSION_TOKENS).saturating_mul(STACK_PER_UNIT));
    with_stack(size, f)
}

/// `f()` on a stack big enough to compile `expression`.
pub(crate) fn for_expression<R>(expression: &str, f: impl FnOnce() -> R) -> R {
    with_stack_for(tokens(expression), f)
}

/// `f()` on a stack with at least `bytes` left: the thread's own when it has that much, a new one otherwise. For a compiler whose
/// recursion is bounded by the size of its input (XmlCraft's XQuery runs its compile on one sized for the query).
pub fn with_stack<R>(bytes: usize, f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(bytes, bytes, f)
}
