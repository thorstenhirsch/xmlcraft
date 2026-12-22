use chumsky::input::ValueInput;
use chumsky::prelude::SimpleSpan as Span;
use chumsky::util::MaybeRef;
use xee_xpath_lexer::Token;

use crate::ast;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ParserError {
    ExpectedFound {
        span: Span,
    },
    UnknownPrefix {
        span: Span,
        prefix: String,
    },
    Reserved {
        span: Span,
        name: String,
    },
    ArityOverflow {
        span: Span,
    },
    UnknownType {
        span: Span,
        name: ast::Name,
    },
    IllegalFunctionInPattern {
        span: Span,
        name: ast::Name,
    },
    /// XmlCraft patch: the expression nests deeper than `limit` levels (#217).
    NestingTooDeep {
        span: Span,
        limit: usize,
    },
    /// XmlCraft patch: the expression has more than `limit` tokens (#220).
    TooLong {
        span: Span,
        limit: usize,
    },
    /// XmlCraft patch: a `schema-element()` or `schema-attribute()` test. There
    /// is no schema here to declare what it names.
    SchemaTest {
        span: Span,
    },
}

impl ParserError {
    pub fn span(&self) -> Span {
        match self {
            Self::ExpectedFound { span, .. } => *span,
            Self::UnknownPrefix { span, .. } => *span,
            Self::Reserved { span, .. } => *span,
            Self::ArityOverflow { span } => *span,
            Self::UnknownType { span, .. } => *span,
            Self::IllegalFunctionInPattern { span, .. } => *span,
            Self::NestingTooDeep { span, .. } => *span,
            Self::TooLong { span, .. } => *span,
            Self::SchemaTest { span } => *span,
        }
    }

    pub fn adjust(mut self, start: usize) -> Self {
        use ParserError::*;
        let span = match &mut self {
            ExpectedFound { span } => span,
            UnknownPrefix { span, .. } => span,
            Reserved { span, .. } => span,
            ArityOverflow { span } => span,
            UnknownType { span, .. } => span,
            IllegalFunctionInPattern { span, .. } => span,
            NestingTooDeep { span, .. } => span,
            TooLong { span, .. } => span,
            SchemaTest { span } => span,
        };
        // XmlCraft patch: saturating, so no offset can overflow.
        *span = Span::new(
            span.start.saturating_add(start),
            span.end.saturating_add(start),
        );
        self
    }
}

impl<'a, I, L> chumsky::error::LabelError<'a, I, L> for ParserError
where
    I: ValueInput<'a, Token = Token<'a>, Span = Span>,
{
    // we don't do anything with expected and found, instead just retaining
    // the span. This is because these contain tokens with a lifetime, and
    // having a lifetime for the ParserError turns out open up a world of trouble
    // as soon as we want to build on it in the XSLT parser. We also don't
    // have a good way to turn a logos token into a human-readable string, so
    // we couldn't really construct good error messages anyway.
    fn expected_found<E: IntoIterator<Item = L>>(
        _expected: E,
        _found: Option<MaybeRef<'a, I::Token>>,
        span: I::Span,
    ) -> Self {
        Self::ExpectedFound { span }
    }
}

impl<'a, I> chumsky::error::Error<'a, I> for ParserError
where
    I: ValueInput<'a, Token = Token<'a>, Span = Span>,
{
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (
                ParserError::ExpectedFound { span: span_a },
                ParserError::ExpectedFound { span: _ },
            ) => ParserError::ExpectedFound { span: span_a },
            (ParserError::ExpectedFound { .. }, a) => a,
            (a, ParserError::ExpectedFound { .. }) => a,
            (a, _) => a,
        }
    }
}
