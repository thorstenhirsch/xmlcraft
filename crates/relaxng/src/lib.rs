#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! xmlcraft-relaxng: RELAX NG validation.
//!
//! - **Layer:** L3, no UI and no I/O (the documents a schema includes come from a [`Loader`] the caller gives, or from the resolver
//!   through [`ResolvingLoader`]), so it compiles for the web too.
//! - [`compile`] reads a schema in the XML or the compact syntax, with `include`, `externalRef` and overrides, simplifies it as the
//!   OASIS specification says, checks its restrictions, and gives a [`Schema`] or the reasons why it is not a correct schema.
//! - [`Schema::validate`] validates a parsed document with James Clark's derivative algorithm and says what was expected where.
//! - The datatype libraries are the built-in one (`string`, `token`), the XML Schema datatypes (from `xmlcraft-datatypes`) and the
//!   ID, IDREF and IDREFS of the DTD compatibility specification.
//! - Everything is bounded: the documents and their bytes, how deeply patterns nest, the number of patterns, the work of one
//!   validation and the number of problems. A schema or a document past a bound is refused with a message, never a crash.

mod ast;
mod at;
mod compact;
mod datatype;
mod derive;
mod entities;
mod expect;
pub mod highlight;
mod load;
mod name;
mod outline;
mod resolving;
mod restrict;
mod simplify;
mod store;
mod validate;
mod xml;

pub use at::{Allowed, AllowedAttribute, AllowedElement, MAX_ALLOWED, Needs, Spot};
pub use load::{Loaded, Loader, MAX_DOCUMENTS, MAX_TOTAL_BYTES, NoLoader};
pub use resolving::ResolvingLoader;
pub use validate::MAX_PROBLEMS;

use std::ops::Range;

/// The namespace of the XML syntax of RELAX NG.
pub const NAMESPACE: &str = "http://relaxng.org/ns/structure/1.0";

/// The datatype library of XML Schema Part 2.
pub const XSD_DATATYPES: &str = "http://www.w3.org/2001/XMLSchema-datatypes";

/// The datatype library of the DTD compatibility specification.
pub const COMPATIBILITY_DATATYPES: &str = "http://relaxng.org/ns/compatibility/datatypes/1.0";

/// How a schema is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Xml,
    Compact,
}

impl Syntax {
    /// The syntax of a schema document named `name` with `text`: a `.rnc` name is the compact syntax, a `.rng` one the XML syntax,
    /// and otherwise it is the XML syntax when the text starts with a `<`.
    pub fn of(name: &str, text: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".rnc") {
            Self::Compact
        } else if lower.ends_with(".rng") || text.trim_start_matches('\u{feff}').trim_start().starts_with('<') {
            Self::Xml
        } else {
            Self::Compact
        }
    }
}

/// Something wrong with a schema (or with one of the documents it includes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    /// The document it is in: its location as the loader gave it (the one that was compiled has the location it was given).
    pub location: String,
    /// Where it is, as a byte range of that document.
    pub span: Range<usize>,
    pub message: String,
}

/// A problem found while validating a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Where it is, as a byte range of the document.
    pub span: Range<usize>,
    pub message: String,
    pub kind: ProblemKind,
}

/// What a [`Problem`] is about, for what could put it right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// An element that cannot be where it is (the span is its name).
    Element,
    /// An element whose content lacks something (the span is its end tag, or its name).
    Incomplete,
    /// An attribute that is not allowed (the span is the attribute).
    Attribute,
    /// A value of an attribute that is not allowed (the span is the attribute).
    AttributeValue,
    /// A start tag that lacks a required attribute (the span is the element's name).
    MissingAttribute,
    /// Text that is not a value the element takes (the span is the text).
    Text,
    Other,
}

impl ProblemKind {
    /// A short name, to pass on with the message.
    pub fn key(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Incomplete => "incomplete",
            Self::Attribute => "attribute",
            Self::AttributeValue => "value",
            Self::MissingAttribute => "missing-attribute",
            Self::Text => "text",
            Self::Other => "other",
        }
    }
}

/// The result of compiling a schema.
pub struct Compiled {
    /// The schema, when it is a correct one.
    pub schema: Option<Schema>,
    /// What is wrong with it (nothing for a correct schema).
    pub errors: Vec<SchemaError>,
    /// The documents that were read besides the compiled one, as their locations.
    pub read: Vec<String>,
}

/// A compiled schema.
pub struct Schema {
    pub(crate) grammar: simplify::Grammar,
}

// (The grammar itself is large and of no use in a log.)
impl std::fmt::Debug for Schema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Schema").field("elements", &self.grammar.elements.len()).finish_non_exhaustive()
    }
}

/// Compile the schema `text` (which was read from `location`) written in `syntax`. The documents it includes are read through `loader`.
pub fn compile(text: &str, location: &str, syntax: Syntax, loader: &mut dyn Loader) -> Compiled {
    let mut reading = load::Reading::new(loader);
    let top = reading.read_main(text, location, syntax);
    let mut read: Vec<String> = reading.documents.iter().skip(1).map(|d| d.location.clone()).collect();
    read.dedup();
    let locations: Vec<String> = reading.documents.iter().map(|d| d.location.clone()).collect();
    if !reading.errors.is_empty() {
        return Compiled { schema: None, errors: reading.errors, read };
    }
    let Some(top) = top else {
        return Compiled {
            schema: None,
            errors: vec![SchemaError { location: location.to_owned(), span: 0..0, message: "the schema is empty".to_owned() }],
            read,
        };
    };
    match simplify::simplify(&top, &locations).and_then(|mut grammar| {
        restrict::check(&grammar, &locations)?;
        restrict::finish_ids(&mut grammar);
        Ok(grammar)
    }) {
        Ok(grammar) => Compiled { schema: Some(Schema { grammar }), errors: Vec::new(), read },
        Err(errors) => Compiled { schema: None, errors, read },
    }
}

/// What is wrong with the text of a schema in the compact syntax as text: its tokens, its grammar, its namespace prefixes and
/// datatypes. The documents it names are not read, and the schema is neither simplified nor checked against the restrictions, which
/// [`compile`] does. It is what is shown while the text is typed.
pub fn compact_syntax_errors(text: &str) -> Vec<SchemaError> {
    let mut none = NoLoader;
    let mut reading = load::Reading::new(&mut none);
    reading.syntax_only = true;
    reading.read_main(text, "", Syntax::Compact);
    reading.errors
}

impl Schema {
    /// The validity problems of the document whose syntax tree is `root`, in the order of the document. The document is expected to be
    /// well-formed; one that is not is validated as far as the tree goes.
    pub fn validate(&self, root: &xmlcraft_syntax::SyntaxNode) -> Vec<Problem> {
        validate::validate(&self.grammar, root)
    }

    /// The schema in its simple form, written out: schemas with the same patterns give the same text, in whatever syntax they are.
    /// The conformance run compares the two syntaxes with it.
    #[doc(hidden)]
    pub fn simple_form(&self) -> String {
        outline::simple_form(&self.grammar)
    }
}

#[cfg(test)]
mod tests;
