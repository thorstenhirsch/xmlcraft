//! Where the rule that a problem breaks is declared, so that a reader can be taken there. Only what is known is said: a rule of the
//! language itself (a built-in type, a well-formed name) and a component that is not written in a text have no declaration.

use std::ops::Range;

/// A place in a schema document or a DTD: which text, and the bytes of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    /// The text: an index into the locations of the texts the rules were read from ([`crate::SchemaCheck::sources`] for a schema; for a
    /// DTD, 0 is the document itself and the others are its external texts, as in [`crate::Problems::sources`]).
    pub document: usize,
    /// The declaration (the whole element of a schema, or the declaration of a DTD) as byte offsets of that text.
    pub range: Range<usize>,
}

impl Declaration {
    /// `None` for a range that holds nothing: a component that is not written anywhere.
    pub(crate) fn new(document: usize, range: &Range<usize>) -> Option<Self> {
        (!range.is_empty()).then(|| Self { document, range: range.clone() })
    }
}
