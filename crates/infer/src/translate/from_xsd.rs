//! An XML Schema as a DTD: one declaration for each element name, written as the documents write it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use xmlcraft_syntax::{XML_NAMESPACE, is_name_char};
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::schema::{ContentType, ElementId, Particle, Schema, Term, TypeKind};
use xmlcraft_xsd::{SimpleType, XSD_NAMESPACE};

use super::{Notes, Translated, comment};

/// The most times a particle is written out to say how often it may occur.
const MAX_COPIES: u32 = 8;
/// The most names and groups one content model is written with.
const MAX_MODEL: usize = 2000;
/// How deep the groups of a content model are followed.
const MAX_DEPTH: usize = 64;
/// The most values an attribute's list is written with.
const MAX_VALUES: usize = 200;
/// The most elements one DTD declares.
const MAX_ELEMENTS: usize = 20_000;

/// A content particle of a DTD.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cp {
    Name(String),
    Seq(Vec<Cp>),
    Choice(Vec<Cp>),
    /// `?`, `*` or `+`.
    Rep(Box<Cp>, char),
}

impl Cp {
    fn size(&self) -> usize {
        match self {
            Cp::Name(_) => 1,
            Cp::Seq(items) | Cp::Choice(items) => items.iter().map(Cp::size).sum::<usize>() + 1,
            Cp::Rep(inner, _) => inner.size(),
        }
    }

    fn names<'a>(&'a self, out: &mut BTreeSet<&'a str>) {
        match self {
            Cp::Name(name) => {
                out.insert(name);
            }
            Cp::Seq(items) | Cp::Choice(items) => items.iter().for_each(|i| i.names(out)),
            Cp::Rep(inner, _) => inner.names(out),
        }
    }

    fn write(&self, out: &mut String) {
        match self {
            Cp::Name(name) => out.push_str(name),
            Cp::Seq(items) | Cp::Choice(items) => {
                let between = if matches!(self, Cp::Seq(_)) { ", " } else { " | " };
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(between);
                    }
                    item.write(out);
                }
                out.push(')');
            }
            Cp::Rep(inner, mark) => {
                inner.write(out);
                out.push(*mark);
            }
        }
    }
}

/// `cp` with `mark` after it (a mark after a mark is one mark).
fn repeated(cp: Cp, mark: char) -> Cp {
    match cp {
        Cp::Rep(inner, first) => Cp::Rep(inner, if first == mark { first } else { '*' }),
        other => Cp::Rep(Box::new(other), mark),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Model {
    Empty,
    Text,
    Any,
    /// Text and these elements, in any order.
    Mixed(BTreeSet<String>),
    Children(Cp),
}

impl Model {
    fn write(&self) -> String {
        match self {
            Model::Empty => "EMPTY".to_owned(),
            Model::Any => "ANY".to_owned(),
            Model::Text => "(#PCDATA)".to_owned(),
            Model::Mixed(names) if names.is_empty() => "(#PCDATA)".to_owned(),
            Model::Mixed(names) => {
                format!("(#PCDATA | {})*", names.iter().map(String::as_str).collect::<Vec<_>>().join(" | "))
            }
            Model::Children(cp) => {
                let mut out = String::new();
                cp.write(&mut out);
                if out.starts_with('(') { out } else { format!("({out})") }
            }
        }
    }

    fn names(&self) -> BTreeSet<String> {
        match self {
            Model::Mixed(names) => names.clone(),
            Model::Children(cp) => {
                let mut names = BTreeSet::new();
                cp.names(&mut names);
                names.into_iter().map(str::to_owned).collect()
            }
            _ => BTreeSet::new(),
        }
    }

    /// A model that lets in what either of the two does.
    fn or(self, other: Self) -> Self {
        if self == other {
            return self;
        }
        match (self, other) {
            (Model::Any, _) | (_, Model::Any) => Model::Any,
            (Model::Text, Model::Empty) | (Model::Empty, Model::Text) => Model::Text,
            (a, b) => {
                let text = |m: &Model| matches!(m, Model::Text | Model::Mixed(_));
                let mixed = text(&a) || text(&b);
                let mut names = a.names();
                names.extend(b.names());
                if mixed {
                    Model::Mixed(names)
                } else if names.is_empty() {
                    Model::Empty
                } else {
                    Model::Children(repeated(Cp::Choice(names.into_iter().map(Cp::Name).collect()), '*'))
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Presence {
    Required,
    Implied,
    Fixed(String),
    Default(String),
}

#[derive(Clone, Debug)]
struct Attribute {
    name: String,
    ty: String,
    presence: Presence,
}

#[derive(Debug)]
struct Declaration {
    name: String,
    model: Model,
    attributes: Vec<Attribute>,
}

struct Writer<'a> {
    schema: &'a Schema,
    /// The prefix of each namespace (an empty one: the default namespace).
    prefixes: BTreeMap<String, String>,
    /// The elements that may stand where each head of a substitution group does.
    members: HashMap<ElementId, Vec<ElementId>>,
    notes: Notes,
}

/// Why a content model cannot be written as particles.
struct AnyContent;

impl Writer<'_> {
    fn name(&self, name: &QName) -> String {
        match name.namespace.as_deref() {
            Some(XML_NAMESPACE) => format!("xml:{}", name.local),
            Some(namespace) => match self.prefixes.get(namespace).filter(|p| !p.is_empty()) {
                Some(prefix) => format!("{prefix}:{}", name.local),
                None => name.local.clone(),
            },
            None => name.local.clone(),
        }
    }

    /// An attribute is in the default namespace of no element: one with a namespace has a prefix.
    fn attribute_name(&mut self, name: &QName) -> String {
        if let Some(namespace) = name.namespace.as_deref().filter(|n| *n != XML_NAMESPACE)
            && self.prefixes.get(namespace).is_none_or(String::is_empty)
        {
            self.notes.add(format!("The attribute {} of the namespace {namespace} is written with the prefix a.", name.local));
            return format!("a:{}", name.local);
        }
        self.name(name)
    }

    /// The elements that may be written where `id` is declared: itself unless it is abstract, and its substitution group.
    fn substitutes(&self, id: ElementId) -> Vec<ElementId> {
        let mut out = Vec::new();
        let mut open = vec![id];
        let mut seen = HashSet::new();
        while let Some(next) = open.pop() {
            if !seen.insert(next) {
                continue;
            }
            if self.schema.element(next).is_some_and(|e| !e.abstract_) {
                out.push(next);
            }
            if let Some(members) = self.members.get(&next) {
                open.extend(members.iter().rev());
            }
        }
        out
    }

    /// The content particle for `particle`; `Ok(None)` when nothing can be there. The elements it names are added to `found`.
    fn particle(&mut self, particle: &Particle, depth: usize, found: &mut Vec<ElementId>) -> Result<Option<Cp>, AnyContent> {
        if particle.max == Some(0) {
            return Ok(None);
        }
        if depth > MAX_DEPTH {
            return Err(AnyContent);
        }
        let cp = match &particle.term {
            Term::Wildcard(_) => {
                self.notes.add("A wildcard cannot be part of a DTD content model: the whole element is declared ANY.".to_owned());
                return Err(AnyContent);
            }
            Term::Element(id) => {
                let mut names = Vec::new();
                for member in self.substitutes(*id) {
                    let Some(element) = self.schema.element(member) else { continue };
                    found.push(member);
                    let name = Cp::Name(self.name(&element.name));
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                match names.len() {
                    0 => return Ok(None),
                    1 => names.pop().unwrap_or(Cp::Seq(Vec::new())),
                    _ => Cp::Choice(names),
                }
            }
            Term::Sequence(parts) | Term::Choice(parts) | Term::All(parts) => {
                let mut items = Vec::new();
                let mut empty_branch = false;
                for part in parts {
                    match self.particle(part, depth + 1, found)? {
                        Some(item) => items.push(item),
                        None => empty_branch = true,
                    }
                }
                if items.is_empty() {
                    return Ok(None);
                }
                if items.iter().map(Cp::size).sum::<usize>() > MAX_MODEL {
                    self.notes.add("A content model is too large to write out: the element is declared ANY.".to_owned());
                    return Err(AnyContent);
                }
                match &particle.term {
                    Term::Sequence(_) if items.len() == 1 => items.pop().unwrap_or(Cp::Seq(Vec::new())),
                    Term::Sequence(_) => Cp::Seq(items),
                    Term::All(_) if items.len() > 1 => {
                        self.notes.add("An all group is written as a choice that may repeat: a DTD cannot say 'each once, in any order'.".to_owned());
                        repeated(Cp::Choice(items), '*')
                    }
                    _ => {
                        let one = if items.len() == 1 { items.pop().unwrap_or(Cp::Seq(Vec::new())) } else { Cp::Choice(items) };
                        if empty_branch && matches!(particle.term, Term::Choice(_)) { repeated(one, '?') } else { one }
                    }
                }
            }
        };
        Ok(Some(self.occurring(cp, particle.min, particle.max)))
    }

    /// `cp` as often as `min` and `max` say, written out where a mark cannot say it.
    fn occurring(&mut self, cp: Cp, min: u32, max: Option<u32>) -> Cp {
        match (min, max) {
            (1, Some(1)) => return cp,
            (0, Some(1)) => return repeated(cp, '?'),
            (0, None) => return repeated(cp, '*'),
            (1, None) => return repeated(cp, '+'),
            _ => {}
        }
        let copies = max.unwrap_or(min);
        let fits = copies <= MAX_COPIES && cp.size().saturating_mul(copies.max(1) as usize) <= MAX_MODEL;
        if !fits {
            self.notes.add(format!(
                "An element or group that occurs from {min} to {} times is written with a looser mark.",
                max.map_or_else(|| "any number of".to_owned(), |m| m.to_string())
            ));
            return repeated(cp, if min == 0 { '*' } else { '+' });
        }
        let mut items: Vec<Cp> = (0..min).map(|_| cp.clone()).collect();
        match max {
            // (The last of the required ones may repeat.)
            None => {
                if let Some(last) = items.pop() {
                    items.push(repeated(last, '+'));
                }
            }
            Some(max) if max > min => {
                // (Nested, so that reading it never has to guess which copy it is at.)
                let mut tail = repeated(cp.clone(), '?');
                for _ in 1..max - min {
                    tail = repeated(Cp::Seq(vec![cp.clone(), tail]), '?');
                }
                items.push(tail);
            }
            Some(_) => {}
        }
        if items.len() == 1 { items.pop().unwrap_or(cp) } else { Cp::Seq(items) }
    }

    /// A value of this type is only text to a DTD: said once, when that loses something.
    fn data_type(&mut self, simple: &SimpleType) {
        let plain =
            simple.name().is_some_and(|n| n.namespace.as_deref() == Some(XSD_NAMESPACE) && matches!(n.local.as_str(), "string" | "anySimpleType"));
        if !plain {
            self.notes.add("Data types such as numbers, dates and patterns cannot be said in a DTD: such values are only text.".to_owned());
        }
    }

    /// The type of an attribute as a DTD says it.
    fn attribute_type(&mut self, simple: &SimpleType) -> String {
        for builtin in ["ID", "IDREFS", "IDREF", "ENTITIES", "ENTITY", "NMTOKENS"] {
            if simple.is_derived_from_builtin(builtin) {
                return builtin.to_owned();
            }
        }
        let mut at = Some(simple);
        while let Some(step) = at {
            if let Some(values) = &step.facets().enumeration {
                let values: Vec<String> = values.iter().take(MAX_VALUES + 1).map(xmlcraft_datatypes::Value::canonical).collect();
                if values.len() <= MAX_VALUES && values.iter().all(|v| !v.is_empty() && v.chars().all(is_name_char)) {
                    let mut seen = HashSet::new();
                    let values: Vec<&str> = values.iter().map(String::as_str).filter(|v| seen.insert(*v)).collect();
                    return format!("({})", values.join(" | "));
                }
                break;
            }
            at = step.base().map(|b| &**b);
        }
        if simple.is_derived_from_builtin("NMTOKEN") {
            return "NMTOKEN".to_owned();
        }
        if simple.is_derived_from_builtin("boolean") {
            return "(true | false | 1 | 0)".to_owned();
        }
        self.data_type(simple);
        "CDATA".to_owned()
    }

    /// The declaration of the element `id`, and the elements its content names.
    fn declaration(&mut self, id: ElementId, found: &mut Vec<ElementId>) -> Option<Declaration> {
        let schema = self.schema;
        let element = schema.element(id)?;
        if element.nillable {
            self.notes.add("A nillable element can be given as empty with xsi:nil, which a DTD does not know.".to_owned());
        }
        if !element.identity_constraints.is_empty() {
            self.notes.add("The identity constraints (unique, key, keyref) are not carried over.".to_owned());
        }
        if element.type_table.is_some() {
            self.notes.add("Type alternatives are not carried over: the declared type is written.".to_owned());
        }
        let mut attributes = Vec::new();
        let model = match &schema.type_entry(element.type_id)?.kind {
            TypeKind::Simple(simple) => {
                self.data_type(simple);
                Model::Text
            }
            TypeKind::Complex(complex) => {
                if complex.abstract_ || schema.types.iter().any(|t| t.base == Some(element.type_id) && t.name.is_some()) {
                    self.notes.add("A type chosen with xsi:type is not carried over: the declared type is written.".to_owned());
                }
                if !complex.assertions.is_empty() {
                    self.notes.add("Assertions are not carried over.".to_owned());
                }
                if complex.attribute_wildcard.is_some() {
                    self.notes.add("An attribute wildcard cannot be said in a DTD: only the declared attributes are written.".to_owned());
                }
                for used in &complex.attributes {
                    let Some(declared) = schema.attribute(used.attribute) else { continue };
                    let ty = self.attribute_type(&declared.type_);
                    let value = used.value_constraint.as_ref().or(declared.value_constraint.as_ref());
                    let presence = match value {
                        // (A DTD gives an ID no value.)
                        Some(v) if ty != "ID" && !used.required && v.fixed => Presence::Fixed(v.lexical.clone()),
                        Some(v) if ty != "ID" && !used.required => Presence::Default(v.lexical.clone()),
                        Some(v) if ty != "ID" && v.fixed => Presence::Fixed(v.lexical.clone()),
                        _ if used.required => Presence::Required,
                        _ => Presence::Implied,
                    };
                    let name = self.attribute_name(&declared.name);
                    attributes.push(Attribute { name, ty, presence });
                }
                match &complex.content {
                    ContentType::Empty => Model::Empty,
                    ContentType::Simple(simple) => {
                        self.data_type(simple);
                        Model::Text
                    }
                    ContentType::ElementOnly(content) => match self.particle(&content.particle, 0, found) {
                        Ok(None) => Model::Empty,
                        Ok(Some(cp)) => Model::Children(cp),
                        Err(AnyContent) => Model::Any,
                    },
                    ContentType::Mixed(content) => match self.particle(&content.particle, 0, found) {
                        Ok(None) => Model::Text,
                        Ok(Some(cp)) => {
                            let names = Model::Children(cp).names();
                            self.notes.add("Where text and elements are mixed, a DTD says nothing about their order or number.".to_owned());
                            Model::Mixed(names)
                        }
                        Err(AnyContent) => Model::Any,
                    },
                }
            }
        };
        Some(Declaration { name: self.name(&element.name), model, attributes })
    }
}

/// Two declarations of one name: what either lets in.
fn merge(into: &mut Declaration, other: Declaration) {
    let model = std::mem::replace(&mut into.model, Model::Empty);
    into.model = model.or(other.model);
    // An attribute that one of them does not have cannot be required.
    for attribute in &mut into.attributes {
        match other.attributes.iter().find(|a| a.name == attribute.name) {
            Some(same) => {
                if same.ty != attribute.ty {
                    attribute.ty = "CDATA".to_owned();
                }
                if same.presence != attribute.presence {
                    attribute.presence = Presence::Implied;
                }
            }
            None if attribute.presence == Presence::Required => attribute.presence = Presence::Implied,
            None => {}
        }
    }
    for mut attribute in other.attributes {
        if !into.attributes.iter().any(|a| a.name == attribute.name) {
            if attribute.presence == Presence::Required {
                attribute.presence = Presence::Implied;
            }
            into.attributes.push(attribute);
        }
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;"))
}

/// The DTD that says what of `schema` a DTD can say.
pub fn xsd_to_dtd(schema: &Schema) -> Translated {
    let ids: Vec<ElementId> = (0..schema.elements.len()).map(ElementId).collect();
    let mut members: HashMap<ElementId, Vec<ElementId>> = HashMap::new();
    for id in &ids {
        if let Some(head) = schema.element(*id).and_then(|e| e.substitution_group) {
            members.entry(head).or_default().push(*id);
        }
    }
    // The global elements, the roots a document may have, and what they reach.
    let roots: Vec<ElementId> = ids.iter().copied().filter(|id| schema.is_global(*id) && schema.element(*id).is_some_and(|e| !e.abstract_)).collect();
    let mut namespaces = BTreeSet::new();
    let mut unqualified = false;
    for element in &schema.elements {
        match &element.name.namespace {
            Some(namespace) => {
                namespaces.insert(namespace.clone());
            }
            None => unqualified = true,
        }
    }
    // One namespace and nothing outside it: the default namespace. Otherwise each has a prefix.
    let prefixes: BTreeMap<String, String> = namespaces
        .iter()
        .enumerate()
        .map(|(i, namespace)| {
            let prefix = match i {
                0 if namespaces.len() == 1 && !unqualified => String::new(),
                0 => "t".to_owned(),
                _ => format!("t{}", i + 1),
            };
            (namespace.clone(), prefix)
        })
        .collect();

    let mut writer = Writer { schema, prefixes, members, notes: Notes::default() };
    let mut declarations: Vec<Declaration> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut seen: HashSet<ElementId> = HashSet::new();
    let mut queue: VecDeque<ElementId> = roots.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        if seen.len() > MAX_ELEMENTS {
            writer.notes.add(format!("The schema has more than {MAX_ELEMENTS} element declarations: the rest is left out."));
            break;
        }
        let mut found = Vec::new();
        let Some(declaration) = writer.declaration(id, &mut found) else { continue };
        queue.extend(found);
        match at.get(&declaration.name).and_then(|i| declarations.get_mut(*i)) {
            Some(first) => {
                if first.model != declaration.model {
                    writer.notes.add(format!("The element {} is declared differently in different places: the DTD lets in either.", first.name));
                }
                merge(first, declaration);
            }
            None => {
                at.insert(declaration.name.clone(), declarations.len());
                declarations.push(declaration);
            }
        }
    }
    // The documents declare the namespaces on their root.
    for root in &roots {
        let Some(element) = schema.element(*root) else { continue };
        let Some(declaration) = at.get(&writer.name(&element.name)).and_then(|i| declarations.get_mut(*i)) else { continue };
        for (namespace, prefix) in &writer.prefixes {
            let name = if prefix.is_empty() { "xmlns".to_owned() } else { format!("xmlns:{prefix}") };
            if !declaration.attributes.iter().any(|a| a.name == name) {
                declaration.attributes.push(Attribute { name, ty: "CDATA".to_owned(), presence: Presence::Fixed(namespace.clone()) });
            }
        }
    }
    for (name, model) in declarations.iter().map(|d| (&d.name, &d.model)) {
        if matches!(model, Model::Any) {
            writer.notes.add(format!("{name} is ANY: every element it may hold has to be declared here."));
        }
    }

    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    for note in &writer.notes.0 {
        text.push_str(&comment(note));
    }
    for declaration in &declarations {
        text.push_str(&format!("\n<!ELEMENT {} {}>\n", declaration.name, declaration.model.write()));
        if declaration.attributes.is_empty() {
            continue;
        }
        text.push_str(&format!("<!ATTLIST {}", declaration.name));
        for attribute in &declaration.attributes {
            let presence = match &attribute.presence {
                Presence::Required => "#REQUIRED".to_owned(),
                Presence::Implied => "#IMPLIED".to_owned(),
                Presence::Fixed(value) => format!("#FIXED {}", quoted(value)),
                Presence::Default(value) => quoted(value),
            };
            text.push_str(&format!("\n  {} {} {presence}", attribute.name, attribute.ty));
        }
        text.push_str(">\n");
    }
    Translated { text, notes: writer.notes.0 }
}
