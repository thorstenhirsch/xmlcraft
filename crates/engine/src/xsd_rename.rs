//! Renaming a component of an XML Schema (a type, an element, an attribute, a group, an attribute group, or a key) in its
//! declaration and in every reference to it, through the documents that are included and imported.
//!
//! The work is in two steps, so that a new name can be checked while it is typed and so that each document is changed in the text
//! it has when it is changed: [`plan`] finds what is at a place and which documents write it, [`places`] says where one text does.
//! Only the local part of a name is replaced; prefixes, white space and everything else stay as they are written.

use std::collections::BTreeSet;
use std::ops::Range;

use xmlcraft_resolve::{Resolver, normalized};
use xmlcraft_syntax::is_ncname;
use xmlcraft_xsd::model::{
    AttributeDecl, AttributeUses, ComplexContentDef, ComplexTypeDef, ElementDecl, InlineType, Item, Particle, QName, QRef, SchemaDocument,
    SimpleTypeDef, SimpleTypeKind, Span, Term,
};
use xmlcraft_xsd::{ResolvingLoader, XSD_NAMESPACE, load, read_with};

/// The most other schema documents that are looked at for one that includes the one being changed.
const MAX_OTHERS: usize = 64;

/// What kind of component a name belongs to: each kind has its own names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ComponentKind {
    Type,
    Element,
    Attribute,
    Group,
    AttributeGroup,
    /// A `key`, `unique` or `keyref`.
    Constraint,
}

impl ComponentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::Group => "group",
            Self::AttributeGroup => "attribute_group",
            Self::Constraint => "constraint",
        }
    }
}

/// What is being renamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub kind: ComponentKind,
    pub namespace: Option<String>,
    pub name: String,
    /// Declared inside another component, where nothing refers to it by name: only that declaration is changed.
    pub declared_at: Option<usize>,
}

/// How a document is read: the namespace its components are in, and whether it took it from the document that includes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub namespace: Option<String>,
    pub chameleon: bool,
}

/// A document that writes the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Where it was read from; empty for a text with no location.
    pub location: String,
    pub readings: Vec<Reading>,
    pub places: usize,
    /// Whether the component is declared in it (and not only referred to).
    pub declares: bool,
}

/// What a rename of one component would touch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub component: Component,
    /// The documents that write the name, the one asked about first if it does.
    pub files: Vec<File>,
    /// What may have to be changed by hand.
    pub notes: Vec<String>,
    /// The names of the other components of the same kind and namespace.
    taken: BTreeSet<String>,
}

/// Why a name is not changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotOnAName,
    BuiltIn,
    NotDeclared,
    NotAName,
    Unchanged,
    Taken,
    TooLarge,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotOnAName => "there is no name of a schema component at that place",
            Self::BuiltIn => "the name is built into XML Schema or XML and cannot be changed",
            Self::NotDeclared => "no document of the schema that was read declares the name",
            Self::NotAName => "that is not a name (letters, digits, '.', '-' and '_', not starting with a digit, '.' or '-', and no ':')",
            Self::Unchanged => "that is the name it has",
            Self::Taken => "there is a component of this kind with that name already",
            Self::TooLarge => "the text is too large to analyse",
        })
    }
}

impl Plan {
    /// Whether the component can be called `new`.
    pub fn check(&self, new: &str) -> Result<(), Refusal> {
        if !is_ncname(new) {
            return Err(Refusal::NotAName);
        }
        if new == self.component.name {
            return Err(Refusal::Unchanged);
        }
        if self.component.declared_at.is_none() && self.taken.contains(new) {
            return Err(Refusal::Taken);
        }
        Ok(())
    }

    /// How many places the plan touches.
    pub fn places(&self) -> usize {
        self.files.iter().map(|f| f.places).sum()
    }
}

/// One name as a document writes it.
struct Written {
    kind: ComponentKind,
    namespace: Option<String>,
    name: String,
    /// The bytes of the local part; none when the text writes it some other way (with an entity, say).
    range: Option<Range<usize>>,
    /// Where the attribute that holds it is.
    span: Span,
    declares: bool,
    /// A declaration inside another component.
    inside: bool,
    /// The start tag of a declaration.
    tag: Range<usize>,
}

struct Collector<'a> {
    text: &'a str,
    reading: &'a Reading,
    found: Vec<Written>,
    /// The XPath expressions of keys and assertions.
    expressions: Vec<String>,
    /// The span of the last reference, and how many names have been read from it (`memberTypes` holds a list).
    last: (Span, usize),
}

/// The part of `text[span]` that is its `at`th word, and the word.
fn word<'t>(text: &'t str, span: &Span, at: usize) -> Option<(usize, &'t str)> {
    let value = text.get(span.clone())?;
    let mut start = None;
    let mut seen = 0usize;
    for (i, c) in value.char_indices().chain(std::iter::once((value.len(), ' '))) {
        match (start, matches!(c, ' ' | '\t' | '\r' | '\n')) {
            (None, false) => start = Some(i),
            (Some(from), true) => {
                if seen == at {
                    return value.get(from..i).map(|w| (span.start.saturating_add(from), w));
                }
                seen = seen.saturating_add(1);
                start = None;
            }
            _ => {}
        }
    }
    None
}

/// The start tag of the element at `element`: up to the first `>` that is not in an attribute value.
fn start_tag(text: &str, element: &Span) -> Range<usize> {
    let mut quote = None;
    for (at, c) in text.get(element.clone()).unwrap_or_default().char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return element.start..element.start.saturating_add(at).saturating_add(1),
            None => {}
        }
    }
    element.clone()
}

impl Collector<'_> {
    fn declare(&mut self, kind: ComponentKind, name: &Option<String>, span: &Span, element: &Span, inside: bool) {
        let Some(name) = name else { return };
        let range = word(self.text, span, 0).filter(|(_, w)| w == name).map(|(at, w)| at..at.saturating_add(w.len()));
        let namespace = self.reading.namespace.clone();
        let tag = start_tag(self.text, element);
        self.found.push(Written { kind, namespace, name: name.clone(), range, span: span.clone(), declares: true, inside, tag });
    }

    fn refer(&mut self, kind: ComponentKind, to: &QRef) {
        let at = if self.last.0 == to.span { self.last.1 } else { 0 };
        self.last = (to.span.clone(), at.saturating_add(1));
        let range = word(self.text, &to.span, at).and_then(|(start, w)| {
            let local = w.rsplit(':').next().unwrap_or(w);
            let from = start.saturating_add(w.len().saturating_sub(local.len()));
            (local == to.name.local).then(|| from..from.saturating_add(local.len()))
        });
        let mut namespace = to.name.namespace.clone();
        if namespace.is_none() && self.reading.chameleon {
            namespace.clone_from(&self.reading.namespace);
        }
        let name = to.name.local.clone();
        self.found.push(Written { kind, namespace, name, range, span: to.span.clone(), declares: false, inside: false, tag: 0..0 });
    }

    fn document(&mut self, document: &SchemaDocument) {
        if let Some(group) = &document.default_attributes {
            self.refer(ComponentKind::AttributeGroup, &group.reference);
        }
        self.items(&document.items);
    }

    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::SimpleType(definition) => {
                    self.declare(ComponentKind::Type, &definition.name, &definition.name_span, &definition.span, false);
                    self.simple(definition);
                }
                Item::ComplexType(definition) => {
                    self.declare(ComponentKind::Type, &definition.name, &definition.name_span, &definition.span, false);
                    self.complex(definition);
                }
                Item::Group(definition) => {
                    self.declare(ComponentKind::Group, &definition.name, &definition.name_span, &definition.span, false);
                    if let Some(content) = &definition.content {
                        self.particle(content);
                    }
                }
                Item::AttributeGroup(definition) => {
                    self.declare(ComponentKind::AttributeGroup, &definition.name, &definition.name_span, &definition.span, false);
                    self.uses(&definition.uses);
                }
                Item::Element(definition) => self.element(definition, false),
                Item::Attribute(definition) => self.attribute(definition, false),
                Item::Redefine(redefinition) | Item::Override(redefinition) => self.items(&redefinition.items),
                Item::Include(_) | Item::Import(_) | Item::Notation(_) => {}
            }
        }
    }

    fn simple(&mut self, definition: &SimpleTypeDef) {
        match &definition.kind {
            SimpleTypeKind::Restriction { base, inline_base, .. } => {
                if let Some(base) = base {
                    self.refer(ComponentKind::Type, base);
                }
                if let Some(base) = inline_base {
                    self.simple(base);
                }
            }
            SimpleTypeKind::List { item_type, inline_item } => {
                if let Some(item) = item_type {
                    self.refer(ComponentKind::Type, item);
                }
                if let Some(item) = inline_item {
                    self.simple(item);
                }
            }
            SimpleTypeKind::Union { member_types, inline_members } => {
                for member in member_types {
                    self.refer(ComponentKind::Type, member);
                }
                for member in inline_members {
                    self.simple(member);
                }
            }
            SimpleTypeKind::Missing => {}
        }
    }

    fn complex(&mut self, definition: &ComplexTypeDef) {
        self.expressions.extend(definition.asserts.iter().map(|a| a.test.clone()));
        match &definition.content {
            ComplexContentDef::Implicit { particle, attributes } => {
                if let Some(particle) = particle {
                    self.particle(particle);
                }
                self.uses(attributes);
            }
            ComplexContentDef::Simple { base, inline_base, attributes, .. } => {
                if let Some(base) = base {
                    self.refer(ComponentKind::Type, base);
                }
                if let Some(base) = inline_base {
                    self.simple(base);
                }
                self.uses(attributes);
            }
            ComplexContentDef::Complex { base, particle, attributes, .. } => {
                if let Some(base) = base {
                    self.refer(ComponentKind::Type, base);
                }
                if let Some(particle) = particle {
                    self.particle(particle);
                }
                self.uses(attributes);
            }
        }
    }

    fn particle(&mut self, particle: &Particle) {
        match &particle.term {
            Term::Element(element) => self.element(element, true),
            Term::GroupRef(group) => self.refer(ComponentKind::Group, group),
            Term::Sequence(parts) | Term::Choice(parts) | Term::All(parts) => {
                for part in parts {
                    self.particle(part);
                }
            }
            Term::Any(_) => {}
        }
    }

    fn uses(&mut self, uses: &AttributeUses) {
        for attribute in &uses.attributes {
            self.attribute(attribute, true);
        }
        for group in &uses.groups {
            self.refer(ComponentKind::AttributeGroup, &group.reference);
        }
    }

    fn element(&mut self, element: &ElementDecl, inside: bool) {
        match &element.reference {
            Some(to) => self.refer(ComponentKind::Element, to),
            None => self.declare(ComponentKind::Element, &element.name, &element.name_span, &element.span, inside),
        }
        if let Some(to) = &element.type_name {
            self.refer(ComponentKind::Type, to);
        }
        if let Some(to) = &element.substitution_group {
            self.refer(ComponentKind::Element, to);
        }
        self.inline(element.inline_type.as_deref());
        for alternative in &element.alternatives {
            if let Some(to) = &alternative.type_name {
                self.refer(ComponentKind::Type, to);
            }
            self.inline(alternative.inline_type.as_deref());
        }
        for constraint in &element.identity_constraints {
            self.declare(ComponentKind::Constraint, &constraint.name, &constraint.name_span, &constraint.span, false);
            for to in constraint.reference.iter().chain(&constraint.refer) {
                self.refer(ComponentKind::Constraint, to);
            }
            self.expressions.extend(constraint.selector.iter().chain(&constraint.fields).map(|p| p.xpath.clone()));
        }
    }

    fn inline(&mut self, inline: Option<&InlineType>) {
        match inline {
            Some(InlineType::Simple(definition)) => self.simple(definition),
            Some(InlineType::Complex(definition)) => self.complex(definition),
            None => {}
        }
    }

    fn attribute(&mut self, attribute: &AttributeDecl, inside: bool) {
        match &attribute.reference {
            Some(to) => self.refer(ComponentKind::Attribute, to),
            None => self.declare(ComponentKind::Attribute, &attribute.name, &attribute.name_span, &attribute.span, inside),
        }
        if let Some(to) = &attribute.type_name {
            self.refer(ComponentKind::Type, to);
        }
        if let Some(definition) = &attribute.inline_type {
            self.simple(definition);
        }
    }
}

/// The names `text` writes, read as `reading` says, and its XPath expressions.
fn collect(text: &str, location: &str, reading: &Reading) -> (Vec<Written>, Vec<String>) {
    let Some(document) = read_with(text, location, None).document else { return (Vec::new(), Vec::new()) };
    let mut collector = Collector { text, reading, found: Vec::new(), expressions: Vec::new(), last: (0..0, 0) };
    collector.document(&document);
    (collector.found, collector.expressions)
}

/// Whether `written` is a name of `component`.
fn matches(component: &Component, written: &Written) -> bool {
    match component.declared_at {
        // (A local declaration is known by where it is.)
        Some(at) => written.declares && written.inside && written.kind == component.kind && written.span.start == at,
        None => {
            !(written.declares && written.inside)
                && written.kind == component.kind
                && written.namespace == component.namespace
                && written.name == component.name
        }
    }
}

/// The bytes of `text` (read from `location`, in each of the ways `readings` says) that write the name of `component`: the parts to
/// replace with the new name, in order. A local declaration is only found in the text it was planned on.
pub fn places(text: &str, location: &str, component: &Component, readings: &[Reading]) -> Vec<Range<usize>> {
    let mut found = BTreeSet::new();
    for reading in readings {
        let (names, _) = collect(text, location, reading);
        found.extend(names.iter().filter(|n| matches(component, n)).filter_map(|n| n.range.as_ref().map(|r| (r.start, r.end))));
    }
    found.into_iter().map(|(start, end)| start..end).collect()
}

/// The component whose name is at `offset` of the schema document `text`.
pub fn component_at(text: &str, location: &str, offset: usize) -> Option<Component> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES {
        return None;
    }
    let document = read_with(text, location, None).document?;
    let reading = Reading { namespace: document.target_namespace.clone(), chameleon: false };
    let (names, _) = collect(text, location, &reading);
    let inside = |r: &Range<usize>| r.start <= offset && offset <= r.end;
    // The name under the offset; of a list, the one it is on, else the one whose attribute holds it.
    let found = names
        .iter()
        .find(|n| n.range.as_ref().is_some_and(inside) || (n.declares && inside(&n.span)))
        .or_else(|| names.iter().find(|n| inside(&n.span)))
        // On the start tag of a declaration, what it declares (the innermost one).
        .or_else(|| names.iter().filter(|n| n.declares && n.tag.contains(&offset)).min_by_key(|n| n.tag.len()))?;
    Some(Component {
        kind: found.kind,
        namespace: found.namespace.clone(),
        name: found.name.clone(),
        declared_at: (found.declares && found.inside).then_some(found.span.start),
    })
}

/// What renaming the component at `offset` of `text` (read from `location`) would change. `others` are further schema documents
/// (location and text, say the ones that are open): one that includes or imports this one is changed with it.
pub fn plan(text: &str, location: &str, offset: usize, others: &[(String, String)], resolver: &Resolver) -> Result<Plan, Refusal> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES {
        return Err(Refusal::TooLarge);
    }
    let component = component_at(text, location, offset).ok_or(Refusal::NotOnAName)?;
    if matches!(component.namespace.as_deref(), Some(XSD_NAMESPACE | xmlcraft_syntax::XML_NAMESPACE)) {
        return Err(Refusal::BuiltIn);
    }

    // The documents of this schema, and of the others that have this one in theirs: (location, text, readings).
    let mut files: Vec<(String, String, Vec<Reading>)> = Vec::new();
    let here = normalized(location);
    let mut roots = vec![(location.to_owned(), text.to_owned())];
    roots.extend(others.iter().filter(|(other, _)| normalized(other) != here).take(MAX_OTHERS).cloned());
    for (at, (root, root_text)) in roots.iter().enumerate() {
        let mut loader = ResolvingLoader::new(resolver);
        let documents = load(root_text, root, &mut loader);
        if at > 0 && (here.is_empty() || !documents.list.iter().any(|d| normalized(&d.document.location) == here)) {
            continue;
        }
        for (index, loaded) in documents.list.iter().enumerate() {
            let place = &loaded.document.location;
            let read = if index == 0 {
                Some(root_text.as_str())
            } else if normalized(place) == here && !here.is_empty() {
                Some(text)
            } else {
                loader.read.iter().find(|(read, _)| read == place).map(|(_, text)| text.as_str())
            };
            let Some(read) = read else { continue };
            let reading = Reading { namespace: loaded.namespace.clone(), chameleon: loaded.chameleon };
            let wanted = normalized(place);
            match files.iter_mut().find(|(known, _, _)| normalized(known) == wanted) {
                Some((_, _, readings)) => {
                    if !readings.contains(&reading) {
                        readings.push(reading);
                    }
                }
                None => files.push((place.clone(), read.to_owned(), vec![reading])),
            }
        }
    }
    // (The document asked about is read the way the schema that includes it reads it.)
    let mut component = component;
    if component.declared_at.is_none()
        && let Some((_, _, readings)) = files.first()
        && let Some(reading) = readings.iter().find(|r| r.chameleon)
        && component.namespace.is_none()
    {
        component.namespace.clone_from(&reading.namespace);
    }

    let mut out = Vec::new();
    let mut taken = BTreeSet::new();
    let mut declared = false;
    let mut unreadable = 0usize;
    let mut mentioned = 0usize;
    for (index, (place, read, readings)) in files.into_iter().enumerate() {
        // A local declaration is in the document asked about and nowhere else.
        if component.declared_at.is_some() && index > 0 {
            break;
        }
        let mut ranges = BTreeSet::new();
        let mut declares = false;
        for (at, reading) in readings.iter().enumerate() {
            let (names, expressions) = collect(&read, &place, reading);
            for name in &names {
                if matches(&component, name) {
                    match &name.range {
                        Some(range) => {
                            ranges.insert((range.start, range.end));
                            declares |= name.declares;
                        }
                        None if at == 0 => unreadable = unreadable.saturating_add(1),
                        None => {}
                    }
                } else if name.declares && !name.inside && name.kind == component.kind && name.namespace == component.namespace {
                    taken.insert(name.name.clone());
                }
            }
            if at == 0 && matches!(component.kind, ComponentKind::Element | ComponentKind::Attribute) {
                mentioned = mentioned.saturating_add(expressions.iter().filter(|e| names_step(e, &component.name)).count());
            }
        }
        declared |= declares;
        if !ranges.is_empty() {
            out.push(File { location: place, readings, places: ranges.len(), declares });
        }
    }
    if !declared {
        return Err(Refusal::NotDeclared);
    }
    let mut notes = Vec::new();
    if mentioned > 0 {
        notes.push(format!("XPath expressions of keys or assertions name {}: they are not changed ({mentioned}).", component.name));
    }
    if unreadable > 0 {
        notes.push(format!("{unreadable} places write the name with an entity or a character reference and are not changed."));
    }
    Ok(Plan { component, files: out, notes, taken })
}

/// Whether the XPath expression has a step or a name test whose local part is `name`.
fn names_step(expression: &str, name: &str) -> bool {
    expression.split(|c: char| !(xmlcraft_syntax::is_name_char(c))).any(|token| token.rsplit(':').next() == Some(name))
}

/// Whether `text` may be a schema document: a cheap look, so that only those are read when others are open.
pub fn could_be_a_schema(text: &str) -> bool {
    text.contains(XSD_NAMESPACE)
}

/// The local part of `name` as [`Plan`] and messages write it.
pub fn expanded(component: &Component) -> QName {
    QName { namespace: component.namespace.clone(), local: component.name.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtd_assist::tests::resolver;

    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t">
  <xs:element name="Item" type="t:Item"/>
  <xs:element name="list">
    <xs:complexType>
      <xs:sequence>
        <xs:element ref=" t:Item " maxOccurs="unbounded"/>
        <xs:element name="Item" type="xs:string"/>
      </xs:sequence>
    </xs:complexType>
    <xs:key name="ids"><xs:selector xpath="t:Item"/><xs:field xpath="@id"/></xs:key>
    <xs:keyref name="refs" refer="t:ids"><xs:selector xpath="t:other"/><xs:field xpath="@of"/></xs:keyref>
  </xs:element>
  <xs:complexType name="Item"><xs:attribute name="id" type="xs:string"/></xs:complexType>
  <xs:complexType name="Big"><xs:complexContent><xs:extension base="t:Item"/></xs:complexContent></xs:complexType>
  <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
  <xs:simpleType name="Codes"><xs:union memberTypes="xs:int  t:Code"/></xs:simpleType>
</xs:schema>"#;

    fn renamed(text: &str, offset: usize, new: &str) -> Result<String, Refusal> {
        let resolver = resolver(&[]);
        let plan = plan(text, "", offset, &[], &resolver)?;
        plan.check(new)?;
        let file = plan.files.first().ok_or(Refusal::NotOnAName)?;
        let mut out = text.to_owned();
        for range in places(text, "", &plan.component, &file.readings).into_iter().rev() {
            out.replace_range(range, new);
        }
        Ok(out)
    }

    fn at(needle: &str, inside: &str) -> usize {
        XSD.find(needle).map_or(0, |i| i + needle.find(inside).unwrap_or(0) + 1)
    }

    #[test]
    fn a_type_is_renamed_where_it_is_declared_and_used_and_nowhere_else() {
        let out = renamed(XSD, at("type=\"t:Item\"", "Item"), "Entry").expect("renames");
        assert_eq!(
            out,
            XSD.replace("type=\"t:Item\"", "type=\"t:Entry\"")
                .replace("<xs:complexType name=\"Item\">", "<xs:complexType name=\"Entry\">")
                .replace("base=\"t:Item\"", "base=\"t:Entry\"")
        );
    }

    #[test]
    fn a_global_element_is_not_the_local_one_of_the_same_name() {
        let out = renamed(XSD, at("<xs:element name=\"Item\" type=\"t:Item\"/>", "Item"), "Entry").expect("renames");
        assert_eq!(
            out,
            XSD.replace("name=\"Item\" type=\"t:Item\"", "name=\"Entry\" type=\"t:Item\"").replace("ref=\" t:Item \"", "ref=\" t:Entry \"")
        );
        let plan = plan(XSD, "", at("ref=\" t:Item \"", "Item"), &[], &resolver(&[])).expect("plans");
        assert!(plan.notes.iter().any(|n| n.contains("XPath")), "{:?}", plan.notes);
        // The local one is only its declaration.
        let out = renamed(XSD, at("<xs:element name=\"Item\" type=\"xs:string\"/>", "Item"), "Other").expect("renames");
        assert_eq!(out, XSD.replace("name=\"Item\" type=\"xs:string\"", "name=\"Other\" type=\"xs:string\""));
    }

    #[test]
    fn members_of_a_list_and_keys_are_found() {
        let out = renamed(XSD, at("t:Code\"", "Code"), "Sku").expect("renames");
        assert_eq!(out, XSD.replace("name=\"Code\"", "name=\"Sku\"").replace("xs:int  t:Code", "xs:int  t:Sku"));
        let out = renamed(XSD, at("refer=\"t:ids\"", "ids"), "codes").expect("renames");
        assert_eq!(out, XSD.replace("name=\"ids\"", "name=\"codes\"").replace("refer=\"t:ids\"", "refer=\"t:codes\""));
    }

    #[test]
    fn what_cannot_be_renamed_is_said() {
        let refused = |needle: &str, inside: &str, new: &str| renamed(XSD, at(needle, inside), new).expect_err(new);
        assert_eq!(refused("type=\"xs:string\"/>", "string", "text"), Refusal::BuiltIn);
        assert_eq!(refused("name=\"Big\"", "Big", "Item"), Refusal::Taken);
        assert_eq!(refused("name=\"Big\"", "Big", "Big"), Refusal::Unchanged);
        assert_eq!(refused("name=\"Big\"", "Big", "a:b"), Refusal::NotAName);
        assert_eq!(refused("targetNamespace=\"urn:t\"", "urn", "x"), Refusal::NotOnAName);
        assert_eq!(refused("<xs:schema", "schema", "x"), Refusal::NotOnAName);
    }

    #[test]
    fn the_tag_of_a_declaration_stands_for_what_it_declares() {
        let out = renamed(XSD, at("<xs:simpleType name=\"Code\">", "simpleType"), "Sku").expect("renames");
        assert_eq!(out, XSD.replace("name=\"Code\"", "name=\"Sku\"").replace("xs:int  t:Code", "xs:int  t:Sku"));
    }

    /// A schema of three files: the one that includes, one it includes that has no namespace of its own (a chameleon), and one it
    /// imports.
    const MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" xmlns:o="urn:o" targetNamespace="urn:t">
  <xs:include schemaLocation="types.xsd"/>
  <xs:import namespace="urn:o" schemaLocation="other.xsd"/>
  <xs:element name="a" type="t:Code"/>
  <xs:element name="b" type="o:Code"/>
</xs:schema>"#;
    const TYPES: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
  <xs:element name="c" type="Code"/>
</xs:schema>"#;
    const OTHER: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:o">
  <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
</xs:schema>"#;

    /// The files after renaming what is at `offset` of `from`, in the order the plan names them.
    fn renamed_files(from: &str, offset: usize, others: &[(String, String)]) -> Vec<(String, String)> {
        let files = [("/s/main.xsd", MAIN), ("/s/types.xsd", TYPES), ("/s/other.xsd", OTHER)];
        let text = files.iter().find(|(l, _)| *l == from).map_or("", |(_, t)| t);
        let plan = plan(text, from, offset, others, &resolver(&files)).expect("plans");
        plan.files
            .iter()
            .map(|file| {
                let mut text = files.iter().find(|(l, _)| file.location.ends_with(l.trim_start_matches("/s/"))).map_or("", |(_, t)| t).to_owned();
                for range in places(&text, &file.location, &plan.component, &file.readings).into_iter().rev() {
                    text.replace_range(range, "Sku");
                }
                (file.location.clone(), text)
            })
            .collect()
    }

    #[test]
    fn the_files_of_a_schema_are_changed_together_and_another_namespace_is_left_alone() {
        let at = MAIN.find("t:Code").map_or(0, |i| i + 3);
        let out = renamed_files("/s/main.xsd", at, &[]);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out.first().map(|f| f.1.as_str()), Some(MAIN.replace("t:Code", "t:Sku").as_str()));
        assert_eq!(out.get(1).map(|f| f.1.as_str()), Some(TYPES.replace("\"Code\"", "\"Sku\"").as_str()), "{out:?}");
        // The other namespace's type of the same name.
        let at = MAIN.find("o:Code").map_or(0, |i| i + 3);
        let out = renamed_files("/s/main.xsd", at, &[]);
        assert_eq!(out.iter().map(|f| f.1.clone()).collect::<Vec<_>>(), [MAIN.replace("o:Code", "o:Sku"), OTHER.replace("\"Code\"", "\"Sku\"")]);
    }

    #[test]
    fn a_schema_that_includes_the_file_is_changed_when_it_is_given() {
        let at = TYPES.find("name=\"Code\"").map_or(0, |i| i + 7);
        // Alone, the included file knows nothing of the one that includes it.
        let out = renamed_files("/s/types.xsd", at, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        let out = renamed_files("/s/types.xsd", at, &[("/s/main.xsd".to_owned(), MAIN.to_owned())]);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out.first().map(|f| f.1.as_str()), Some(TYPES.replace("\"Code\"", "\"Sku\"").as_str()));
        assert_eq!(out.get(1).map(|f| f.1.as_str()), Some(MAIN.replace("t:Code", "t:Sku").as_str()), "{out:?}");
    }

    proptest::proptest! {
        /// Whatever the place and the text, nothing panics and every place found is inside the text on character boundaries.
        #[test]
        fn any_offset_and_any_cut_of_a_schema(cut in 0usize..1400, offset in 0usize..1500) {
            let text = XSD.get(..cut).unwrap_or(XSD);
            if let Ok(plan) = plan(text, "", offset, &[], &resolver(&[])) {
                for file in &plan.files {
                    for range in places(text, "", &plan.component, &file.readings) {
                        proptest::prop_assert!(text.get(range.clone()).is_some_and(|part| part == plan.component.name), "{range:?}");
                    }
                }
            }
        }
    }
}
