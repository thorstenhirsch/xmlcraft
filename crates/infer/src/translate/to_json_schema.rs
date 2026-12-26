//! An XML Schema as a JSON Schema (2020-12) of the JSON that Convert writes from its documents.
//!
//! The mapping is that of `xmlcraft_convert`: an element is a member; one with only text is a string (or, with numbers and booleans
//! typed, a number or `true`); an empty one is `null`; attributes are `@name` members, text beside them `#text`; a name that occurs
//! more than once in an element is an array, once is not.

use std::collections::{BTreeMap, HashMap, HashSet};

use xmlcraft_datatypes::{Primitive, Variety};
use xmlcraft_json_syntax::{Data, Value};
use xmlcraft_xsd::model::{DerivationMethod, QName};
use xmlcraft_xsd::schema::{ContentType, ElementId, Particle, Schema, Term, TypeId, TypeKind};
use xmlcraft_xsd::{SimpleType, XSD_NAMESPACE};

use super::json::{array, boolean, member, number, object, string, write};
use super::{Notes, Translated, prefixes, substitutes, substitution_members, written_attribute, written_name};

/// How deep types are written inside each other before they are referred to.
const MAX_DEPTH: usize = 64;
/// The most element declarations one translation writes.
const MAX_ELEMENTS: usize = 20_000;
/// The most values of a list of allowed values that are written.
const MAX_VALUES: usize = 1000;

/// How often a child name may occur in an element.
#[derive(Clone, Copy, Debug)]
struct Occurs {
    min: u32,
    /// `None`: any number of times.
    max: Option<u32>,
}

impl Occurs {
    fn then(self, other: Occurs) -> Occurs {
        Occurs { min: self.min.saturating_add(other.min), max: self.max.zip(other.max).map(|(a, b)| a.saturating_add(b)) }
    }

    fn or(self, other: Occurs) -> Occurs {
        Occurs { min: self.min.min(other.min), max: self.max.zip(other.max).map(|(a, b)| a.max(b)) }
    }

    fn times(self, min: u32, max: Option<u32>) -> Occurs {
        let max = match (self.max, max) {
            (Some(0), _) | (_, Some(0)) => Some(0),
            (a, b) => a.zip(b).map(|(a, b)| a.saturating_mul(b)),
        };
        Occurs { min: self.min.saturating_mul(min), max }
    }
}

/// The child names of a content model, in the order they are first written.
#[derive(Default)]
struct Children {
    order: Vec<String>,
    by_name: HashMap<String, (Occurs, Vec<ElementId>)>,
    /// A wildcard: other members may be there.
    open: bool,
}

struct Writer<'a> {
    schema: &'a Schema,
    prefixes: BTreeMap<String, String>,
    members: HashMap<ElementId, Vec<ElementId>>,
    /// The definitions written for named types, by key.
    definitions: BTreeMap<String, Value>,
    /// The keys being written (a type that holds itself is referred to).
    writing: HashSet<String>,
    /// The key of each type that has one.
    keys: HashMap<TypeId, String>,
    /// The types that others extend: a document may name one of those with `xsi:type`.
    extended: HashSet<TypeId>,
    written: usize,
    notes: Notes,
}

fn reference(key: &str) -> Value {
    object(vec![member("$ref", string(&format!("#/$defs/{}", key.replace('~', "~0").replace('/', "~1"))))])
}

fn typed(name: &str) -> Value {
    object(vec![member("type", string(name))])
}

fn any_of(mut options: Vec<Value>) -> Value {
    if options.len() == 1 {
        return options.pop().unwrap_or_else(|| object(Vec::new()));
    }
    object(vec![member("anyOf", array(options))])
}

impl Writer<'_> {
    fn name(&self, name: &QName) -> String {
        written_name(&self.prefixes, name)
    }

    fn attribute_name(&mut self, name: &QName) -> String {
        written_attribute(&self.prefixes, &mut self.notes, name)
    }

    /// The children `particle` allows, with how often each name may occur in one match of it.
    fn children(&mut self, particle: &Particle, depth: usize) -> Children {
        let mut out = Children::default();
        if particle.max == Some(0) {
            return out;
        }
        if depth > MAX_DEPTH {
            out.open = true;
            return out;
        }
        match &particle.term {
            Term::Wildcard(_) => out.open = true,
            Term::Element(id) => {
                let substitutes = substitutes(self.schema, &self.members, *id);
                let several = substitutes.len() > 1;
                for member in substitutes {
                    let Some(element) = self.schema.element(member) else { continue };
                    let name = self.name(&element.name);
                    // (Of several that may stand in one place none has to.)
                    let occurs = Occurs { min: u32::from(!several), max: Some(1) };
                    out.add(name, occurs, member);
                }
            }
            Term::Sequence(parts) | Term::All(parts) => {
                for part in parts {
                    let next = self.children(part, depth + 1);
                    out.join(next);
                }
            }
            Term::Choice(parts) => {
                let mut first = true;
                for part in parts {
                    let next = self.children(part, depth + 1);
                    if first {
                        out = next;
                        first = false;
                    } else {
                        out.alternative(next);
                    }
                }
            }
        }
        for (occurs, _) in out.by_name.values_mut() {
            *occurs = occurs.times(particle.min, particle.max);
        }
        out
    }

    /// The JSON values a value of the simple type can be converted to.
    fn simple(&mut self, simple: &SimpleType, depth: usize) -> Value {
        match simple.variety() {
            Variety::List(_) => {
                self.notes.add("A list is one string in JSON: its items are not checked.".to_owned());
                return typed("string");
            }
            Variety::Union(members) if depth < MAX_DEPTH => {
                let options: Vec<Value> = members.iter().map(|m| self.simple(m, depth + 1)).collect();
                return any_of(options);
            }
            Variety::Union(_) => return object(Vec::new()),
            Variety::Atomic(_) => {}
        }
        let primitive = simple.primitive().unwrap_or(Primitive::AnySimple);
        let integer = simple.is_derived_from_builtin("integer");
        let kind = match primitive {
            Primitive::Boolean => "boolean",
            Primitive::Decimal if integer => "integer",
            Primitive::Decimal | Primitive::Float | Primitive::Double => "number",
            _ => "string",
        };
        let mut members = vec![member("type", string(kind))];
        let format = match primitive {
            Primitive::Date => Some("date"),
            Primitive::DateTime => Some("date-time"),
            Primitive::Time => Some("time"),
            Primitive::Duration => Some("duration"),
            Primitive::AnyUri => Some("uri-reference"),
            _ => None,
        };
        if let Some(format) = format {
            members.push(member("format", string(format)));
        }
        self.facets(simple, kind, &mut members);
        object(members)
    }

    /// The facets of the type and those it restricts, the most derived first: the first of each kind is the one that holds.
    fn facets(&mut self, simple: &SimpleType, kind: &str, members: &mut Vec<xmlcraft_json_syntax::Member>) {
        let numeric = matches!(kind, "integer" | "number");
        let has = |members: &[xmlcraft_json_syntax::Member], key: &str| members.iter().any(|m| m.key == key);
        let value_of = |text: String| {
            if numeric && is_number(&text) {
                number(&text)
            } else if kind == "boolean" {
                boolean(text == "true")
            } else {
                string(&text)
            }
        };
        let mut patterns: Vec<Value> = Vec::new();
        let mut step = Some(simple);
        while let Some(at) = step {
            let facets = at.facets();
            if let Some(values) = &facets.enumeration
                && !has(members, "enum")
            {
                if values.len() > MAX_VALUES {
                    self.notes.add("A long list of allowed values is left out.".to_owned());
                } else {
                    members.push(member("enum", array(values.iter().map(|v| value_of(v.canonical())).collect())));
                }
            }
            if numeric {
                for (key, bound) in [
                    ("minimum", &facets.min_inclusive),
                    ("exclusiveMinimum", &facets.min_exclusive),
                    ("maximum", &facets.max_inclusive),
                    ("exclusiveMaximum", &facets.max_exclusive),
                ] {
                    if let Some(bound) = bound.as_ref().map(xmlcraft_datatypes::Value::canonical).filter(|b| is_number(b))
                        && !has(members, key)
                    {
                        members.push(member(key, number(&bound)));
                    }
                }
            }
            if kind == "string" {
                for (key, length) in [("minLength", facets.length.or(facets.min_length)), ("maxLength", facets.length.or(facets.max_length))] {
                    if let Some(length) = length
                        && !has(members, key)
                    {
                        members.push(member(key, number(&length.to_string())));
                    }
                }
                if !facets.patterns.is_empty() {
                    // The patterns of one step are alternatives; the steps all have to hold.
                    let sources: Vec<&str> = facets.patterns.iter().map(|p| p.as_str()).collect();
                    if sources.iter().all(|s| portable(s)) {
                        let one = sources.iter().map(|s| format!("(?:{s})")).collect::<Vec<_>>().join("|");
                        patterns.push(object(vec![member("pattern", string(&format!("^(?:{one})$")))]));
                    } else {
                        self.notes.add("A pattern uses what JSON Schema's regular expressions do not have, so it is left out.".to_owned());
                    }
                }
            }
            step = at.base().map(|b| &**b);
        }
        match patterns.len() {
            0 => {}
            1 => {
                if let Some(Data::Object(one)) = patterns.pop().map(|p| p.data) {
                    members.extend(one);
                }
            }
            _ => members.push(member("allOf", array(patterns))),
        }
    }
}

impl Children {
    fn add(&mut self, name: String, occurs: Occurs, element: ElementId) {
        match self.by_name.get_mut(&name) {
            Some((had, elements)) => {
                *had = had.then(occurs);
                if !elements.contains(&element) {
                    elements.push(element);
                }
            }
            None => {
                self.order.push(name.clone());
                self.by_name.insert(name, (occurs, vec![element]));
            }
        }
    }

    /// What follows: both are there.
    fn join(&mut self, next: Children) {
        self.open |= next.open;
        let Children { order, mut by_name, .. } = next;
        for name in order {
            let Some((occurs, elements)) = by_name.remove(&name) else { continue };
            for (at, element) in elements.into_iter().enumerate() {
                self.add(name.clone(), if at == 0 { occurs } else { Occurs { min: 0, max: Some(0) } }, element);
            }
        }
    }

    /// The other branch of a choice: one of the two is there.
    fn alternative(&mut self, other: Children) {
        const NONE: Occurs = Occurs { min: 0, max: Some(0) };
        self.open |= other.open;
        let Children { order, mut by_name, .. } = other;
        for (name, (occurs, _)) in &mut self.by_name {
            if !by_name.contains_key(name) {
                *occurs = occurs.or(NONE);
            }
        }
        for name in order {
            let Some((occurs, elements)) = by_name.remove(&name) else { continue };
            match self.by_name.get_mut(&name) {
                Some((had, known)) => {
                    *had = had.or(occurs);
                    for element in elements {
                        if !known.contains(&element) {
                            known.push(element);
                        }
                    }
                }
                None => {
                    self.order.push(name.clone());
                    self.by_name.insert(name, (occurs.or(NONE), elements));
                }
            }
        }
    }
}

/// Whether `text` is a number as JSON writes it.
fn is_number(text: &str) -> bool {
    let read = xmlcraft_json_syntax::parse(text, &xmlcraft_json_syntax::Options::default());
    read.diagnostics.is_empty() && matches!(read.root.map(|r| r.data), Some(Data::Number(_)))
}

/// Whether a regular expression of XML Schema reads the same in JSON Schema.
fn portable(pattern: &str) -> bool {
    let special = ["\\i", "\\I", "\\c", "\\C", "\\p{Is", "\\P{Is", "-["].iter().any(|s| pattern.contains(s));
    // (`^` and `$` are ordinary characters there, anchors here.)
    let anchors = pattern.char_indices().any(|(at, c)| {
        let before = pattern.get(..at).unwrap_or_default();
        !before.ends_with('\\') && (c == '$' || (c == '^' && !before.ends_with('[')))
    });
    !special && !anchors
}

/// Whether the type takes the empty text: an element of it may then be `null` in JSON.
fn takes_empty(simple: &SimpleType) -> bool {
    simple.validate("", &xmlcraft_datatypes::NoNamespaces).is_ok()
}

impl Writer<'_> {
    /// The value of an element that has only text of the type `simple`.
    fn text_value(&mut self, simple: &SimpleType) -> Value {
        let value = self.simple(simple, 0);
        if takes_empty(simple) { any_of(vec![value, typed("null")]) } else { value }
    }

    /// The value of the element `id`.
    fn element(&mut self, id: ElementId, depth: usize) -> Value {
        let schema = self.schema;
        self.written += 1;
        let Some(element) = schema.element(id) else { return object(Vec::new()) };
        if self.written > MAX_ELEMENTS || depth > MAX_DEPTH {
            self.notes.add("The schema is too large to write out: what is left accepts anything.".to_owned());
            return object(Vec::new());
        }
        if element.type_table.is_some() {
            self.notes.add("Type alternatives are not carried over: the declared type is written.".to_owned());
        }
        if !element.identity_constraints.is_empty() {
            self.notes.add("The identity constraints (unique, key, keyref) are not carried over.".to_owned());
        }
        // (A global element may hold itself: it is a definition.)
        let anonymous = schema.type_entry(element.type_id).is_some_and(|t| t.name.is_none() && matches!(t.kind, TypeKind::Complex(_)));
        let value = if anonymous && schema.is_global(id) {
            let key = self.name(&element.name);
            self.definition(key, element.type_id, depth)
        } else {
            self.type_value(element.type_id, depth)
        };
        if element.nillable {
            // (`xsi:nil="true"` is a member, beside whatever attributes the element has.)
            let nil = object(vec![
                member("type", string("object")),
                member("patternProperties", object(vec![member("^@", object(Vec::new()))])),
                member("additionalProperties", boolean(false)),
            ]);
            return any_of(vec![value, nil]);
        }
        value
    }

    /// The definition of the complex type `id`, called `name` if no other type is, written once, and a reference to it.
    fn definition(&mut self, name: String, id: TypeId, depth: usize) -> Value {
        let key = match self.keys.get(&id) {
            Some(key) => key.clone(),
            None => {
                let mut key = name.clone();
                let mut n = 1u32;
                while self.keys.values().any(|taken| *taken == key) {
                    n = n.saturating_add(1);
                    key = format!("{name}{n}");
                }
                self.keys.insert(id, key.clone());
                key
            }
        };
        if !self.definitions.contains_key(&key) && !self.writing.contains(&key) {
            self.writing.insert(key.clone());
            let value = self.complex(id, depth);
            self.writing.remove(&key);
            self.definitions.insert(key.clone(), value);
        }
        reference(&key)
    }

    fn type_value(&mut self, id: TypeId, depth: usize) -> Value {
        let schema = self.schema;
        let Some(entry) = schema.type_entry(id) else { return object(Vec::new()) };
        match &entry.kind {
            TypeKind::Simple(simple) => self.text_value(simple),
            TypeKind::Complex(_) => match &entry.name {
                Some(name) if name.namespace.as_deref() == Some(XSD_NAMESPACE) => object(Vec::new()),
                Some(name) => {
                    let key = self.name(name);
                    self.definition(key, id, depth)
                }
                None => self.complex(id, depth),
            },
        }
    }

    /// What the value of an element of the complex type `id` may be.
    fn complex(&mut self, id: TypeId, depth: usize) -> Value {
        let schema = self.schema;
        let Some(TypeKind::Complex(complex)) = schema.type_entry(id).map(|e| &e.kind) else { return object(Vec::new()) };
        if !complex.assertions.is_empty() {
            self.notes.add("Assertions are not carried over.".to_owned());
        }
        let mut properties = Vec::new();
        let mut required: Vec<String> = Vec::new();
        for used in &complex.attributes {
            let Some(attribute) = schema.attribute(used.attribute) else { continue };
            let name = format!("@{}", self.attribute_name(&attribute.name));
            let mut value = self.simple(&attribute.type_, 0);
            if let Some(constraint) = used.value_constraint.as_ref().or(attribute.value_constraint.as_ref())
                && let Data::Object(members) = &mut value.data
            {
                let kind = members.iter().find(|m| m.key == "type").and_then(|m| match &m.value.data {
                    Data::String(s) => Some(s.clone()),
                    _ => None,
                });
                let written = match kind.as_deref() {
                    Some("integer" | "number") if is_number(&constraint.lexical) => number(&constraint.lexical),
                    Some("boolean") => boolean(matches!(constraint.lexical.as_str(), "true" | "1")),
                    _ => string(&constraint.lexical),
                };
                members.push(member(if constraint.fixed { "const" } else { "default" }, written));
            }
            if used.required {
                required.push(name.clone());
            }
            properties.push(member(&name, value));
        }
        let (text, mut children) = match &complex.content {
            ContentType::Empty => (None, Children::default()),
            ContentType::Simple(simple) => (Some(simple.clone()), Children::default()),
            ContentType::ElementOnly(content) | ContentType::Mixed(content) => {
                let mut children = self.children(&content.particle, 0);
                children.open |= content.open.is_some();
                (None, children)
            }
        };
        let mixed = matches!(complex.content, ContentType::Mixed(_));
        for name in std::mem::take(&mut children.order) {
            let Some((occurs, elements)) = children.by_name.remove(&name) else { continue };
            if occurs.max == Some(0) {
                continue;
            }
            let mut options: Vec<Value> = Vec::new();
            for element in elements {
                let value = self.element(element, depth + 1);
                if !options.contains(&value) {
                    options.push(value);
                }
            }
            let item = any_of(options);
            let value = match occurs.max {
                Some(1) => item,
                max => {
                    // (Once, a name is a member; more often, an array.)
                    let mut list = vec![
                        member("type", string("array")),
                        member("items", item.clone()),
                        member("minItems", number(&occurs.min.max(2).to_string())),
                    ];
                    if let Some(max) = max {
                        list.push(member("maxItems", number(&max.to_string())));
                    }
                    if occurs.min >= 2 { object(list) } else { any_of(vec![item, object(list)]) }
                }
            };
            if occurs.min >= 1 {
                required.push(name.clone());
            }
            properties.push(member(&name, value));
        }
        let text_needed = text.as_ref().is_some_and(|t| !takes_empty(t));
        if let Some(simple) = &text {
            properties.push(member("#text", self.simple(simple, 0)));
            if text_needed && !required.is_empty() {
                required.push("#text".to_owned());
            }
        } else if mixed {
            properties.push(member("#text", typed("string")));
        }
        // Text alone, nothing at all, or members: each as far as what is required lets it be.
        let alone = required.is_empty();
        let mut options = Vec::new();
        if alone {
            if let Some(simple) = &text {
                options.push(self.text_value(simple));
            } else {
                if mixed {
                    options.push(typed("string"));
                }
                options.push(typed("null"));
            }
        }
        let mut patterns = vec![member(MARKERS, object(Vec::new()))];
        if complex.attribute_wildcard.is_some() {
            patterns.push(member("^@", object(Vec::new())));
        }
        let mut members =
            vec![member("type", string("object")), member("properties", object(properties)), member("patternProperties", object(patterns))];
        if !required.is_empty() {
            members.push(member("required", array(required.iter().map(|r| string(r)).collect())));
        }
        let extended = self.extended.contains(&id);
        if extended {
            self.notes.add("A type that others extend accepts further members: xsi:type is not followed.".to_owned());
        }
        if !children.open && !extended {
            members.push(member("additionalProperties", boolean(false)));
        }
        options.push(object(members));
        any_of(options)
    }
}

/// The namespace declarations and `xsi:` attributes that Convert keeps as members.
const MARKERS: &str = "^@(xmlns|xsi)(:.*)?$";

/// An object that holds nothing but namespace declarations, `xsi:` attributes and `members`.
fn marked(members: Vec<xmlcraft_json_syntax::Member>) -> Value {
    object(vec![
        member("type", string("object")),
        member("properties", object(members)),
        member("patternProperties", object(vec![member(MARKERS, object(Vec::new()))])),
        member("additionalProperties", boolean(false)),
    ])
}

/// The JSON Schema of what Convert writes for the documents of `schema`.
pub fn xsd_to_json_schema(schema: &Schema) -> Translated {
    let mut writer = Writer {
        schema,
        prefixes: prefixes(schema),
        members: substitution_members(schema),
        definitions: BTreeMap::new(),
        writing: HashSet::new(),
        keys: HashMap::new(),
        extended: schema.types.iter().filter(|t| t.derivation == Some(DerivationMethod::Extension)).filter_map(|t| t.base).collect(),
        written: 0,
        notes: Notes::default(),
    };
    let roots: Vec<ElementId> =
        (0..schema.elements.len()).map(ElementId).filter(|id| schema.is_global(*id) && schema.element(*id).is_some_and(|e| !e.abstract_)).collect();
    let mut properties = Vec::new();
    for root in &roots {
        let Some(element) = schema.element(*root) else { continue };
        let name = writer.name(&element.name);
        let mut value = writer.element(*root, 0);
        // (A root with only text is an object when it declares a namespace.)
        let simple = schema.type_entry(element.type_id).is_some_and(|t| matches!(t.kind, TypeKind::Simple(_)));
        if simple {
            value = any_of(vec![value.clone(), marked(vec![member("#text", value)])]);
        }
        properties.push(member(&name, value));
    }
    let mut members = vec![
        member("$schema", string("https://json-schema.org/draft/2020-12/schema")),
        member("$comment", string("")),
        member("type", string("object")),
    ];
    let names: Vec<String> = properties.iter().map(|p| p.key.clone()).collect();
    members.push(member("properties", object(properties)));
    match names.as_slice() {
        [one] => members.push(member("required", array(vec![string(one)]))),
        _ => {
            members.push(member("minProperties", number("1")));
            members.push(member("maxProperties", number("1")));
        }
    }
    members.push(member("additionalProperties", boolean(false)));
    if !writer.definitions.is_empty() {
        let definitions = std::mem::take(&mut writer.definitions);
        members.push(member("$defs", object(definitions.into_iter().map(|(k, v)| member(&k, v)).collect())));
    }
    let mut said = vec!["For the JSON that Convert writes from XML with \"Numbers, true, false and null\" on.".to_owned()];
    // (Convert names members as the document writes its elements.)
    said.extend(writer.prefixes.iter().map(|(namespace, prefix)| match prefix.as_str() {
        "" => format!("Member names are those of documents that have {namespace} as their default namespace."),
        prefix => format!("Member names are those of documents that write {namespace} with the prefix {prefix}."),
    }));
    said.extend(writer.notes.0.iter().cloned());
    if let Some(comment) = members.iter_mut().find(|m| m.key == "$comment") {
        comment.value = string(&said.join(" "));
    }
    Translated { text: write(&object(members)), notes: writer.notes.0 }
}
