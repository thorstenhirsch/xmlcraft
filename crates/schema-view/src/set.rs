//! The components of a schema set: every named definition of every document, by symbol space and name, with what refers to what.
//!
//! It works on the documents as they are written (not on the assembled schema), because a diagram shows group references, attribute
//! groups, extensions and annotations where they are, and because it must show what it can of a schema that does not assemble.
//! `xs:redefine` and `xs:override` are applied the way the assembler applies them: the definition that stands is the one listed, and a
//! redefinition's reference to its own name means what it redefines.

use std::collections::{HashMap, HashSet};

use xmlcraft_xsd::model::{
    Annotation, AttributeDecl, AttributeUses, ComplexContentDef, ComplexTypeDef, ElementDecl, Form, InlineType, Item, Particle, QName, SimpleTypeDef,
    SimpleTypeKind, Term,
};
use xmlcraft_xsd::{Documents, XSD_NAMESPACE, standing_definitions};

use crate::text;

/// The most named components a schema set is shown with.
pub const MAX_COMPONENTS: usize = 20_000;
/// The most characters of the documentation of one component.
pub const MAX_DOCUMENTATION: usize = 16 * 1024;
/// How deep the particles and inline types of one definition are walked for references.
const MAX_WALK: usize = 256;

/// A symbol space of XSD: a simple and a complex type share their names, the others have their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Space {
    Element,
    Type,
    Group,
    AttributeGroup,
    Attribute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ComponentKind {
    Element,
    ComplexType,
    SimpleType,
    Group,
    AttributeGroup,
    Attribute,
}

impl ComponentKind {
    pub const ALL: [ComponentKind; 6] = [Self::Element, Self::ComplexType, Self::SimpleType, Self::Group, Self::AttributeGroup, Self::Attribute];

    pub fn space(self) -> Space {
        match self {
            Self::Element => Space::Element,
            Self::ComplexType | Self::SimpleType => Space::Type,
            Self::Group => Space::Group,
            Self::AttributeGroup => Space::AttributeGroup,
            Self::Attribute => Space::Attribute,
        }
    }

    /// The name of the kind, as used in tool arguments and results.
    pub fn name(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::ComplexType => "complexType",
            Self::SimpleType => "simpleType",
            Self::Group => "group",
            Self::AttributeGroup => "attributeGroup",
            Self::Attribute => "attribute",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    /// The kind as a heading says it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Element => "Element",
            Self::ComplexType => "Complex type",
            Self::SimpleType => "Simple type",
            Self::Group => "Model group",
            Self::AttributeGroup => "Attribute group",
            Self::Attribute => "Attribute",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(pub usize);

/// A named definition.
#[derive(Debug)]
pub struct Component {
    pub kind: ComponentKind,
    pub name: QName,
    /// The schema document it is written in (an index into [`SchemaSet::documents`]).
    pub document: usize,
    /// The definition as written.
    pub item: Item,
    /// The definition this one redefines (`xs:redefine`), which its references to its own name mean.
    pub previous: Option<ComponentId>,
}

impl Component {
    /// The byte range of its name in its document.
    pub fn name_span(&self) -> std::ops::Range<usize> {
        match &self.item {
            Item::Element(d) => d.name_span.clone(),
            Item::Attribute(d) => d.name_span.clone(),
            Item::SimpleType(d) => d.name_span.clone(),
            Item::ComplexType(d) => d.name_span.clone(),
            Item::Group(d) => d.name_span.clone(),
            Item::AttributeGroup(d) => d.name_span.clone(),
            _ => 0..0,
        }
    }

    /// The byte range of the whole definition.
    pub fn span(&self) -> std::ops::Range<usize> {
        match &self.item {
            Item::Element(d) => d.span.clone(),
            Item::Attribute(d) => d.span.clone(),
            Item::SimpleType(d) => d.span.clone(),
            Item::ComplexType(d) => d.span.clone(),
            Item::Group(d) => d.span.clone(),
            Item::AttributeGroup(d) => d.span.clone(),
            _ => 0..0,
        }
    }

    pub fn annotation(&self) -> Option<&Annotation> {
        match &self.item {
            Item::Element(d) => d.annotation.as_ref(),
            Item::Attribute(d) => d.annotation.as_ref(),
            Item::SimpleType(d) => d.annotation.as_ref(),
            Item::ComplexType(d) => d.annotation.as_ref(),
            Item::Group(d) => d.annotation.as_ref(),
            Item::AttributeGroup(d) => d.annotation.as_ref(),
            _ => None,
        }
    }

    pub fn documentation(&self) -> Option<String> {
        documentation_of(self.annotation())
    }
}

/// The documentation of an annotation: the parts in English or without a language when there are any, else all of them.
pub fn documentation_of(annotation: Option<&Annotation>) -> Option<String> {
    let docs = &annotation?.documentation;
    let english = |d: &&xmlcraft_xsd::model::Documentation| {
        d.lang.as_deref().is_none_or(|l| l.is_empty() || l.eq_ignore_ascii_case("en") || l.to_ascii_lowercase().starts_with("en-"))
    };
    let chosen: Vec<&xmlcraft_xsd::model::Documentation> =
        if docs.iter().any(|d| english(&d)) { docs.iter().filter(english).collect() } else { docs.iter().collect() };
    let mut out = String::new();
    for doc in chosen {
        let part = text::paragraphs(&doc.text, MAX_DOCUMENTATION.saturating_sub(out.len()));
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&part);
        if out.len() >= MAX_DOCUMENTATION {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The components that share a name: whether each is written inside a redefinition or override, where, and which.
type ByName = HashMap<(Space, QName), Vec<(bool, usize, ComponentId)>>;

/// What a schema document says about the components written in it.
#[derive(Debug, Clone)]
pub struct DocumentInfo {
    /// The document was made only to import others (several schemas a document names): it is not one of the schema's own.
    pub wrapper: bool,
    /// Where it was read from.
    pub location: String,
    /// The namespace its components are in (the including document's for a chameleon).
    pub namespace: Option<String>,
    pub target_namespace: Option<String>,
    pub chameleon: bool,
    pub element_qualified: bool,
    pub attribute_qualified: bool,
    /// The annotations of the schema element itself.
    pub documentation: Option<String>,
}

/// The components of a schema set.
#[derive(Debug, Default)]
pub struct SchemaSet {
    documents: Vec<DocumentInfo>,
    components: Vec<Component>,
    names: HashMap<(Space, QName), ComponentId>,
    listed: Vec<ComponentId>,
    substitutes: HashMap<ComponentId, Vec<ComponentId>>,
    users: HashMap<ComponentId, Vec<ComponentId>>,
    truncated: bool,
}

impl SchemaSet {
    /// The components of `documents` (as `xmlcraft_xsd::load` gave them).
    pub fn new(documents: &Documents) -> Self {
        let mut set = Self::default();
        for loaded in &documents.list {
            let d = &loaded.document;
            let annotations: Vec<String> = d.annotations.iter().filter_map(|a| documentation_of(Some(a))).collect();
            set.documents.push(DocumentInfo {
                wrapper: false,
                location: loaded.location.clone(),
                namespace: loaded.namespace.clone(),
                target_namespace: d.target_namespace.clone(),
                chameleon: loaded.chameleon,
                element_qualified: d.element_form_default == Form::Qualified,
                attribute_qualified: d.attribute_form_default == Form::Qualified,
                documentation: (!annotations.is_empty()).then(|| annotations.join("\n\n")),
            });
        }
        set.collect(documents);
        set.index_references();
        set
    }

    /// Register every definition that stands, redefinitions over what they redefine.
    fn collect(&mut self, documents: &Documents) {
        // The children of the redefinitions, to tell them from the definitions they redefine.
        let mut redefinitions: HashSet<*const Item> = HashSet::new();
        for loaded in &documents.list {
            for item in &loaded.document.items {
                if let Item::Redefine(r) = item {
                    redefinitions.extend(r.items.iter().map(std::ptr::from_ref));
                }
            }
        }
        // For each name: (not a redefinition, document, component).
        let mut by_key: ByName = HashMap::new();
        let mut order: Vec<(Space, QName)> = Vec::new();
        for (document, item) in standing_definitions(&documents.list) {
            let Some((kind, name)) = kind_and_name(item) else { continue };
            if self.components.len() >= MAX_COMPONENTS {
                self.truncated = true;
                break;
            }
            let namespace = self.documents.get(document).and_then(|d| d.namespace.clone());
            let name = QName { namespace, local: name.to_owned() };
            let id = ComponentId(self.components.len());
            self.components.push(Component { kind, name: name.clone(), document, item: item.clone(), previous: None });
            let key = (kind.space(), name);
            let entry = by_key.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                Vec::new()
            });
            entry.push((!redefinitions.contains(&std::ptr::from_ref(item)), document, id));
        }
        for key in order {
            let Some(mut definitions) = by_key.remove(&key) else { continue };
            definitions.sort_unstable();
            let Some(&(original, _, effective)) = definitions.first() else { continue };
            // A chain: each redefinition redefines the next, the last one the original. (Two plain definitions of one name are a
            // mistake of the schema; the first stands.)
            if !original {
                for pair in definitions.windows(2) {
                    if let [(_, _, later), (_, _, earlier)] = pair
                        && let Some(c) = self.components.get_mut(later.0)
                    {
                        c.previous = Some(*earlier);
                    }
                }
            }
            self.names.insert(key, effective);
            self.listed.push(effective);
        }
        let position = |id: &ComponentId| self.components.get(id.0).map(|c| (c.document, c.span().start)).unwrap_or_default();
        self.listed.sort_by_key(position);
    }

    fn index_references(&mut self) {
        let mut substitutes: HashMap<ComponentId, Vec<ComponentId>> = HashMap::new();
        let mut users: HashMap<ComponentId, Vec<ComponentId>> = HashMap::new();
        for &id in &self.listed {
            let Some(component) = self.component(id) else { continue };
            let document = component.document;
            if let Item::Element(e) = &component.item
                && let Some(head) = &e.substitution_group
                && let Some(head) = self.resolve_from(document, Space::Element, &head.name)
                && head != id
            {
                substitutes.entry(head).or_default().push(id);
            }
            let mut seen = HashSet::new();
            visit_references(&component.item, &mut |space, name| {
                let target = self.resolve_from(document, space, name);
                if let Some(target) = target
                    && target != id
                    && seen.insert(target)
                {
                    users.entry(target).or_default().push(id);
                }
            });
        }
        self.substitutes = substitutes;
        self.users = users;
    }

    pub fn documents(&self) -> &[DocumentInfo] {
        &self.documents
    }

    /// Say that the first document was made only to import the others.
    pub fn mark_wrapper(&mut self) {
        if let Some(first) = self.documents.first_mut() {
            first.wrapper = true;
        }
    }

    pub fn component(&self, id: ComponentId) -> Option<&Component> {
        self.components.get(id.0)
    }

    /// The components that stand, in the order of the documents and of each document.
    pub fn components(&self) -> impl Iterator<Item = (ComponentId, &Component)> {
        self.listed.iter().filter_map(|&id| self.component(id).map(|c| (id, c)))
    }

    /// The components of one kind, in order.
    pub fn of_kind(&self, kind: ComponentKind) -> impl Iterator<Item = (ComponentId, &Component)> {
        self.components().filter(move |(_, c)| c.kind == kind)
    }

    /// Whether components were left out because there are too many ([`MAX_COMPONENTS`]).
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn find(&self, space: Space, name: &QName) -> Option<ComponentId> {
        self.names.get(&(space, name.clone())).copied()
    }

    /// The name a reference written in document `document` means: a chameleon's unqualified names are in the namespace it took.
    pub fn qualify(&self, document: usize, name: &QName) -> QName {
        match self.documents.get(document) {
            Some(d) if d.chameleon && name.namespace.is_none() => QName { namespace: d.namespace.clone(), local: name.local.clone() },
            _ => name.clone(),
        }
    }

    /// The component a reference written in document `document` means.
    pub fn resolve_from(&self, document: usize, space: Space, name: &QName) -> Option<ComponentId> {
        self.find(space, &self.qualify(document, name))
    }

    /// [`Self::resolve_from`] for a reference a redefinition may make to what it redefines (the base of a type, the reference of a
    /// group or attribute group to itself): written inside `inside`, a name of its own means the definition before it.
    pub fn resolve_base(&self, document: usize, space: Space, name: &QName, inside: Option<ComponentId>) -> Option<ComponentId> {
        let name = self.qualify(document, name);
        if let Some(c) = inside.and_then(|id| self.component(id))
            && c.kind.space() == space
            && c.name == name
            && let Some(previous) = c.previous
        {
            return Some(previous);
        }
        self.find(space, &name)
    }

    /// Whether a name is one of the built-in types of XML Schema.
    pub fn is_builtin(name: &QName) -> bool {
        name.namespace.as_deref() == Some(XSD_NAMESPACE)
    }

    /// The global elements whose substitution group head is `head`, directly or through other members, in order.
    pub fn substitutes(&self, head: ComponentId) -> Vec<ComponentId> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([head]);
        let mut at = 0usize;
        let mut queue = vec![head];
        while let Some(&next) = queue.get(at) {
            at += 1;
            for &member in self.substitutes.get(&next).map(Vec::as_slice).unwrap_or_default() {
                if seen.insert(member) {
                    out.push(member);
                    queue.push(member);
                }
            }
        }
        out
    }

    /// The components that refer to `id`, in order.
    pub fn users(&self, id: ComponentId) -> &[ComponentId] {
        self.users.get(&id).map(Vec::as_slice).unwrap_or_default()
    }

    /// The global elements, those no definition refers to first: the likely roots of a document.
    pub fn root_elements(&self) -> Vec<ComponentId> {
        let (unused, used): (Vec<ComponentId>, Vec<ComponentId>) =
            self.of_kind(ComponentKind::Element).map(|(id, _)| id).partition(|id| self.users(*id).is_empty());
        unused.into_iter().chain(used).collect()
    }

    /// The component written as `name`, where `name` is `{namespace}local` or a local name (of the first component of that local
    /// name, in order); `kind` narrows it.
    pub fn lookup(&self, name: &str, kind: Option<ComponentKind>) -> Option<ComponentId> {
        let (namespace, local) = match name.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
            Some((ns, local)) => (Some((!ns.is_empty()).then(|| ns.to_owned())), local),
            None => (None, name),
        };
        let order = |k: ComponentKind| ComponentKind::ALL.iter().position(|x| *x == k).unwrap_or(ComponentKind::ALL.len());
        self.components()
            .filter(|(_, c)| kind.is_none_or(|k| c.kind == k) && c.name.local == local && namespace.as_ref().is_none_or(|ns| c.name.namespace == *ns))
            .min_by_key(|(_, c)| order(c.kind))
            .map(|(id, _)| id)
    }
}

fn kind_and_name(item: &Item) -> Option<(ComponentKind, &str)> {
    Some(match item {
        Item::Element(d) => (ComponentKind::Element, d.name.as_deref()?),
        Item::Attribute(d) => (ComponentKind::Attribute, d.name.as_deref()?),
        Item::SimpleType(d) => (ComponentKind::SimpleType, d.name.as_deref()?),
        Item::ComplexType(d) => (ComponentKind::ComplexType, d.name.as_deref()?),
        Item::Group(d) => (ComponentKind::Group, d.name.as_deref()?),
        Item::AttributeGroup(d) => (ComponentKind::AttributeGroup, d.name.as_deref()?),
        Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) | Item::Notation(_) => return None,
    })
}

/// Every reference by name a definition makes, with the symbol space it is looked up in.
fn visit_references(item: &Item, out: &mut dyn FnMut(Space, &QName)) {
    match item {
        Item::Element(d) => element_refs(d, out, 0),
        Item::Attribute(d) => attribute_refs(d, out, 0),
        Item::SimpleType(d) => simple_refs(d, out, 0),
        Item::ComplexType(d) => complex_refs(d, out, 0),
        Item::Group(d) => {
            if let Some(content) = &d.content {
                particle_refs(content, out, 0);
            }
        }
        Item::AttributeGroup(d) => uses_refs(&d.uses, out, 0),
        Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) | Item::Notation(_) => {}
    }
}

fn element_refs(d: &ElementDecl, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    if let Some(r) = &d.reference {
        out(Space::Element, &r.name);
    }
    if let Some(r) = &d.type_name {
        out(Space::Type, &r.name);
    }
    if let Some(r) = &d.substitution_group {
        out(Space::Element, &r.name);
    }
    match d.inline_type.as_deref() {
        Some(InlineType::Simple(t)) => simple_refs(t, out, depth + 1),
        Some(InlineType::Complex(t)) => complex_refs(t, out, depth + 1),
        None => {}
    }
}

fn attribute_refs(d: &AttributeDecl, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    if let Some(r) = &d.reference {
        out(Space::Attribute, &r.name);
    }
    if let Some(r) = &d.type_name {
        out(Space::Type, &r.name);
    }
    if let Some(t) = &d.inline_type {
        simple_refs(t, out, depth + 1);
    }
}

fn simple_refs(d: &SimpleTypeDef, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    if depth > MAX_WALK {
        return;
    }
    match &d.kind {
        SimpleTypeKind::Restriction { base, inline_base, .. } => {
            if let Some(r) = base {
                out(Space::Type, &r.name);
            }
            if let Some(t) = inline_base {
                simple_refs(t, out, depth + 1);
            }
        }
        SimpleTypeKind::List { item_type, inline_item } => {
            if let Some(r) = item_type {
                out(Space::Type, &r.name);
            }
            if let Some(t) = inline_item {
                simple_refs(t, out, depth + 1);
            }
        }
        SimpleTypeKind::Union { member_types, inline_members } => {
            for r in member_types {
                out(Space::Type, &r.name);
            }
            for t in inline_members {
                simple_refs(t, out, depth + 1);
            }
        }
        SimpleTypeKind::Missing => {}
    }
}

fn complex_refs(d: &ComplexTypeDef, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    if depth > MAX_WALK {
        return;
    }
    match &d.content {
        ComplexContentDef::Implicit { particle, attributes } => {
            if let Some(p) = particle {
                particle_refs(p, out, depth + 1);
            }
            uses_refs(attributes, out, depth);
        }
        ComplexContentDef::Simple { base, inline_base, attributes, .. } => {
            if let Some(r) = base {
                out(Space::Type, &r.name);
            }
            if let Some(t) = inline_base {
                simple_refs(t, out, depth + 1);
            }
            uses_refs(attributes, out, depth);
        }
        ComplexContentDef::Complex { base, particle, attributes, .. } => {
            if let Some(r) = base {
                out(Space::Type, &r.name);
            }
            if let Some(p) = particle {
                particle_refs(p, out, depth + 1);
            }
            uses_refs(attributes, out, depth);
        }
    }
}

fn particle_refs(p: &Particle, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    if depth > MAX_WALK {
        return;
    }
    match &p.term {
        Term::Element(e) => element_refs(e, out, depth + 1),
        Term::GroupRef(r) => out(Space::Group, &r.name),
        Term::Sequence(list) | Term::Choice(list) | Term::All(list) => {
            for p in list {
                particle_refs(p, out, depth + 1);
            }
        }
        Term::Any(_) => {}
    }
}

fn uses_refs(uses: &AttributeUses, out: &mut dyn FnMut(Space, &QName), depth: usize) {
    for a in &uses.attributes {
        attribute_refs(a, out, depth);
    }
    for g in &uses.groups {
        out(Space::AttributeGroup, &g.reference.name);
    }
}
