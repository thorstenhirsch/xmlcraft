//! A schema as it was written (the full syntax of the specification, without annotations), from either syntax, with `externalRef` and
//! `include` already replaced by what they name. Names are resolved and datatypes are checked.

use std::ops::Range;
use std::sync::Arc;

use crate::datatype::{Context, Datatype};
use crate::name::NameClass;

/// Where something was written: the number of the document and the byte range in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Loc {
    pub doc: u32,
    pub start: usize,
    pub end: usize,
}

impl Loc {
    pub(crate) fn new(doc: u32, range: Range<usize>) -> Self {
        Self { doc, start: range.start, end: range.end }
    }

    pub(crate) fn span(self) -> Range<usize> {
        self.start..self.end
    }
}

#[derive(Debug)]
pub(crate) struct Pat {
    pub kind: PatKind,
    pub loc: Loc,
}

#[derive(Debug)]
pub(crate) enum PatKind {
    /// An element pattern. `id` tells the patterns apart, so one that is reached by two references is one element definition.
    Element {
        id: u32,
        name: NameClass,
        content: Vec<Pat>,
    },
    Attribute {
        name: NameClass,
        content: Option<Box<Pat>>,
    },
    Group(Vec<Pat>),
    Interleave(Vec<Pat>),
    Choice(Vec<Pat>),
    Optional(Vec<Pat>),
    ZeroOrMore(Vec<Pat>),
    OneOrMore(Vec<Pat>),
    List(Vec<Pat>),
    Mixed(Vec<Pat>),
    Ref(String),
    ParentRef(String),
    Empty,
    Text,
    NotAllowed,
    Value {
        datatype: Arc<Datatype>,
        literal: String,
        context: Context,
    },
    Data {
        datatype: Arc<Datatype>,
        except: Option<Box<Pat>>,
    },
    Grammar(Vec<Item>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Combine {
    Choice,
    Interleave,
}

/// What a grammar holds.
#[derive(Debug)]
pub(crate) enum Item {
    Start { combine: Option<Combine>, pattern: Pat, loc: Loc },
    Define { name: String, combine: Option<Combine>, patterns: Vec<Pat>, loc: Loc },
    Div(Vec<Item>),
}
