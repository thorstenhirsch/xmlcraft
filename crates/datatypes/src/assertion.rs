//! XSD 1.1 assertions on simple types (the `assertion` facet, Part 2 §4.3.13) and the XPath expressions a schema holds.
//!
//! This crate has no XPath engine (layering: the engine is `xmlcraft-query`, above it). A type keeps its assertions as written
//! ([`XPathExpression`]); whoever validates with them hands in an [`AssertionHost`] that evaluates them. [`SimpleType::validate`]
//! leaves assertions out; [`SimpleType::validate_with`] checks them with the host, and without one says the value was not checked
//! ([`ViolationKind::NotChecked`]), never that it is valid.
//!
//! [`SimpleType::validate`]: crate::SimpleType::validate
//! [`SimpleType::validate_with`]: crate::SimpleType::validate_with
//! [`ViolationKind::NotChecked`]: crate::ViolationKind::NotChecked

use std::ops::Range;

/// What an XPath expression of a schema is for: the variables and the context item it is evaluated with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum XPathKind {
    /// The `assertion` facet of a simple type: `$value` is the value, there is no context item.
    Assertion,
    /// `xs:assert` of a complex type: the element is the context item, `$value` its typed value (empty unless it has simple content).
    Assert,
    /// The `test` of an `xs:alternative`: the element (with its attributes, no children) is the context item; there is no `$value`.
    Alternative,
}

/// An XPath expression as a schema wrote it (`test` of `xs:assert`, `xs:assertion` or `xs:alternative`), with its static context.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct XPathExpression {
    pub kind: XPathKind,
    /// The expression.
    pub test: String,
    /// The namespace declarations in scope where it was written: `(prefix, namespace)`; the default namespace is not among them (an
    /// unprefixed name takes [`Self::default_element_namespace`]).
    pub namespaces: Vec<(String, String)>,
    /// The namespace of unprefixed element and type names (`xpathDefaultNamespace`), none for no namespace.
    pub default_element_namespace: Option<String>,
    /// The default is `##targetNamespace` of a document that has no target namespace: when the document is included into one (a
    /// "chameleon" include), the default is that namespace (the schema's builder settles it).
    pub default_is_target_namespace: bool,
    /// The schema document it was written in (an index the schema gives its documents), and where in it: the `test` attribute's value.
    pub document: usize,
    pub span: Range<usize>,
}

/// A value of a built-in atomic type, as an XPath engine is to see it: the type's local name in the XML Schema namespace (`integer`,
/// `date`, `untypedAtomic`, …) and its lexical form (white space normalised). A `QName` or `NOTATION` carries its namespace, and its
/// lexical form is the local part.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypedAtomic {
    pub type_name: &'static str,
    pub lexical: String,
    pub namespace: Option<String>,
}

impl TypedAtomic {
    pub fn untyped(text: &str) -> Self {
        Self { type_name: "untypedAtomic", lexical: text.to_owned(), namespace: None }
    }
}

/// What an evaluation said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Truth {
    True,
    /// False, or a dynamic error (which makes an assertion false and an alternative not selected).
    False,
    /// It could not be decided: no engine, the budget of the run was used up, the document was too large to give it, or the
    /// expression could not be compiled. Never to be taken as valid.
    NotChecked(String),
}

/// Evaluates the assertions of simple types (the `assertion` facet).
pub trait AssertionHost {
    /// The effective boolean value of `expression` (of kind [`XPathKind::Assertion`]) with `$value` bound to `value`.
    fn assertion(&self, expression: &XPathExpression, value: &[TypedAtomic]) -> Truth;
}
