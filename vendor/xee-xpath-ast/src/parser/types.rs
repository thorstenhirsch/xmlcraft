use chumsky::input::{Checkpoint, Cursor, ValueInput};
use chumsky::inspector::Inspector;
use chumsky::{extra::Full, prelude::*};
use xee_xpath_lexer::Token;

use std::borrow::Cow;

use crate::ast::Span;
use crate::error::ParserError;
use crate::Namespaces;

/// XmlCraft patch: how deeply expressions may nest (#217).
///
/// Every nested expression (inside parentheses, a predicate, a function
/// call's arguments, an array or map constructor, an inline function body,
/// or the parts of `if`, `let`, `for`, `some` and `every`) is one level, and
/// so is every type nested in a type (`array(array(…))`).
/// Parsing, and the compiler after it, recurse once per level, so without a
/// limit a deep enough expression overflows the stack and aborts the
/// process. At this depth the whole pipeline (parse, compile, run) still
/// fits in a 2 MiB thread stack in a debug build, with room to spare.
pub const MAX_NESTING_DEPTH: usize = 256;

/// XmlCraft patch: how many tokens an expression may have (#220).
///
/// Every name, literal, operator and bracket is a token (whitespace and
/// comments are not). Expressions that are long without nesting (`1 + 1 + …`,
/// `(1, 1, …)`, `/a/a/…`) make code as deep as they are long, and the
/// compiler recurses through it, so the stack it needs, and the time it takes,
/// grow with the number of tokens; XmlCraft compiles on a stack sized for
/// this many. More is `ParserError::TooLong`.
pub const MAX_EXPRESSION_TOKENS: usize = 30_000;

pub(crate) struct State<'a> {
    pub(crate) namespaces: Cow<'a, Namespaces>,
    /// XmlCraft patch: the number of nested expressions being parsed. Saved
    /// with every checkpoint and restored on backtracking, so a nesting the
    /// parser gives up on is not counted.
    pub(crate) depth: usize,
    /// XmlCraft patch: where the expression first nested deeper than
    /// [`MAX_NESTING_DEPTH`]. Once set, the parse fails with
    /// [`ParserError::NestingTooDeep`], and every later attempt to nest fails
    /// at once, so the parser does not descend again.
    pub(crate) too_deep: Option<Span>,
}

impl<'a> State<'a> {
    pub(crate) fn new(namespaces: Cow<'a, Namespaces>) -> Self {
        State {
            namespaces,
            depth: 0,
            too_deep: None,
        }
    }

    /// The error for an expression nested too deeply, if it was.
    pub(crate) fn nesting_error(&self) -> Option<ParserError> {
        self.too_deep.map(|span| ParserError::NestingTooDeep {
            span,
            limit: MAX_NESTING_DEPTH,
        })
    }
}

impl<'src, I: Input<'src>> Inspector<'src, I> for State<'_> {
    type Checkpoint = usize;
    #[inline(always)]
    fn on_token(&mut self, _: &I::Token) {}
    #[inline(always)]
    fn on_save<'parse>(&self, _: &Cursor<'src, 'parse, I>) -> usize {
        self.depth
    }
    #[inline(always)]
    fn on_rewind<'parse>(&mut self, marker: &Checkpoint<'src, 'parse, I, usize>) {
        self.depth = *marker.inspector();
    }
}

pub(crate) type Extra<'a> = Full<ParserError, State<'a>, ()>;

pub(crate) type BoxedParser<'a, I, T> = Boxed<'a, 'a, I, T, Extra<'a>>;

/// XmlCraft patch: `inner` as one level of nesting (see
/// [`MAX_NESTING_DEPTH`]). Entering counts a level and leaving after a
/// success uncounts it; after a failure the backtracking that follows
/// restores the depth from its checkpoint. Past the limit the entry fails and
/// records where.
pub(crate) fn nested<'a, I, O>(
    inner: impl Parser<'a, I, O, Extra<'a>> + 'a,
) -> BoxedParser<'a, I, O>
where
    I: ValueInput<'a, Token = Token<'a>, Span = Span>,
{
    let enter = empty().try_map_with(|(), extra| {
        let span: Span = extra.span();
        let state: &mut State = extra.state();
        if state.too_deep.is_none() {
            state.depth = state.depth.saturating_add(1);
            if state.depth <= MAX_NESTING_DEPTH {
                return Ok(());
            }
            state.too_deep = Some(span);
        }
        Err(ParserError::NestingTooDeep {
            span,
            limit: MAX_NESTING_DEPTH,
        })
    });
    // `try_map_with`, not `map_with`: chumsky skips `map_with` where the
    // output is not wanted (`then_ignore` is such a place), and the level
    // would never be uncounted; `try_map_with` always runs.
    let leave = empty().try_map_with(|(), extra| {
        let state: &mut State = extra.state();
        state.depth = state.depth.saturating_sub(1);
        Ok::<(), ParserError>(())
    });
    enter.ignore_then(inner).then_ignore(leave).boxed()
}
