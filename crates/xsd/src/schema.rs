//! The schema: the components of all the documents of a schema, put together and resolved.
//!
//! Components refer to each other by number: a type by its [`TypeId`], an element by its [`ElementId`], …, into the tables of the
//! [`Schema`]. The built-in types are the first entries of the type table and are the same in every schema. Everything that has a
//! place in a document keeps it (`origin`), for diagnostics and for go-to-definition.

use std::collections::HashMap;
use std::sync::Arc;

use xmlcraft_datatypes::{SimpleType, Value, XPathExpression, XsdVersion};

use crate::xdm::XPathHost;

use crate::model::{DerivationMethod, DerivationSet, FacetKind, IdentityKind, NamespaceConstraint, OpenContentMode, ProcessContents, QName};

/// Where a component was written: the document (an index into [`Schema::documents`]) and the byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub document: usize,
    pub range: std::ops::Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ElementId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AttributeId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConstraintId(pub usize);

/// A type definition: simple or complex.
#[derive(Clone, Debug)]
pub enum TypeKind {
    Simple(Arc<SimpleType>),
    Complex(Box<ComplexType>),
}

#[derive(Clone, Debug)]
pub struct TypeEntry {
    pub name: Option<QName>,
    pub kind: TypeKind,
    /// The type this one is derived from (`None` for `xs:anyType`).
    pub base: Option<TypeId>,
    pub derivation: Option<DerivationMethod>,
    /// `final`: which derivations are not allowed.
    pub final_: DerivationSet,
    pub origin: Option<Origin>,
}

/// A wildcard with its namespace constraint as a set of namespaces, and (XSD 1.1) the names it does not let in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wildcard {
    pub constraint: NamespaceSet,
    pub process_contents: ProcessContents,
    /// The names it does not let in (`notQName`), sorted and without repeats.
    pub not_names: Vec<QName>,
    /// `##defined`: it does not let in a name a global declaration has (of an element for an element wildcard, of an attribute for an
    /// attribute wildcard).
    pub not_defined: bool,
    /// `##definedSibling`: it does not let in a name an element declaration of the content model it is in has.
    pub not_sibling: bool,
}

impl Wildcard {
    /// A wildcard that leaves out no names.
    pub fn new(constraint: NamespaceSet, process_contents: ProcessContents) -> Self {
        Self { constraint, process_contents, not_names: Vec::new(), not_defined: false, not_sibling: false }
    }

    /// Whether the namespace constraint and the names it leaves out let in `name` (Wildcard allows Expanded Name, XSD 1.1 §3.10.4.2);
    /// `##defined` and `##definedSibling` are the caller's to check.
    pub fn allows_name(&self, name: &QName) -> bool {
        self.constraint.allows(name.namespace.as_deref()) && self.not_names.binary_search(name).is_err()
    }
}

/// The namespaces a wildcard allows: any, any but those listed, or those listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamespaceSet {
    Any,
    /// Any namespace except these (`None` is no namespace). `##other` is the target namespace and no namespace.
    Not(Vec<Option<String>>),
    /// These namespaces (`None` is no namespace).
    List(Vec<Option<String>>),
}

impl NamespaceSet {
    pub fn allows(&self, namespace: Option<&str>) -> bool {
        match self {
            Self::Any => true,
            Self::Not(excluded) => !excluded.iter().any(|n| n.as_deref() == namespace),
            Self::List(list) => list.iter().any(|n| n.as_deref() == namespace),
        }
    }

    /// The set from the `namespace` attribute of a wildcard written in a document whose target namespace is `target`.
    pub fn from_constraint(constraint: &NamespaceConstraint, target: Option<&str>) -> Self {
        use crate::model::NamespaceToken;
        let namespace = |t: &NamespaceToken| match t {
            NamespaceToken::Uri(u) => Some(u.clone()),
            NamespaceToken::Local => None,
            NamespaceToken::TargetNamespace => target.map(str::to_owned),
        };
        // A set: each namespace once, in the order written.
        fn set(items: impl IntoIterator<Item = Option<String>>) -> Vec<Option<String>> {
            let mut seen = std::collections::HashSet::new();
            items.into_iter().filter(|n| seen.insert(n.clone())).collect()
        }
        match constraint {
            NamespaceConstraint::Any => Self::Any,
            NamespaceConstraint::Other => Self::Not(set([None, target.map(str::to_owned)])),
            NamespaceConstraint::List(tokens) => Self::List(set(tokens.iter().map(namespace))),
            NamespaceConstraint::Not(tokens) => Self::Not(set(tokens.iter().map(namespace))),
        }
    }
}

/// What an element may contain.
#[derive(Clone, Debug)]
pub enum ContentType {
    Empty,
    /// Text of a simple type, no elements.
    Simple(Arc<SimpleType>),
    /// Elements only.
    ElementOnly(Content),
    /// Elements and text.
    Mixed(Content),
}

/// A content model: the particle as written (group references expanded), and (XSD 1.1) the open content around it.
#[derive(Clone, Debug)]
pub struct Content {
    pub particle: Particle,
    pub open: Option<OpenContent>,
}

impl Content {
    /// A content model of the particle, without open content.
    pub fn of(particle: Particle) -> Self {
        Self { particle, open: None }
    }
}

/// XSD 1.1 open content: elements its wildcard lets in may come among the elements of the content model (interleave) or after
/// them (suffix), where the model itself does not take them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenContent {
    pub mode: OpenContentMode,
    pub wildcard: Wildcard,
}

#[derive(Clone, Debug)]
pub struct Particle {
    pub min: u32,
    /// `None`: unbounded.
    pub max: Option<u32>,
    pub term: Term,
}

#[derive(Clone, Debug)]
pub enum Term {
    Element(ElementId),
    Wildcard(Wildcard),
    Sequence(Vec<Particle>),
    Choice(Vec<Particle>),
    All(Vec<Particle>),
}

/// An attribute declaration used by a type.
#[derive(Clone, Debug)]
pub struct AttributeUse {
    pub attribute: AttributeId,
    pub required: bool,
    /// The default or fixed value that overrides the declaration's, if the use gives one.
    pub value_constraint: Option<ValueConstraint>,
    /// XSD 1.1 `inheritable`: the attribute is seen by the type alternatives of the elements inside the element that has it.
    pub inheritable: bool,
    /// Where the use is written (the `attribute` element of the type or the attribute group), which may be a reference to the
    /// declaration.
    pub origin: Option<Origin>,
}

/// Where a restriction of a simple type is written, and where its facets are.
#[derive(Debug)]
pub struct SimplePlace {
    /// Held, so that the address the place is looked up by stays this type's.
    pub type_: Arc<SimpleType>,
    pub origin: Origin,
    /// Each facet's kind and the range of its element in `origin`'s document, in the order written.
    pub facets: Vec<(FacetKind, std::ops::Range<usize>)>,
}

#[derive(Clone, Debug)]
pub struct ValueConstraint {
    pub value: Value,
    pub lexical: String,
    pub fixed: bool,
}

#[derive(Clone, Debug)]
pub struct ComplexType {
    pub abstract_: bool,
    pub block: DerivationSet,
    pub content: ContentType,
    pub attributes: Vec<AttributeUse>,
    pub attribute_wildcard: Option<Wildcard>,
    /// XSD 1.1 `xs:assert`s: the base type's first, then the type's own.
    pub assertions: Vec<Arc<XPathExpression>>,
}

/// One `xs:alternative` of an element declaration.
#[derive(Clone, Debug)]
pub struct TypeAlternative {
    /// The test; none for the default type alternative (always taken).
    pub test: Option<Arc<XPathExpression>>,
    pub type_id: TypeId,
}

/// XSD 1.1 conditional type assignment (§3.12): the alternatives of an element declaration, tried in order; the first whose test is
/// true (or that has none) gives the element its type; none: the declared type.
#[derive(Clone, Debug)]
pub struct TypeTable {
    pub alternatives: Vec<TypeAlternative>,
}

#[derive(Clone, Debug)]
pub struct ElementDecl {
    pub name: QName,
    pub type_id: TypeId,
    /// The complex type a local element is declared in; `None` for a global element.
    pub scope: Option<TypeId>,
    pub nillable: bool,
    pub value_constraint: Option<ValueConstraint>,
    pub abstract_: bool,
    pub substitution_group: Option<ElementId>,
    pub block: DerivationSet,
    pub final_: DerivationSet,
    pub identity_constraints: Vec<ConstraintId>,
    /// XSD 1.1 type alternatives.
    pub type_table: Option<TypeTable>,
    pub origin: Origin,
}

#[derive(Clone, Debug)]
pub struct AttributeDecl {
    pub name: QName,
    pub type_: Arc<SimpleType>,
    pub value_constraint: Option<ValueConstraint>,
    pub global: bool,
    /// XSD 1.1 `inheritable` of the declaration (a use may say otherwise: [`AttributeUse::inheritable`]).
    pub inheritable: bool,
    pub origin: Origin,
}

#[derive(Clone, Debug)]
pub struct NotationDecl {
    pub name: QName,
    pub public: Option<String>,
    pub system: Option<String>,
    pub origin: Origin,
}

#[derive(Clone, Debug)]
pub struct IdentityConstraint {
    pub kind: IdentityKind,
    pub name: QName,
    pub refer: Option<ConstraintId>,
    pub selector: String,
    pub fields: Vec<String>,
    /// The namespace declarations at the constraint, for the prefixes in its XPath expressions.
    pub namespaces: Vec<(Option<String>, String)>,
    /// The expressions, parsed; none when one of them is not valid (that was reported).
    pub paths: Option<crate::xpath::ConstraintPaths>,
    pub origin: Origin,
}

/// The assembled schema.
#[derive(Debug)]
pub struct Schema {
    /// The locations of the documents; [`Origin::document`] indexes this.
    pub documents: Vec<String>,
    pub types: Vec<TypeEntry>,
    pub elements: Vec<ElementDecl>,
    pub attributes: Vec<AttributeDecl>,
    pub notations: Vec<NotationDecl>,
    pub constraints: Vec<IdentityConstraint>,
    pub(crate) global_types: HashMap<QName, TypeId>,
    pub(crate) global_elements: HashMap<QName, ElementId>,
    pub(crate) global_attributes: HashMap<QName, AttributeId>,
    pub(crate) global_notations: HashMap<QName, usize>,
    /// How many types are built in (the first entries of [`Schema::types`]).
    pub(crate) builtin_count: usize,
    /// Where each simple type made by a restriction in a schema document is written, by the address of the type.
    pub(crate) simple_places: HashMap<usize, SimplePlace>,
    /// The compiled content model of each complex type with elements in it, by type number.
    pub(crate) models: Vec<Option<crate::compile::ContentModel>>,
    /// The version of XML Schema the documents were read by.
    pub version: XsdVersion,
    /// The XSD 1.1 constructs the documents use that are not supported yet (left out of the schema): what each is and where.
    pub unsupported: Vec<(String, Origin)>,
    /// The XPath engine the schema was assembled with (XSD 1.1 assertions and type alternatives); none: what they decide is not checked.
    pub xpath: Option<Arc<dyn XPathHost>>,
}

impl Schema {
    /// Where the restriction that made `type_` is written (`None` for a built-in type, a list, a union, or a type that was not made
    /// from a schema document).
    pub fn simple_place(&self, type_: &SimpleType) -> Option<&SimplePlace> {
        self.simple_places.get(&std::ptr::from_ref(type_).addr())
    }

    pub(crate) fn add_simple_place(&mut self, type_: &Arc<SimpleType>, origin: Origin, facets: &[crate::model::FacetDef]) {
        let facets = facets.iter().map(|f| (f.kind, f.span.clone())).collect();
        self.simple_places.insert(Arc::as_ptr(type_).addr(), SimplePlace { type_: type_.clone(), origin, facets });
    }

    pub fn type_by_name(&self, name: &QName) -> Option<TypeId> {
        self.global_types.get(name).copied()
    }

    pub fn element_by_name(&self, name: &QName) -> Option<ElementId> {
        self.global_elements.get(name).copied()
    }

    /// Whether `id` is a global element: declared at the top of a schema document, and so a root a document may have. (`scope` is `None`
    /// for it, and also for an element declared in a named model group, which belongs to whichever types use the group.)
    pub fn is_global(&self, id: ElementId) -> bool {
        self.element(id).is_some_and(|e| self.global_elements.get(&e.name) == Some(&id))
    }

    pub fn attribute_by_name(&self, name: &QName) -> Option<AttributeId> {
        self.global_attributes.get(name).copied()
    }

    /// Whether the attribute wildcard `w` lets in an attribute called `name` (Item Valid (Wildcard), XSD 1.1 §3.10.4.1: its namespaces,
    /// the names it leaves out, and with `##defined` the names of the global attributes).
    pub fn attribute_wildcard_allows(&self, w: &Wildcard, name: &QName) -> bool {
        w.allows_name(name) && !(w.not_defined && self.global_attributes.contains_key(name))
    }

    /// The compiled content model of a complex type with element-only or mixed content; none for other types.
    pub fn content_model(&self, id: TypeId) -> Option<&crate::compile::ContentModel> {
        self.models.get(id.0).and_then(Option::as_ref)
    }

    /// The ·locally declared type· of an element called `name` in the complex type `ctd` (XSD 1.1 Structures §3.4.4.2): the type of the
    /// elements of that name its content model declares, or else its base type's; none for `xs:anyType`.
    pub fn locally_declared_type(&self, ctd: TypeId, name: &QName) -> Option<TypeId> {
        let name = xmlcraft_grammar::Name { namespace: name.namespace.clone(), local: name.local.clone() };
        let mut at = ctd;
        for _ in 0..=self.types.len() {
            if at == TypeId(0) {
                return None;
            }
            if let Some(found) = self.content_model(at).and_then(|m| m.declared_type(&name)) {
                return Some(found);
            }
            at = self.types.get(at.0)?.base?;
        }
        None
    }

    /// Does the type `t` come from `base` by any chain of derivations (or is it `base`)?
    pub fn derives_from(&self, t: TypeId, base: TypeId) -> bool {
        let mut at = Some(t);
        for _ in 0..=self.types.len() {
            match at {
                Some(id) if id == base => return true,
                Some(id) => at = self.types.get(id.0).and_then(|e| e.base),
                None => return false,
            }
        }
        false
    }

    /// Is the type `from` derived from `to` in ways that `blocked` and the types on the way do not stop? (What may take the place of
    /// an element in a substitution group, and what `xsi:type` may name.)
    /// Is `t` derived from `base`, or (a simple type) from a type in the transitive membership of the union `base` (Type Derivation OK
    /// (Simple) 2.2.4)? Only a union made by `xs:union` counts, not a restriction of one by facets; the walk is bounded.
    pub fn substitutable(&self, t: TypeId, base: TypeId) -> bool {
        if self.derives_from(t, base) {
            return true;
        }
        let (Some(TypeKind::Simple(union)), Some(TypeKind::Simple(own))) =
            (self.types.get(base.0).map(|e| &e.kind), self.types.get(t.0).map(|e| &e.kind))
        else {
            return false;
        };
        const MOST: usize = 1024;
        let mut stack: Vec<&xmlcraft_datatypes::SimpleType> = vec![union];
        let mut seen = 0usize;
        while let Some(u) = stack.pop() {
            seen = seen.saturating_add(1);
            if seen > MOST {
                return false;
            }
            if u.derivation() != xmlcraft_datatypes::Derivation::Union {
                continue;
            }
            for member in u.member_types().unwrap_or_default() {
                if own.is_derived_from(member) {
                    return true;
                }
                stack.push(member);
            }
        }
        false
    }

    /// May `xsi:type` name `from` on an element of the declared type `to` that blocks `blocked` (Element Locally Valid (Element) 4.3)?
    /// What is blocked is what the element and the declared type say: a block of a type in between does not count here, as it does
    /// for a substitution group ([`Self::derivation_allowed`]).
    pub fn xsi_type_allowed(&self, from: TypeId, to: TypeId, blocked: DerivationSet) -> bool {
        let extension = blocked.extension || self.type_blocks(to, DerivationMethod::Extension);
        let restriction = blocked.restriction || self.type_blocks(to, DerivationMethod::Restriction);
        let mut at = from;
        for _ in 0..=self.types.len() {
            if at == to {
                return true;
            }
            let Some(entry) = self.types.get(at.0) else { break };
            let stopped = match entry.derivation {
                Some(DerivationMethod::Extension) => extension,
                _ => restriction,
            };
            if stopped {
                return false;
            }
            let Some(base) = entry.base else { break };
            at = base;
        }
        // A type derived from a member of a union is derived from the union (Type Derivation OK (Simple) 2.2.4).
        !restriction && self.substitutable(from, to)
    }

    pub fn derivation_allowed(&self, from: TypeId, to: TypeId, blocked: DerivationSet) -> bool {
        let mut at = from;
        for _ in 0..=self.types.len() {
            if at == to {
                return true;
            }
            let Some(entry) = self.types.get(at.0) else { return false };
            let (Some(base), method) = (entry.base, entry.derivation) else { return false };
            let (stopped_here, stopped_by_base) = match method {
                Some(DerivationMethod::Extension) => (blocked.extension, self.type_blocks(base, DerivationMethod::Extension)),
                _ => (blocked.restriction, self.type_blocks(base, DerivationMethod::Restriction)),
            };
            if stopped_here || stopped_by_base {
                return false;
            }
            at = base;
        }
        false
    }

    /// Does the type `id` (a complex type) forbid being derived from in this way?
    fn type_blocks(&self, id: TypeId, method: DerivationMethod) -> bool {
        match self.types.get(id.0).map(|t| &t.kind) {
            Some(TypeKind::Complex(c)) => match method {
                DerivationMethod::Extension => c.block.extension,
                DerivationMethod::Restriction => c.block.restriction,
            },
            _ => false,
        }
    }

    pub fn type_entry(&self, id: TypeId) -> Option<&TypeEntry> {
        self.types.get(id.0)
    }

    pub fn element(&self, id: ElementId) -> Option<&ElementDecl> {
        self.elements.get(id.0)
    }

    pub fn attribute(&self, id: AttributeId) -> Option<&AttributeDecl> {
        self.attributes.get(id.0)
    }
}

/// A schema that has only the built-in types: `anyType` and the simple types of the language.
pub(crate) fn with_builtins(documents: Vec<String>, version: XsdVersion) -> Schema {
    use crate::model::DerivationSet;
    let mut schema = Schema {
        documents,
        types: Vec::new(),
        elements: Vec::new(),
        attributes: Vec::new(),
        notations: Vec::new(),
        constraints: Vec::new(),
        global_types: HashMap::new(),
        global_elements: HashMap::new(),
        global_attributes: HashMap::new(),
        global_notations: HashMap::new(),
        builtin_count: 0,
        simple_places: HashMap::new(),
        models: Vec::new(),
        version,
        unsupported: Vec::new(),
        xpath: None,
    };
    let xs = |local: &str| QName::new(Some(crate::XSD_NAMESPACE), local);
    schema.types.push(TypeEntry {
        name: Some(xs("anyType")),
        kind: TypeKind::Complex(Box::new(crate::build::any_type_complex())),
        base: None,
        derivation: None,
        final_: DerivationSet::default(),
        origin: None,
    });
    schema.global_types.insert(xs("anyType"), TypeId(0));
    for local in SimpleType::builtin_names_in(version) {
        let Some(arc) = SimpleType::builtin_in(local, version) else { continue };
        let id = TypeId(schema.types.len());
        // `xs:error` (XSD 1.1) is final for every derivation (Part 1 §3.16.7.3).
        let final_ = if local == "error" && version == XsdVersion::V1_1 {
            DerivationSet { extension: true, restriction: true, substitution: false, list: true, union: true }
        } else {
            DerivationSet::default()
        };
        schema.types.push(TypeEntry { name: Some(xs(local)), kind: TypeKind::Simple(arc), base: None, derivation: None, final_, origin: None });
        schema.global_types.insert(xs(local), id);
    }
    // The bases: a built-in type's base is the built-in type its definition names; `anySimpleType` is derived from `anyType`.
    for index in 1..schema.types.len() {
        let base = match schema.types.get(index).map(|t| &t.kind) {
            Some(TypeKind::Simple(arc)) => match arc.base() {
                Some(base) => {
                    base.name().and_then(|n| schema.global_types.get(&QName { namespace: n.namespace.clone(), local: n.local.clone() })).copied()
                }
                None => Some(TypeId(0)),
            },
            _ => None,
        };
        if let Some(entry) = schema.types.get_mut(index) {
            entry.base = base;
            entry.derivation = Some(DerivationMethod::Restriction);
        }
    }
    schema.builtin_count = schema.types.len();
    schema
}
