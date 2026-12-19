//! A schema document as it is written: the declarations and definitions of one `xs:schema` element, with where each was written.
//!
//! This is the document, not the schema: references are names (`QName`s with their namespaces resolved) that nothing has looked up yet,
//! and anything that could not be read is left out (and was reported). Putting the documents of a schema together, looking the names
//! up and checking the constraints between components is the next step.

use std::ops::Range;

pub use xmlcraft_datatypes::XPathExpression;

pub type Span = Range<usize>;

/// An expanded name: a namespace name (none for no namespace) and a local part.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QName {
    pub namespace: Option<String>,
    pub local: String,
}

impl QName {
    pub fn new(namespace: Option<&str>, local: &str) -> Self {
        Self { namespace: namespace.map(str::to_owned), local: local.to_owned() }
    }
}

impl std::fmt::Display for QName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.namespace {
            Some(ns) => write!(f, "{{{ns}}}{}", self.local),
            None => f.write_str(&self.local),
        }
    }
}

/// A reference to a component by name, with where the name was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QRef {
    pub name: QName,
    pub span: Span,
}

/// The namespace declarations in scope where a value was written, for the values that hold qualified names (the enumeration of a
/// `QName` type, a default).
pub type Namespaces = Vec<(Option<String>, String)>;

/// `qualified` or `unqualified`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Qualified,
    Unqualified,
}

/// The `block`, `final`, `blockDefault` and `finalDefault` attributes: which derivations (and substitutions) they stop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DerivationSet {
    pub extension: bool,
    pub restriction: bool,
    pub substitution: bool,
    pub list: bool,
    pub union: bool,
}

impl DerivationSet {
    pub const ALL: Self = Self { extension: true, restriction: true, substitution: true, list: true, union: true };

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Documentation {
    pub source: Option<String>,
    pub lang: Option<String>,
    pub text: String,
}

/// An `xs:annotation`: what is meant for people. (`xs:appinfo` is read for its place only.)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Annotation {
    pub documentation: Vec<Documentation>,
    pub appinfo: usize,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct SchemaDocument {
    /// Where the document was read from (what `schemaLocation`s are relative to).
    pub location: String,
    pub span: Span,
    pub target_namespace: Option<String>,
    pub element_form_default: Form,
    pub attribute_form_default: Form,
    pub block_default: DerivationSet,
    pub final_default: DerivationSet,
    pub version: Option<String>,
    pub id: Option<String>,
    pub annotations: Vec<Annotation>,
    /// The includes, imports, redefinitions and the top-level declarations, in the order they were written.
    pub items: Vec<Item>,
    /// The XSD 1.1 constructs of the document (read as 1.1) that are not supported yet: what each is and where. They are left out of
    /// the model; a document validated against the schema is told that it was not fully checked.
    /// XSD 1.1 `defaultOpenContent`.
    pub default_open_content: Option<OpenContentDef>,
    /// XSD 1.1 `defaultAttributes`: the attribute group the complex types of the document have.
    pub default_attributes: Option<AttributeGroupRef>,
    pub unsupported: Vec<Unsupported>,
}

/// A construct of XSD 1.1 that the schema uses and that is not supported yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// What it is, for messages (`xs:assert`, the attribute `notQName`, …).
    pub what: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Item {
    Include(Include),
    Import(Import),
    Redefine(Redefine),
    /// XSD 1.1 `xs:override`: its children replace the definitions of the same kind and name in the documents it reaches.
    Override(Redefine),
    SimpleType(SimpleTypeDef),
    ComplexType(ComplexTypeDef),
    Group(GroupDef),
    AttributeGroup(AttributeGroupDef),
    Element(ElementDecl),
    Attribute(AttributeDecl),
    Notation(NotationDef),
}

#[derive(Clone, Debug)]
pub struct Include {
    pub schema_location: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub namespace: Option<String>,
    pub schema_location: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Redefine {
    pub schema_location: String,
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct SimpleTypeDef {
    pub name: Option<String>,
    pub final_: Option<DerivationSet>,
    pub kind: SimpleTypeKind,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

#[derive(Clone, Debug)]
pub enum SimpleTypeKind {
    Restriction {
        base: Option<QRef>,
        inline_base: Option<Box<SimpleTypeDef>>,
        facets: Vec<FacetDef>,
        /// XSD 1.1 `assertion` facets, in the order written.
        assertions: Vec<XPathExpression>,
    },
    List {
        item_type: Option<QRef>,
        inline_item: Option<Box<SimpleTypeDef>>,
    },
    Union {
        member_types: Vec<QRef>,
        inline_members: Vec<SimpleTypeDef>,
    },
    /// The definition has none of the three (it was reported).
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FacetKind {
    MinExclusive,
    MinInclusive,
    MaxExclusive,
    MaxInclusive,
    TotalDigits,
    FractionDigits,
    Length,
    MinLength,
    MaxLength,
    Enumeration,
    WhiteSpace,
    Pattern,
    /// XSD 1.1.
    ExplicitTimezone,
}

impl FacetKind {
    pub fn from_local(local: &str) -> Option<Self> {
        Some(match local {
            "minExclusive" => Self::MinExclusive,
            "minInclusive" => Self::MinInclusive,
            "maxExclusive" => Self::MaxExclusive,
            "maxInclusive" => Self::MaxInclusive,
            "totalDigits" => Self::TotalDigits,
            "fractionDigits" => Self::FractionDigits,
            "length" => Self::Length,
            "minLength" => Self::MinLength,
            "maxLength" => Self::MaxLength,
            "enumeration" => Self::Enumeration,
            "whiteSpace" => Self::WhiteSpace,
            "pattern" => Self::Pattern,
            "explicitTimezone" => Self::ExplicitTimezone,
            _ => return None,
        })
    }

    pub fn local(self) -> &'static str {
        match self {
            Self::MinExclusive => "minExclusive",
            Self::MinInclusive => "minInclusive",
            Self::MaxExclusive => "maxExclusive",
            Self::MaxInclusive => "maxInclusive",
            Self::TotalDigits => "totalDigits",
            Self::FractionDigits => "fractionDigits",
            Self::Length => "length",
            Self::MinLength => "minLength",
            Self::MaxLength => "maxLength",
            Self::Enumeration => "enumeration",
            Self::WhiteSpace => "whiteSpace",
            Self::Pattern => "pattern",
            Self::ExplicitTimezone => "explicitTimezone",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FacetDef {
    pub kind: FacetKind,
    pub value: String,
    pub fixed: bool,
    /// The namespace declarations at the facet (the value of an enumeration of qualified names is read with them).
    pub namespaces: Namespaces,
    pub span: Span,
    pub value_span: Span,
}

#[derive(Clone, Debug)]
pub struct ComplexTypeDef {
    pub name: Option<String>,
    pub abstract_: Option<bool>,
    pub mixed: Option<bool>,
    pub block: Option<DerivationSet>,
    pub final_: Option<DerivationSet>,
    pub content: ComplexContentDef,
    /// XSD 1.1 `openContent`, of the type or of its `complexContent` derivation.
    pub open_content: Option<Box<OpenContentDef>>,
    /// XSD 1.1 `defaultAttributesApply` (absent: true).
    pub default_attributes_apply: Option<bool>,
    /// XSD 1.1 `xs:assert`s of the type (of its derivation), in the order written.
    pub asserts: Vec<XPathExpression>,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

/// XSD 1.1 `targetNamespace` of a local element or attribute declaration.
#[derive(Clone, Debug)]
pub struct LocalNamespace {
    /// `None`: written empty, no namespace.
    pub namespace: Option<String>,
    /// It is inside a `restriction` (of a type other than `xs:anyType`) of the nearest complex type, where it may differ from the
    /// namespace of the document (checked when that is known: a document without one takes its includer's).
    pub in_restriction: bool,
    /// The value of the attribute.
    pub span: Span,
}

/// How an open content lets in the elements of its wildcard (XSD 1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenContentMode {
    /// None: the type has no open content (only `openContent`).
    None,
    /// Anywhere among the elements of the content model.
    Interleave,
    /// After them.
    Suffix,
}

/// XSD 1.1 `openContent`, or the `defaultOpenContent` of a schema document.
#[derive(Clone, Debug)]
pub struct OpenContentDef {
    pub mode: OpenContentMode,
    /// `appliesToEmpty` (of `defaultOpenContent`; false for `openContent`).
    pub applies_to_empty: bool,
    /// The `any` it holds; none with the mode none (or when it was left out, which was reported).
    pub wildcard: Option<Wildcard>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DerivationMethod {
    Restriction,
    Extension,
}

#[derive(Clone, Debug)]
pub enum ComplexContentDef {
    /// A model group and attributes written straight in the type: a restriction of `xs:anyType`.
    Implicit { particle: Option<Particle>, attributes: AttributeUses },
    /// `xs:simpleContent`: a simple type with attributes.
    Simple {
        method: DerivationMethod,
        base: Option<QRef>,
        /// The simple type that a restriction applies the facets to.
        inline_base: Option<Box<SimpleTypeDef>>,
        facets: Vec<FacetDef>,
        /// XSD 1.1 `assertion` facets of the restriction of the simple content.
        assertions: Vec<XPathExpression>,
        attributes: AttributeUses,
    },
    /// `xs:complexContent`: a complex type derived from another.
    Complex { method: DerivationMethod, base: Option<QRef>, mixed: Option<bool>, particle: Option<Particle>, attributes: AttributeUses },
}

/// The attribute declarations, references to attribute groups and the attribute wildcard of a type or an attribute group.
#[derive(Clone, Debug, Default)]
pub struct AttributeUses {
    pub attributes: Vec<AttributeDecl>,
    pub groups: Vec<AttributeGroupRef>,
    pub wildcard: Option<Box<Wildcard>>,
}

#[derive(Clone, Debug)]
pub struct AttributeGroupRef {
    pub reference: QRef,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeUse {
    Optional,
    Required,
    Prohibited,
}

#[derive(Clone, Debug)]
pub struct ValueConstraint {
    pub value: String,
    pub namespaces: Namespaces,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct AttributeDecl {
    pub name: Option<String>,
    pub reference: Option<QRef>,
    pub type_name: Option<QRef>,
    pub inline_type: Option<Box<SimpleTypeDef>>,
    pub use_: Option<AttributeUse>,
    pub default: Option<ValueConstraint>,
    pub fixed: Option<ValueConstraint>,
    pub form: Option<Form>,
    /// XSD 1.1 `targetNamespace` of a local declaration.
    pub target_namespace: Option<LocalNamespace>,
    /// XSD 1.1 `inheritable`.
    pub inheritable: Option<bool>,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

#[derive(Clone, Debug)]
pub struct AttributeGroupDef {
    pub name: Option<String>,
    pub uses: AttributeUses,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

/// `maxOccurs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaxOccurs {
    Bounded(u32),
    Unbounded,
}

#[derive(Clone, Debug)]
pub struct Particle {
    pub min_occurs: u32,
    pub max_occurs: MaxOccurs,
    pub term: Term,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Term {
    Element(Box<ElementDecl>),
    GroupRef(QRef),
    Sequence(Vec<Particle>),
    Choice(Vec<Particle>),
    All(Vec<Particle>),
    Any(Wildcard),
}

#[derive(Clone, Debug)]
pub enum InlineType {
    Simple(SimpleTypeDef),
    Complex(ComplexTypeDef),
}

#[derive(Clone, Debug)]
pub struct ElementDecl {
    pub name: Option<String>,
    pub reference: Option<QRef>,
    pub type_name: Option<QRef>,
    pub inline_type: Option<Box<InlineType>>,
    pub substitution_group: Option<QRef>,
    pub default: Option<ValueConstraint>,
    pub fixed: Option<ValueConstraint>,
    pub nillable: Option<bool>,
    pub abstract_: Option<bool>,
    pub block: Option<DerivationSet>,
    pub final_: Option<DerivationSet>,
    pub form: Option<Form>,
    /// XSD 1.1 `targetNamespace` of a local declaration.
    pub target_namespace: Option<LocalNamespace>,
    pub identity_constraints: Vec<IdentityConstraintDef>,
    /// XSD 1.1 `xs:alternative`s (conditional type assignment), in the order written.
    pub alternatives: Vec<AlternativeDef>,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

/// An XSD 1.1 `xs:alternative` of an element declaration.
#[derive(Clone, Debug)]
pub struct AlternativeDef {
    /// The `test`; none for an alternative that is always taken (the default type, when it is the last).
    pub test: Option<XPathExpression>,
    pub type_name: Option<QRef>,
    pub inline_type: Option<Box<InlineType>>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityKind {
    Unique,
    Key,
    Keyref,
}

#[derive(Clone, Debug)]
pub struct IdentityConstraintDef {
    pub kind: IdentityKind,
    pub name: Option<String>,
    /// XSD 1.1: `ref`, the named identity constraint this one is (it then has no name, selector or fields of its own).
    pub reference: Option<QRef>,
    pub refer: Option<QRef>,
    pub selector: Option<ConstraintPathDef>,
    pub fields: Vec<ConstraintPathDef>,
    /// The namespace declarations at the constraint (the XPath expressions are read with them).
    pub namespaces: Namespaces,
    pub span: Span,
    pub name_span: Span,
}

/// The `xpath` of an `xs:selector` or an `xs:field`, with the namespace its unprefixed element names are in.
#[derive(Clone, Debug)]
pub struct ConstraintPathDef {
    pub xpath: String,
    /// Where the value of `xpath` is written.
    pub span: Span,
    /// XSD 1.1 `xpathDefaultNamespace` (the element's own, or the schema's), resolved: the namespace of unprefixed element names;
    /// none for no namespace (always so in XSD 1.0).
    pub default_namespace: Option<String>,
    /// The default is `##targetNamespace` of a document without a target namespace: a chameleon include gives it the including one.
    pub default_is_target_namespace: bool,
}

#[derive(Clone, Debug)]
pub struct GroupDef {
    pub name: Option<String>,
    /// The model group; its occurrence is always one.
    pub content: Option<Particle>,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}

/// One of the tokens of a wildcard's `namespace` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamespaceToken {
    Uri(String),
    /// `##local`: no namespace.
    Local,
    /// `##targetNamespace`.
    TargetNamespace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamespaceConstraint {
    /// `##any`
    Any,
    /// `##other`: any namespace but the target namespace (and not no namespace).
    Other,
    /// XSD 1.1 `notNamespace`: any namespace but those listed.
    Not(Vec<NamespaceToken>),
    List(Vec<NamespaceToken>),
}

/// One item of a wildcard's `notQName` (XSD 1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotQName {
    Name(QName),
    /// `##defined`: the names of the global declarations.
    Defined,
    /// `##definedSibling`: the names of the elements declared in the content model the wildcard is in.
    DefinedSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessContents {
    Strict,
    Lax,
    Skip,
}

#[derive(Clone, Debug)]
pub struct Wildcard {
    pub namespace: NamespaceConstraint,
    pub process_contents: ProcessContents,
    /// XSD 1.1 `notQName`: the names it does not let in.
    pub not_qname: Vec<NotQName>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct NotationDef {
    pub name: Option<String>,
    pub public: Option<String>,
    pub system: Option<String>,
    pub annotation: Option<Annotation>,
    pub span: Span,
    pub name_span: Span,
}
