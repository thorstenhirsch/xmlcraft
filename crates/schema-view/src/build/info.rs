//! What a schema says about one element, attribute or type: the facts an information pane shows. They are taken from the diagram of
//! the component it is in (name, occurrences, documentation, where it is declared) and from the declarations behind the node (the
//! type and what it is derived from, facets, attributes).

use xmlcraft_xsd::SimpleType;
use xmlcraft_xsd::XsdVersion;
use xmlcraft_xsd::model::{
    AttributeDecl, AttributeUse, ComplexContentDef, DerivationMethod, ElementDecl, FacetDef, FacetKind, InlineType, Item, QName, SimpleTypeDef,
    SimpleTypeKind, XPathExpression,
};

use super::{
    Attr, AttrSet, Builder, Complex, MAX_BASES, MAX_NAME, MAX_NODES, ViewState, build, name_place, place, root_key, simple_base_label, type_label,
};
use crate::model::{Diagram, Expansion, NodeKind, Place};
use crate::set::{ComponentId, SchemaSet, Space, documentation_of};
use crate::text::one_line;

/// The most facets listed.
const MAX_FACETS: usize = 100;
/// The most allowed values listed.
const MAX_VALUES: usize = 200;
/// The most characters of a facet, default or fixed value.
const MAX_VALUE: usize = 400;
/// The most characters of the description of a content model.
const MAX_CONTENT: usize = 600;
/// The most attributes listed.
const MAX_LISTED: usize = 100;
/// The notes of a diagram node that say something the other fields do not.
const NOTES: [&str; 9] = ["substitution group", "substitutes", "abstract", "nillable", "block", "final", "unique", "key", "keyref"];

/// A type, or what a type is derived from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeStep {
    /// `Qty`, `xs:int`, or `anonymous type`.
    pub name: String,
    /// How it is made from the step after it (`restriction`, `extension`), or what it lists or unites (`list of Code`).
    pub derivation: Option<String>,
    pub builtin: bool,
    /// It is named and no schema document defines it.
    pub missing: bool,
    pub declaration: Option<Place>,
}

/// A rule about the values of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facet {
    pub name: &'static str,
    pub value: String,
    /// The type that sets it.
    pub from: String,
    pub fixed: bool,
    pub declaration: Option<Place>,
}

/// An attribute an element may carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeInfo {
    pub name: String,
    pub namespace: Option<String>,
    pub type_label: String,
    pub required: bool,
    /// `default` or `fixed`, and the value.
    pub value: Option<(&'static str, String)>,
    pub declaration: Option<Place>,
}

/// What a schema says about one element, attribute, type or group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: NodeKind,
    pub name: String,
    pub namespace: Option<String>,
    pub type_label: Option<String>,
    /// The type and what it is derived from, nearest first.
    pub bases: Vec<TypeStep>,
    /// `1`, `0..1`, `1..∞`; for an attribute `required` or `optional`; none for a type, a group or a global declaration.
    pub occurs: Option<String>,
    /// The compositors around an element that change how often it may appear (`in a choice`).
    pub within: Option<String>,
    pub facets: Vec<Facet>,
    /// The values an enumeration allows.
    pub values: Vec<String>,
    pub more_values: bool,
    pub default: Option<String>,
    pub fixed: Option<String>,
    /// What it holds: `(id, name?, line*)`, `text: xs:int`, `empty`, `anything`.
    pub content: Option<String>,
    /// Whether its content takes elements by a wildcard (`xs:any`).
    pub any_element: bool,
    pub attributes: Vec<AttributeInfo>,
    /// Whether it takes attributes by a wildcard (`xs:anyAttribute`).
    pub any_attribute: bool,
    /// What the declaration's annotation says.
    pub documentation: Option<String>,
    /// What the type's says.
    pub type_documentation: Option<String>,
    /// Other facts: abstract, nillable, substitution group, identity constraints…
    pub notes: Vec<(&'static str, String)>,
    pub declaration: Option<Place>,
}

impl Info {
    fn new(kind: NodeKind, name: &str, namespace: Option<String>) -> Self {
        Self {
            kind,
            name: one_line(name, MAX_NAME),
            namespace,
            type_label: None,
            bases: Vec::new(),
            occurs: None,
            within: None,
            facets: Vec::new(),
            values: Vec::new(),
            more_values: false,
            default: None,
            fixed: None,
            content: None,
            any_element: false,
            attributes: Vec::new(),
            any_attribute: false,
            documentation: None,
            type_documentation: None,
            notes: Vec::new(),
            declaration: None,
        }
    }
}

/// What a schema says of an attribute of an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttributeAnswer {
    Declared(Box<Info>),
    /// Not declared, but let in by a wildcard.
    Wildcard,
    NotAllowed,
}

/// Where a type is taken from.
#[derive(Clone, Copy)]
enum TypeRef<'s> {
    /// A name written in `document` (`inside` the component, for a redefinition's base).
    Name {
        document: usize,
        name: &'s QName,
        inside: Option<ComponentId>,
    },
    Component(ComponentId),
    Simple {
        document: usize,
        def: &'s SimpleTypeDef,
        component: Option<ComponentId>,
    },
    Complex(Complex<'s>),
    AnyType,
    AnySimpleType,
}

/// What a type is, from the step that says so.
#[derive(Clone, Copy)]
enum Shape<'s> {
    /// Text only; the type of the text when it is another one than the type itself (simple content).
    Text,
    SimpleContent(Complex<'s>),
    Complex(Complex<'s>),
    AnyType,
    Unknown,
}

/// What the walk up a type finds.
struct Chain<'s> {
    steps: Vec<TypeStep>,
    facets: Vec<Facet>,
    values: Vec<String>,
    more_values: bool,
    shape: Shape<'s>,
    /// The first simple type of the walk: what the text of simple content is.
    text: Option<String>,
    documentation: Option<String>,
}

/// A value as it is shown: control characters written out, cut at `max` characters. Spaces are kept: in a pattern or a value they
/// count.
fn shown(value: &str, max: usize) -> String {
    let mut out = String::new();
    for (count, c) in value.chars().enumerate() {
        if count >= max {
            out.push('…');
            break;
        }
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// The steps of a built-in type, up to `xs:anySimpleType`.
fn builtin_steps(local: &str, steps: &mut Vec<TypeStep>) {
    let step = |name: String, derivation: Option<&str>| TypeStep {
        name,
        derivation: derivation.map(str::to_owned),
        builtin: true,
        missing: false,
        declaration: None,
    };
    let found = SimpleType::builtin(local).or_else(|| SimpleType::builtin_in(local, XsdVersion::V1_1));
    let Some(found) = found else {
        steps.push(step(format!("xs:{}", one_line(local, MAX_NAME)), None));
        return;
    };
    let mut at = Some(&found);
    for _ in 0..MAX_BASES {
        let Some(now) = at else { break };
        let Some(name) = now.name() else { break };
        let base = now.base();
        let derivation = if now.item_type().is_some() { Some("list") } else { base.is_some().then_some("restriction") };
        steps.push(step(format!("xs:{}", name.local), derivation));
        at = base;
    }
}

/// Add the facets of one step: what a nearer step set stands, except that patterns add up.
fn add_facets(chain: &mut Chain<'_>, document: usize, facets: &[FacetDef], from: &str) {
    let enumerated_before = !chain.values.is_empty();
    for f in facets {
        if f.kind == FacetKind::Enumeration {
            if enumerated_before {
                continue;
            }
            if chain.values.len() < MAX_VALUES {
                chain.values.push(shown(&f.value, MAX_VALUE));
            } else {
                chain.more_values = true;
            }
            continue;
        }
        let name = f.kind.local();
        if f.kind != FacetKind::Pattern && chain.facets.iter().any(|g| g.name == name) {
            continue;
        }
        if chain.facets.len() < MAX_FACETS {
            chain.facets.push(Facet {
                name,
                value: shown(&f.value, MAX_VALUE),
                from: from.to_owned(),
                fixed: f.fixed,
                declaration: place(document, &f.span),
            });
        }
    }
}

/// The XSD 1.1 assertions of one step: every one of them holds.
fn add_assertions(chain: &mut Chain<'_>, name: &'static str, document: usize, assertions: &[XPathExpression], from: &str) {
    for assertion in assertions.iter().take(MAX_FACETS.saturating_sub(chain.facets.len())) {
        chain.facets.push(Facet {
            name,
            value: shown(&assertion.test, MAX_VALUE),
            from: from.to_owned(),
            fixed: false,
            declaration: place(document, &assertion.span),
        });
    }
}

/// `?`, `*`, `+`, `{2,5}`; nothing for exactly once.
fn suffix(min: u32, max: Option<u32>) -> String {
    match (min, max) {
        (1, Some(1)) => String::new(),
        (0, Some(1)) => "?".to_owned(),
        (0, None) => "*".to_owned(),
        (1, None) => "+".to_owned(),
        (min, None) => format!("{{{min},}}"),
        (min, Some(max)) if min == max => format!("{{{min}}}"),
        (min, Some(max)) => format!("{{{min},{max}}}"),
    }
}

/// The content model under the node `index` in the notation of a DTD.
fn particle_text(diagram: &Diagram, index: usize, level: usize, budget: &mut usize) -> String {
    let Some(node) = diagram.node(index) else { return String::new() };
    if level > MAX_BASES || *budget == 0 {
        return "…".to_owned();
    }
    *budget -= 1;
    let occurs = suffix(node.min, node.max);
    match node.kind {
        NodeKind::Element => format!("{}{occurs}", node.name),
        NodeKind::Any => format!("any{occurs}"),
        NodeKind::Sequence | NodeKind::Choice | NodeKind::All => {
            if node.expansion == Expansion::Closed {
                return format!("(…){occurs}");
            }
            let separator = match node.kind {
                NodeKind::Choice => " | ",
                NodeKind::All => " & ",
                _ => ", ",
            };
            let mut parts = Vec::new();
            parts_of(diagram, index, node.kind == NodeKind::Sequence, level, budget, &mut parts);
            format!("({}){occurs}", parts.join(separator))
        }
        NodeKind::Group => {
            let inner = node.children.first().map(|&c| particle_text(diagram, c, level + 1, budget));
            match inner {
                None => format!("group {}{occurs}", node.name),
                Some(inner) if occurs.is_empty() => inner,
                Some(inner) if inner.ends_with(')') => format!("{inner}{occurs}"),
                Some(inner) => format!("({inner}){occurs}"),
            }
        }
        NodeKind::Base => {
            let mut parts = Vec::new();
            parts_of(diagram, index, true, level, budget, &mut parts);
            parts.join(", ")
        }
        _ => String::new(),
    }
}

/// The parts of a compositor; a sequence takes in the parts of the sequences (and the base type's content) that are in it once.
fn parts_of(diagram: &Diagram, index: usize, flatten: bool, level: usize, budget: &mut usize, out: &mut Vec<String>) {
    let Some(node) = diagram.node(index) else { return };
    for &child in &node.children {
        if *budget == 0 || level > MAX_BASES {
            out.push("…".to_owned());
            return;
        }
        let once = diagram.node(child).is_some_and(|c| c.min == 1 && c.max == Some(1) && c.expansion == Expansion::Open);
        let inherits = diagram.node(child).is_some_and(|c| c.kind == NodeKind::Base);
        let sequence = diagram.node(child).is_some_and(|c| c.kind == NodeKind::Sequence);
        if flatten && (inherits || (sequence && once)) {
            parts_of(diagram, child, true, level + 1, budget, out);
        } else if diagram.node(child).is_some_and(|c| c.kind != NodeKind::Attributes) {
            out.push(particle_text(diagram, child, level + 1, budget));
        }
    }
}

/// The content model of the element or type node `index`.
fn content_model(diagram: &Diagram, index: usize) -> Option<String> {
    let node = diagram.node(index)?;
    let mut budget = 400;
    let mut parts = Vec::new();
    for &child in &node.children {
        if diagram.node(child).is_some_and(|c| c.kind != NodeKind::Attributes) {
            parts.push(particle_text(diagram, child, 0, &mut budget));
        }
    }
    parts.retain(|p| !p.is_empty() && p != "()");
    (!parts.is_empty()).then(|| one_line(&parts.join(", "), MAX_CONTENT))
}

impl<'s> Builder<'s, '_> {
    /// The type of an element declaration (a member of a substitution group without one has its head's).
    fn element_type_ref(&self, document: usize, decl: &'s ElementDecl, followed: usize) -> TypeRef<'s> {
        match decl.inline_type.as_deref() {
            Some(InlineType::Complex(def)) => return TypeRef::Complex(Complex { document, def, component: None }),
            Some(InlineType::Simple(def)) => return TypeRef::Simple { document, def, component: None },
            None => {}
        }
        if let Some(name) = &decl.type_name {
            return TypeRef::Name { document, name: &name.name, inside: None };
        }
        let set: &'s SchemaSet = self.set;
        if followed < 16
            && let Some(head) = &decl.substitution_group
            && let Some(component) = set.resolve_from(document, Space::Element, &head.name).and_then(|id| set.component(id))
            && let Item::Element(head) = &component.item
        {
            return self.element_type_ref(component.document, head, followed + 1);
        }
        TypeRef::AnyType
    }

    fn attribute_type_ref(document: usize, decl: &'s AttributeDecl) -> TypeRef<'s> {
        match (&decl.inline_type, &decl.type_name) {
            (Some(def), _) => TypeRef::Simple { document, def, component: None },
            (None, Some(name)) => TypeRef::Name { document, name: &name.name, inside: None },
            (None, None) => TypeRef::AnySimpleType,
        }
    }

    /// The type and what it is derived from, and what the steps say about its values.
    fn chain(&self, start: TypeRef<'s>) -> Chain<'s> {
        let set: &'s SchemaSet = self.set;
        let mut chain = Chain {
            steps: Vec::new(),
            facets: Vec::new(),
            values: Vec::new(),
            more_values: false,
            shape: Shape::Unknown,
            text: None,
            documentation: None,
        };
        let mut at = Some(start);
        let decide = |chain: &mut Chain<'s>, shape: Shape<'s>| {
            if matches!(chain.shape, Shape::Unknown) {
                chain.shape = shape;
            }
        };
        // (A name and then what it names make two turns.)
        for _ in 0..MAX_BASES * 2 {
            let Some(now) = at.take() else { break };
            match now {
                TypeRef::AnyType => {
                    decide(&mut chain, Shape::AnyType);
                    chain.steps.push(TypeStep { name: "xs:anyType".to_owned(), derivation: None, builtin: true, missing: false, declaration: None });
                }
                TypeRef::AnySimpleType => {
                    decide(&mut chain, Shape::Text);
                    chain.text.get_or_insert_with(|| "xs:anySimpleType".to_owned());
                    builtin_steps("anySimpleType", &mut chain.steps);
                }
                TypeRef::Name { document, name, inside } => {
                    let qualified = set.qualify(document, name);
                    if SchemaSet::is_builtin(&qualified) {
                        if qualified.local == "anyType" {
                            at = Some(TypeRef::AnyType);
                        } else {
                            decide(&mut chain, Shape::Text);
                            chain.text.get_or_insert_with(|| type_label(&qualified));
                            builtin_steps(&qualified.local, &mut chain.steps);
                        }
                    } else if let Some(id) = set.resolve_base(document, Space::Type, name, inside) {
                        at = Some(TypeRef::Component(id));
                    } else {
                        chain.steps.push(TypeStep {
                            name: type_label(&qualified),
                            derivation: None,
                            builtin: false,
                            missing: true,
                            declaration: None,
                        });
                    }
                }
                TypeRef::Component(id) => {
                    let Some(component) = set.component(id) else { break };
                    match &component.item {
                        Item::SimpleType(def) => at = Some(TypeRef::Simple { document: component.document, def, component: Some(id) }),
                        Item::ComplexType(def) => at = Some(TypeRef::Complex(Complex { document: component.document, def, component: Some(id) })),
                        _ => {}
                    }
                }
                TypeRef::Simple { document, def, component } => {
                    decide(&mut chain, Shape::Text);
                    let named = component.and_then(|id| set.component(id));
                    let name = named.map_or_else(|| "anonymous type".to_owned(), |c| one_line(&c.name.local, MAX_NAME));
                    if chain.documentation.is_none() {
                        chain.documentation = documentation_of(def.annotation.as_ref());
                    }
                    chain.text.get_or_insert_with(|| name.clone());
                    let mut derivation = None;
                    match &def.kind {
                        SimpleTypeKind::Restriction { base, inline_base, facets, assertions } => {
                            add_facets(&mut chain, document, facets, &name);
                            add_assertions(&mut chain, "assertion", document, assertions, &name);
                            derivation = Some("restriction".to_owned());
                            at = match (base, inline_base) {
                                (Some(base), _) => Some(TypeRef::Name { document, name: &base.name, inside: component }),
                                (None, Some(inner)) => Some(TypeRef::Simple { document, def: inner, component: None }),
                                (None, None) => None,
                            };
                        }
                        SimpleTypeKind::List { item_type, .. } => {
                            derivation = Some(item_type.as_ref().map_or_else(|| "list".to_owned(), |t| format!("list of {}", type_label(&t.name))));
                        }
                        SimpleTypeKind::Union { member_types, inline_members } => {
                            let mut names: Vec<String> = member_types.iter().take(12).map(|t| type_label(&t.name)).collect();
                            if member_types.len() > names.len() || !inline_members.is_empty() {
                                names.push("…".to_owned());
                            }
                            derivation = Some(format!("union of {}", names.join(", ")));
                        }
                        SimpleTypeKind::Missing => {}
                    }
                    let declaration = named.map_or_else(|| place(document, &def.span), |c| name_place(c.document, &c.name_span(), &c.span()));
                    chain.steps.push(TypeStep { name, derivation, builtin: false, missing: false, declaration });
                }
                TypeRef::Complex(complex) => {
                    let Complex { document, def, component } = complex;
                    let named = component.and_then(|id| set.component(id));
                    let name = named.map_or_else(|| "anonymous type".to_owned(), |c| one_line(&c.name.local, MAX_NAME));
                    if chain.documentation.is_none() {
                        chain.documentation = documentation_of(def.annotation.as_ref());
                    }
                    let verb = |method: DerivationMethod| match method {
                        DerivationMethod::Extension => "extension".to_owned(),
                        DerivationMethod::Restriction => "restriction".to_owned(),
                    };
                    let mut derivation = None;
                    add_assertions(&mut chain, "assert", document, &def.asserts, &name);
                    match &def.content {
                        ComplexContentDef::Simple { method, base, inline_base, facets, assertions, .. } => {
                            decide(&mut chain, Shape::SimpleContent(complex));
                            add_facets(&mut chain, document, facets, &name);
                            add_assertions(&mut chain, "assertion", document, assertions, &name);
                            derivation = Some(verb(*method));
                            at = match (inline_base, base) {
                                (Some(inner), _) => Some(TypeRef::Simple { document, def: inner, component: None }),
                                (None, Some(base)) => Some(TypeRef::Name { document, name: &base.name, inside: component }),
                                (None, None) => None,
                            };
                        }
                        ComplexContentDef::Complex { method, base, .. } => {
                            decide(&mut chain, Shape::Complex(complex));
                            derivation = Some(verb(*method));
                            at = base.as_ref().map(|base| TypeRef::Name { document, name: &base.name, inside: component });
                        }
                        ComplexContentDef::Implicit { .. } => decide(&mut chain, Shape::Complex(complex)),
                    }
                    let declaration = named.map_or_else(|| place(document, &def.span), |c| name_place(c.document, &c.name_span(), &c.span()));
                    chain.steps.push(TypeStep { name, derivation, builtin: false, missing: false, declaration });
                }
            }
        }
        chain
    }

    fn attribute_info(&self, attr: &Attr<'s>) -> AttributeInfo {
        let (at, declaration) = attr.declaration;
        let (used_in, usage) = attr.usage;
        let type_label = match (&declaration.inline_type, &declaration.type_name) {
            (Some(def), _) => simple_base_label(def),
            (None, Some(name)) => type_label(&self.set.qualify(at, &name.name)),
            (None, None) => "xs:anySimpleType".to_owned(),
        };
        let fixed = usage.fixed.as_ref().or(declaration.fixed.as_ref());
        let value = match fixed {
            Some(v) => Some(("fixed", shown(&v.value, MAX_VALUE))),
            None => usage.default.as_ref().or(declaration.default.as_ref()).map(|v| ("default", shown(&v.value, MAX_VALUE))),
        };
        // Where it is declared: the global declaration a reference names, else where it is written.
        let declared = if declaration.name_span.is_empty() && declaration.span == usage.span {
            place(used_in, &usage.span)
        } else {
            name_place(at, &declaration.name_span, &declaration.span)
        };
        AttributeInfo {
            name: one_line(&attr.name.local, MAX_NAME),
            namespace: attr.name.namespace.clone(),
            type_label,
            required: usage.use_ == Some(AttributeUse::Required),
            value,
            declaration: declared,
        }
    }

    /// Everything about an attribute.
    fn full_attribute(&self, attr: &Attr<'s>) -> Info {
        let brief = self.attribute_info(attr);
        let (at, declaration) = attr.declaration;
        let (_, usage) = attr.usage;
        let mut info = Info::new(NodeKind::Attribute, &brief.name, brief.namespace);
        info.type_label = Some(brief.type_label);
        info.occurs = Some(if brief.required { "required" } else { "optional" }.to_owned());
        match brief.value {
            Some(("fixed", v)) => info.fixed = Some(v),
            Some((_, v)) => info.default = Some(v),
            None => {}
        }
        info.declaration = brief.declaration;
        info.documentation = documentation_of(usage.annotation.as_ref()).or_else(|| documentation_of(declaration.annotation.as_ref()));
        if let Some(from) = &attr.from {
            info.notes.push(("comes", from.clone()));
        }
        let chain = self.chain(Self::attribute_type_ref(at, declaration));
        self.take_chain(&mut info, chain);
        info
    }

    fn take_chain(&self, info: &mut Info, chain: Chain<'s>) {
        info.bases = chain.steps;
        info.facets = chain.facets;
        info.values = chain.values;
        info.more_values = chain.more_values;
        info.type_documentation = chain.documentation.filter(|d| Some(d) != info.documentation.as_ref());
    }

    /// Fill in the type, content and attributes of an element or a type: `start` is its type, `content_of` the node of a diagram
    /// that shows the content.
    fn describe_type(&self, info: &mut Info, start: TypeRef<'s>, content_of: Option<(&Diagram, usize)>) {
        let chain = self.chain(start);
        let shape = chain.shape;
        let text = chain.text.clone();
        self.take_chain(info, chain);
        match shape {
            Shape::AnyType => {
                info.content = Some("anything".to_owned());
                info.any_element = true;
                info.any_attribute = true;
            }
            // (The type says it.)
            Shape::Text => {}
            Shape::SimpleContent(complex) => {
                info.content = text.map(|t| format!("text: {t}"));
                self.list_attributes(info, complex);
            }
            Shape::Complex(complex) => {
                let model = content_of.and_then(|(diagram, index)| content_model(diagram, index));
                info.any_element = content_of.is_some_and(|(diagram, index)| has_wildcard(diagram, index, 0));
                let mixed = match &complex.def.content {
                    ComplexContentDef::Complex { mixed: Some(m), .. } => *m,
                    _ => complex.def.mixed == Some(true),
                };
                info.content = Some(match (model, mixed) {
                    (Some(model), true) => format!("text and {model}"),
                    (Some(model), false) => model,
                    (None, true) => "text".to_owned(),
                    (None, false) => "empty".to_owned(),
                });
                self.list_attributes(info, complex);
            }
            Shape::Unknown => {}
        }
    }

    /// The attributes of the attribute group `id`.
    fn group_attributes(&self, id: ComponentId) -> Option<AttrSet<'s>> {
        let set: &'s SchemaSet = self.set;
        let component = set.component(id)?;
        let Item::AttributeGroup(group) = &component.item else { return None };
        let mut attrs = AttrSet::default();
        self.uses(component.document, &group.uses, Some(id), None, &mut attrs, &mut Default::default(), 0);
        Some(attrs)
    }

    fn list_attributes(&self, info: &mut Info, complex: Complex<'s>) {
        let attrs = self.attributes_of(complex, 0);
        info.any_attribute = attrs.wildcard.is_some();
        info.attributes = attrs.list.iter().take(MAX_LISTED).map(|a| self.attribute_info(a)).collect();
    }
}

/// Whether the content under `index` (not that of the elements in it) has an `xs:any`.
fn has_wildcard(diagram: &Diagram, index: usize, level: usize) -> bool {
    let Some(node) = diagram.node(index) else { return false };
    level <= MAX_BASES
        && node.children.iter().any(|&c| match diagram.node(c).map(|n| n.kind) {
            Some(NodeKind::Any) => true,
            Some(NodeKind::Element | NodeKind::Attributes) | None => false,
            Some(_) => has_wildcard(diagram, c, level + 1),
        })
}

/// What a request for facts names.
struct Target<'a> {
    set: &'a SchemaSet,
    component: ComponentId,
    /// The view the node is in, with the node open.
    state: ViewState,
    key: &'a str,
    /// The type an instance gives the element (`xsi:type`) instead of the declared one.
    type_name: Option<&'a QName>,
}

fn open_state(state: &ViewState, key: &str) -> ViewState {
    let mut state = state.clone();
    state.depth = state.depth.max(1);
    state.max_nodes = MAX_NODES;
    state.closed.remove(key);
    state.opened.insert(key.to_owned());
    state
}

/// The component a given type is, or the built-in type.
fn given_type<'s>(set: &'s SchemaSet, name: &'s QName) -> Option<TypeRef<'s>> {
    if SchemaSet::is_builtin(name) {
        return Some(TypeRef::Name { document: usize::MAX, name, inside: None });
    }
    set.find(Space::Type, name).map(TypeRef::Component)
}

impl Target<'_> {
    /// Call `f` with the builder, the index of the node and the type of the element or type the node is.
    fn with<R>(&self, f: impl for<'b> FnOnce(&Builder<'b, '_>, usize, Option<TypeRef<'b>>) -> R) -> Option<R> {
        let set: &SchemaSet = self.set;
        let mut builder = Builder::new(set, &self.state, &[]);
        builder.fill(&[self.component]);
        let index = builder.diagram.find(self.key)?;
        let node = builder.diagram.node(index)?;
        let declared = match node.kind {
            NodeKind::Element => builder.meta.get(index).and_then(|m| m.element).map(|(at, decl)| builder.element_type_ref(at, decl, 0)),
            NodeKind::ComplexType | NodeKind::SimpleType => node.component.map(TypeRef::Component),
            _ => None,
        };
        let type_ref = self.type_name.and_then(|name| given_type(set, name)).or(declared);
        Some(f(&builder, index, type_ref))
    }
}

/// What the schema says of the node `key` of the diagram of `component` as `state` shows it. `type_name` is the type an instance
/// gives the element (`xsi:type`) in place of the declared one. `None` when there is no such node.
pub fn info(set: &SchemaSet, component: ComponentId, state: &ViewState, key: &str, type_name: Option<&QName>) -> Option<Info> {
    let target = Target { set, component, state: open_state(state, key), key, type_name };
    target.with(|builder, index, type_ref| {
        let node = builder.diagram.node(index)?;
        let mut info = Info::new(node.kind, &node.name, node.namespace.clone());
        info.declaration = node.declaration.clone();
        info.documentation = node.documentation.clone();
        info.notes = node.details.iter().filter(|(k, _)| NOTES.contains(k)).cloned().collect();
        info.type_label = match type_name {
            Some(name) => Some(type_label(name)),
            None => node.type_label.clone(),
        };
        if node.kind == NodeKind::Element && node.parent.is_some() {
            info.occurs = Some(node.occurrence().unwrap_or_else(|| "1".to_owned()));
            info.within = within(&builder.diagram, index);
        }
        match (node.kind, type_ref) {
            // The type given by the instance has content of its own.
            (NodeKind::Element, Some(type_ref)) if type_name.is_some() => match type_ref {
                TypeRef::Component(id) => {
                    let diagram = build(set, &[id], &open_state(&ViewState::default(), &root_key_of(set, id)));
                    builder.describe_type(&mut info, type_ref, Some((&diagram, 0)));
                }
                _ => builder.describe_type(&mut info, type_ref, None),
            },
            (_, Some(type_ref)) => builder.describe_type(&mut info, type_ref, Some((&builder.diagram, index))),
            (NodeKind::Group, None) => info.content = content_model(&builder.diagram, index),
            (NodeKind::AttributeGroup, None) => {
                if let Some(attrs) = node.component.and_then(|id| builder.group_attributes(id)) {
                    info.any_attribute = attrs.wildcard.is_some();
                    info.attributes = attrs.list.iter().take(MAX_LISTED).map(|a| builder.attribute_info(a)).collect();
                }
            }
            (NodeKind::Attribute, None) => {
                if let Some(c) = node.component.and_then(|id| builder.set.component(id))
                    && let Item::Attribute(decl) = &c.item
                {
                    let attr = Attr {
                        name: c.name.clone(),
                        declaration: (c.document, decl),
                        usage: (c.document, decl),
                        from: None,
                        inherited: false,
                        missing: false,
                    };
                    let mut full = builder.full_attribute(&attr);
                    full.occurs = None;
                    return Some(full);
                }
            }
            _ => {}
        }
        Some(info)
    })?
}

/// What the schema says of the attribute `name` of the element node `key` (see [`info`]).
pub fn attribute_info(
    set: &SchemaSet,
    component: ComponentId,
    state: &ViewState,
    key: &str,
    type_name: Option<&QName>,
    name: &QName,
) -> Option<AttributeAnswer> {
    let target = Target { set, component, state: open_state(state, key), key, type_name };
    target.with(|builder, _, type_ref| {
        let Some(type_ref) = type_ref else { return AttributeAnswer::NotAllowed };
        match builder.chain(type_ref).shape {
            Shape::AnyType => AttributeAnswer::Wildcard,
            Shape::Complex(complex) | Shape::SimpleContent(complex) => {
                let attrs = builder.attributes_of(complex, 0);
                match attrs.list.iter().find(|a| a.name == *name) {
                    Some(attr) => AttributeAnswer::Declared(Box::new(builder.full_attribute(attr))),
                    None if attrs.wildcard.is_some() => AttributeAnswer::Wildcard,
                    None => AttributeAnswer::NotAllowed,
                }
            }
            Shape::Text | Shape::Unknown => AttributeAnswer::NotAllowed,
        }
    })
}

/// What the schema says of the attribute written around `offset` of the schema document `document`, in the node `key` or a type it
/// has of its own.
pub fn attribute_written_at(set: &SchemaSet, component: ComponentId, state: &ViewState, key: &str, document: usize, offset: usize) -> Option<Info> {
    let target = Target { set, component, state: open_state(state, key), key, type_name: None };
    let holds = |a: &Attr<'_>| a.usage.0 == document && a.usage.1.span.start <= offset && offset < a.usage.1.span.end;
    target.with(|builder, index, type_ref| {
        let node = builder.diagram.node(index)?;
        let attrs = match (node.kind, type_ref) {
            (NodeKind::AttributeGroup, _) => builder.group_attributes(node.component?)?,
            (_, Some(type_ref)) => match builder.chain(type_ref).shape {
                Shape::Complex(complex) | Shape::SimpleContent(complex) => builder.attributes_of(complex, 0),
                _ => return None,
            },
            _ => return None,
        };
        attrs.list.iter().find(|a| holds(a)).map(|a| builder.full_attribute(a))
    })?
}

fn root_key_of(set: &SchemaSet, id: ComponentId) -> String {
    set.component(id).map(|c| root_key(c.kind, &c.name)).unwrap_or_default()
}

/// The compositors between an element and the element (or component) around it that change how often it may appear.
fn within(diagram: &Diagram, index: usize) -> Option<String> {
    let mut parts = Vec::new();
    let mut at = diagram.node(index).and_then(|n| n.parent);
    for _ in 0..MAX_BASES * 2 {
        let Some(node) = at.and_then(|i| diagram.node(i)) else { break };
        if matches!(node.kind, NodeKind::Element | NodeKind::ComplexType) {
            break;
        }
        let once = node.min == 1 && node.max == Some(1);
        if matches!(node.kind, NodeKind::Sequence | NodeKind::Choice | NodeKind::All | NodeKind::Group) && (node.kind == NodeKind::Choice || !once) {
            let occurs = node.occurrence().map(|o| format!(" ({o})")).unwrap_or_default();
            parts.push(format!("in a {}{occurs}", node.kind.name()));
        }
        at = node.parent;
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}
