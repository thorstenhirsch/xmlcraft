//! A JSON Schema as an XML Schema of the XML that Convert writes from its instances.
//!
//! The mapping is that of `xmlcraft_convert`: a member is an element (a name XML does not take is repaired the same way), `@name`
//! an attribute, `#text` text beside them, an array a repeated element, `null` an empty one. An object whose schema has one property,
//! required, is the root element itself; anything else is under `root`.

use std::collections::{HashSet, VecDeque};

use xmlcraft_json_syntax::{Data, Dialect, Member, Options, Value, parse};
use xmlcraft_syntax::repair_ncname;
use xmlcraft_xsd::XSD_NAMESPACE;

use super::{Notes, Translated, comment};
use crate::xsd::Xml;

/// How deep schemas inside schemas are followed.
const MAX_DEPTH: usize = 48;
/// The most element declarations one translation writes.
const MAX_ELEMENTS: usize = 5000;
/// The most values of a list of allowed values that are written.
const MAX_VALUES: usize = 1000;
/// The most bytes of a description that are kept.
const MAX_TEXT: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scalar {
    String,
    Integer,
    Number,
    Boolean,
    /// Only `null`.
    Empty,
}

/// What a schema says its values are.
enum Shape<'a> {
    Anything,
    Object(&'a Value),
    Array(&'a Value),
    Scalar(&'a Value, Scalar),
    /// A definition that is written as a type of its own, by its place in the definitions.
    Named(usize),
}

struct Definition<'a> {
    pointer: String,
    name: String,
    /// The name of the type that takes an empty element too.
    nullable_name: String,
    schema: &'a Value,
}

struct Builder<'a> {
    definitions: Vec<Definition<'a>>,
    /// The types still to be written: the definition, and whether an empty element is one.
    queue: VecDeque<(usize, bool)>,
    queued: HashSet<(usize, bool)>,
    written: usize,
    notes: Notes,
}

fn get<'a>(schema: &'a Value, key: &str) -> Option<&'a Value> {
    schema.get(key)
}

fn text_of(value: &Value) -> Option<&str> {
    match &value.data {
        Data::String(s) => Some(s),
        _ => None,
    }
}

fn members_of(value: &Value) -> &[Member] {
    match &value.data {
        Data::Object(members) => members,
        _ => &[],
    }
}

fn count(schema: &Value, key: &str) -> Option<u32> {
    match &get(schema, key)?.data {
        Data::Number(n) => n.parse().ok(),
        _ => None,
    }
}

/// The text Convert writes for a scalar value.
fn written(value: &Value) -> Option<String> {
    match &value.data {
        Data::Null => Some(String::new()),
        Data::Bool(b) => Some(b.to_string()),
        Data::Number(n) | Data::String(n) => Some(n.clone()),
        Data::Array(_) | Data::Object(_) => None,
    }
}

/// Whether `pattern` has a `|` outside every group and class.
fn alternates(pattern: &str) -> bool {
    let mut depth = 0i32;
    let mut escaped = false;
    for c in pattern.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '|' if depth <= 0 => return true,
            _ => {}
        }
    }
    false
}

/// A regular expression of JSON Schema, which finds anywhere, as one of XML Schema, which is the whole value. `None`: it cannot.
fn anchored(pattern: &str) -> Option<String> {
    let start = pattern.starts_with('^');
    let end = pattern.ends_with('$') && !pattern.ends_with("\\$");
    if (start || end) && alternates(pattern) {
        return None;
    }
    let inner = pattern.get(usize::from(start)..pattern.len() - usize::from(end))?;
    let group = |s: &str| if alternates(s) { format!("({s})") } else { s.to_owned() };
    // (Anchors and look-arounds inside have no counterpart.)
    let bad = inner.contains("(?") || inner.contains("\\b") || inner.contains("\\B") || (1..=9).any(|n| inner.contains(&format!("\\{n}")));
    let loose = inner.char_indices().any(|(at, c)| {
        let before = inner.get(..at).unwrap_or_default();
        !before.ends_with('\\') && (c == '$' || (c == '^' && !before.ends_with('[')))
    });
    if bad || loose {
        return None;
    }
    let out =
        format!("{}{}{}", if start { "" } else { ".*" }, if start && end { inner.to_owned() } else { group(inner) }, if end { "" } else { ".*" });
    xmlcraft_pattern::Pattern::new(&out).ok().map(|_| out)
}

impl<'a> Builder<'a> {
    /// The definition that the reference `to` names.
    fn definition(&self, to: &str) -> Option<usize> {
        self.definitions.iter().position(|d| d.pointer == to)
    }

    fn type_name(&self, at: usize, nullable: bool) -> String {
        self.definitions.get(at).map(|d| if nullable { d.nullable_name.clone() } else { d.name.clone() }).unwrap_or_default()
    }

    /// The name of the type of the definition `at`, which is written later.
    fn queue(&mut self, at: usize, nullable: bool) -> String {
        if self.queued.insert((at, nullable)) {
            self.queue.push_back((at, nullable));
        }
        self.type_name(at, nullable)
    }

    /// The single value the definition `at` stands for, where a type cannot be referred to (an attribute, the base of a type).
    fn single(&mut self, at: usize, depth: usize) -> Option<(&'a Value, Scalar)> {
        let target = self.definitions.get(at).map(|d| d.schema)?;
        match self.shape(target, depth + 1).0 {
            Shape::Scalar(of, kind) => Some((of, kind)),
            _ => None,
        }
    }

    /// What `schema` says its values are, and whether `null` is one.
    fn shape(&mut self, schema: &'a Value, depth: usize) -> (Shape<'a>, bool) {
        if matches!(schema.data, Data::Bool(false)) {
            self.notes.add("A schema that accepts nothing (false) is written as one that accepts anything.".to_owned());
        }
        if !matches!(schema.data, Data::Object(_)) || depth > MAX_DEPTH {
            return (Shape::Anything, false);
        }
        if let Some(to) = get(schema, "$ref").and_then(text_of) {
            let Some(at) = self.definition(to) else {
                self.notes.add(format!("The reference {to} does not name a definition in this file: anything is accepted there."));
                return (Shape::Anything, false);
            };
            if ["type", "properties", "items", "enum"].iter().any(|k| get(schema, k).is_some()) {
                self.notes.add("Keywords beside a $ref are not carried over.".to_owned());
            }
            let Some(target) = self.definitions.get(at).map(|d| d.schema) else { return (Shape::Anything, false) };
            // (What is a type in XML Schema is referred to by name; an array or "anything" is not one. A definition that only
            // stands for another is that other one.)
            return match self.shape(target, depth + 1) {
                (Shape::Array(of), nullable) => (Shape::Array(of), nullable),
                (Shape::Anything, nullable) => (Shape::Anything, nullable),
                (Shape::Named(other), nullable) => (Shape::Named(other), nullable),
                (_, nullable) => (Shape::Named(at), nullable),
            };
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            let Some(Data::Array(options)) = get(schema, key).map(|v| &v.data) else { continue };
            let is_null = |o: &Value| get(o, "type").and_then(text_of) == Some("null");
            let others: Vec<&'a Value> = options.iter().filter(|o| key == "allOf" || !is_null(o)).collect();
            let nullable = others.len() < options.len();
            if let [one] = others.as_slice() {
                let (shape, also) = self.shape(one, depth + 1);
                return (shape, nullable || also);
            }
            self.notes.add(format!("A choice of schemas ({key}) is not carried over: anything is accepted there."));
            return (Shape::Anything, nullable);
        }
        if ["not", "if", "dependentSchemas", "dependencies", "patternProperties"].iter().any(|k| get(schema, k).is_some()) {
            self.notes.add("Conditions such as not, if, dependencies and patternProperties are not carried over.".to_owned());
        }
        let types: Vec<&str> = match get(schema, "type").map(|v| &v.data) {
            Some(Data::String(one)) => vec![one.as_str()],
            Some(Data::Array(several)) => several.iter().filter_map(text_of).collect(),
            _ => Vec::new(),
        };
        let nullable = types.contains(&"null");
        let types: Vec<&str> = types.into_iter().filter(|t| *t != "null").collect();
        let scalar = |name: &str| match name {
            "string" => Some(Scalar::String),
            "integer" => Some(Scalar::Integer),
            "number" => Some(Scalar::Number),
            "boolean" => Some(Scalar::Boolean),
            _ => None,
        };
        let shape = match types.as_slice() {
            ["object"] => Shape::Object(schema),
            ["array"] => Shape::Array(schema),
            [one] => scalar(one).map_or(Shape::Anything, |kind| Shape::Scalar(schema, kind)),
            [] if nullable => Shape::Scalar(schema, Scalar::Empty),
            [] if ["properties", "required", "additionalProperties"].iter().any(|k| get(schema, k).is_some()) => Shape::Object(schema),
            [] if get(schema, "items").is_some() || get(schema, "prefixItems").is_some() => Shape::Array(schema),
            [] => {
                let values: Vec<&Value> = match (get(schema, "enum").map(|v| &v.data), get(schema, "const")) {
                    (Some(Data::Array(values)), _) => values.iter().collect(),
                    (_, Some(one)) => vec![one],
                    _ => Vec::new(),
                };
                if values.is_empty() {
                    Shape::Anything
                } else if values.iter().all(|v| written(v).is_some()) {
                    Shape::Scalar(schema, Scalar::String)
                } else {
                    Shape::Anything
                }
            }
            several if several.iter().all(|t| scalar(t).is_some()) => {
                self.notes.add("A value of several types is written as text.".to_owned());
                Shape::Scalar(schema, Scalar::String)
            }
            _ => {
                self.notes.add("A value that may be an object, an array or a single value is written as anything.".to_owned());
                Shape::Anything
            }
        };
        (shape, nullable)
    }

    /// The base type and facets of a single value.
    fn facets(&mut self, schema: &'a Value, kind: Scalar) -> (&'static str, Vec<(&'static str, String)>) {
        let format = get(schema, "format").and_then(text_of);
        let base = match (kind, format) {
            (Scalar::String, Some("date-time")) => "xs:dateTime",
            (Scalar::String, Some("date")) => "xs:date",
            (Scalar::String, Some("time")) => "xs:time",
            (Scalar::String, Some("duration")) => "xs:duration",
            (Scalar::String, Some("uri" | "uri-reference" | "iri" | "iri-reference")) => "xs:anyURI",
            (Scalar::String | Scalar::Empty, _) => "xs:string",
            (Scalar::Integer, _) => "xs:integer",
            (Scalar::Number, _) => "xs:double",
            (Scalar::Boolean, _) => "xs:boolean",
        };
        let mut facets: Vec<(&'static str, String)> = Vec::new();
        if kind == Scalar::Empty {
            facets.push(("xs:length", "0".to_owned()));
            return (base, facets);
        }
        let allowed: Vec<&Value> = match (get(schema, "enum").map(|v| &v.data), get(schema, "const")) {
            (_, Some(one)) => vec![one],
            (Some(Data::Array(values)), _) => values.iter().collect(),
            _ => Vec::new(),
        };
        if allowed.len() > MAX_VALUES {
            self.notes.add("A long list of allowed values is left out.".to_owned());
        } else {
            let mut seen = HashSet::new();
            let values = allowed.iter().filter(|v| !matches!(v.data, Data::Null)).filter_map(|v| written(v));
            facets.extend(values.filter(|v| seen.insert(v.clone())).map(|v| ("xs:enumeration", v)));
        }
        match kind {
            Scalar::String => {
                for (key, facet) in [("minLength", "xs:minLength"), ("maxLength", "xs:maxLength")] {
                    if let Some(n) = count(schema, key).filter(|n| key != "minLength" || *n > 0) {
                        facets.push((facet, n.to_string()));
                    }
                }
                if let Some(pattern) = get(schema, "pattern").and_then(text_of) {
                    match anchored(pattern) {
                        Some(pattern) => facets.push(("xs:pattern", pattern)),
                        None => self.notes.add(format!("The pattern {pattern} has no counterpart in XML Schema and is left out.")),
                    }
                }
            }
            Scalar::Integer | Scalar::Number => {
                let fits = |n: &str| kind == Scalar::Number || n.strip_prefix('-').unwrap_or(n).bytes().all(|b| b.is_ascii_digit());
                for (key, inclusive, exclusive, flag) in [
                    ("minimum", "xs:minInclusive", "xs:minExclusive", "exclusiveMinimum"),
                    ("maximum", "xs:maxInclusive", "xs:maxExclusive", "exclusiveMaximum"),
                ] {
                    // (Draft 4 says `exclusiveMinimum: true` beside `minimum`; later drafts give the bound itself.)
                    let excluded = matches!(get(schema, flag).map(|v| &v.data), Some(Data::Bool(true)));
                    let bounds = [(get(schema, key), if excluded { exclusive } else { inclusive }), (get(schema, flag), exclusive)];
                    for (value, facet) in bounds {
                        let Some(Data::Number(n)) = value.map(|v| &v.data) else { continue };
                        if fits(n) {
                            facets.push((facet, n.clone()));
                        } else {
                            self.notes.add(format!("The bound {n} of a whole number is left out."));
                        }
                    }
                }
            }
            Scalar::Boolean | Scalar::Empty => {}
        }
        (base, facets)
    }

    /// `<xs:simpleType>` of `base` with `facets`; an empty value too when `or_empty`.
    fn simple_type(xml: &mut Xml, name: Option<&str>, base: &str, facets: &[(&str, String)], or_empty: bool) {
        let named: Vec<(&str, String)> = name.map(|n| ("name", n.to_owned())).into_iter().collect();
        xml.open("xs:simpleType", &named);
        if or_empty {
            xml.open("xs:union", &[]);
            Self::simple_type(xml, None, base, facets, false);
            Self::simple_type(xml, None, "xs:string", &[("xs:length", "0".to_owned())], false);
            xml.close("xs:union");
        } else if facets.is_empty() {
            xml.leaf("xs:restriction", &[("base", base.to_owned())]);
        } else {
            xml.open("xs:restriction", &[("base", base.to_owned())]);
            for (facet, value) in facets {
                xml.leaf(facet, &[("value", value.clone())]);
            }
            xml.close("xs:restriction");
        }
        xml.close("xs:simpleType");
    }

    fn documentation(xml: &mut Xml, schema: &Value) {
        let Some(said) = get(schema, "description").or_else(|| get(schema, "title")).and_then(text_of) else { return };
        let end = (0..=said.len().min(MAX_TEXT)).rev().find(|&at| said.is_char_boundary(at)).unwrap_or(0);
        xml.open("xs:annotation", &[]);
        xml.text("xs:documentation", said.get(..end).unwrap_or_default());
        xml.close("xs:annotation");
    }

    /// The declaration of the element `name` for values of `schema`, from `min` to `max` times (`None`: any number).
    fn element(&mut self, xml: &mut Xml, name: &str, schema: &'a Value, min: u32, max: Option<u32>, depth: usize) {
        self.written += 1;
        let mut attrs = vec![("name", name.to_owned())];
        let (shape, nullable) = if self.written > MAX_ELEMENTS || depth > MAX_DEPTH {
            self.notes.add("The schema is too large or too deep to write out: what is left accepts anything.".to_owned());
            (Shape::Anything, false)
        } else {
            self.shape(schema, depth)
        };
        if let Shape::Array(of) = shape {
            return self.array(xml, name, of, if nullable { 0 } else { min }, depth);
        }
        if min != 1 {
            attrs.push(("minOccurs", min.to_string()));
        }
        if max != Some(1) {
            attrs.push(("maxOccurs", max.map_or_else(|| "unbounded".to_owned(), |m| m.to_string())));
        }
        match shape {
            Shape::Array(_) => {}
            Shape::Anything => attrs.push(("type", "xs:anyType".to_owned())),
            Shape::Named(at) => attrs.push(("type", self.queue(at, nullable))),
            Shape::Scalar(of, kind) => {
                let (base, facets) = self.facets(of, kind);
                // (Text may be empty already, unless its facets say otherwise.)
                let or_empty = nullable && (base != "xs:string" || !facets.is_empty());
                if facets.is_empty() && !or_empty {
                    attrs.push(("type", base.to_owned()));
                } else {
                    xml.open("xs:element", &attrs);
                    Self::documentation(xml, of);
                    Self::simple_type(xml, None, base, &facets, or_empty);
                    xml.close("xs:element");
                    return;
                }
            }
            Shape::Object(of) => {
                if is_free(of) {
                    attrs.push(("type", "xs:anyType".to_owned()));
                } else {
                    xml.open("xs:element", &attrs);
                    Self::documentation(xml, of);
                    self.complex_type(xml, None, of, nullable, depth);
                    xml.close("xs:element");
                    return;
                }
            }
        }
        if get(schema, "description").is_some() {
            xml.open("xs:element", &attrs);
            Self::documentation(xml, schema);
            xml.close("xs:element");
        } else {
            xml.leaf("xs:element", &attrs);
        }
    }

    /// The element `name` for the array `schema`: one element for each item.
    fn array(&mut self, xml: &mut Xml, name: &str, schema: &'a Value, min: u32, depth: usize) {
        let (items, mut max) = match (get(schema, "items"), get(schema, "prefixItems")) {
            (Some(items), None) if !matches!(items.data, Data::Array(_)) => (Some(items), count(schema, "maxItems")),
            (None, None) => (None, count(schema, "maxItems")),
            _ => {
                self.notes.add("A tuple (items given one by one) is written as any number of anything.".to_owned());
                (None, None)
            }
        };
        if max == Some(0) {
            max = Some(1);
        }
        let min = if min == 0 { 0 } else { count(schema, "minItems").unwrap_or(0).min(max.unwrap_or(u32::MAX)) };
        let Some(items) = items else {
            let mut attrs = vec![("name", name.to_owned()), ("type", "xs:anyType".to_owned()), ("minOccurs", min.to_string())];
            attrs.push(("maxOccurs", max.map_or_else(|| "unbounded".to_owned(), |m| m.to_string())));
            xml.leaf("xs:element", &attrs);
            return;
        };
        // (Convert writes an array in an array as `item` elements in an element of the name.)
        if matches!(self.shape(items, depth + 1).0, Shape::Array(_)) && depth < MAX_DEPTH {
            let mut attrs = vec![("name", name.to_owned()), ("minOccurs", min.to_string())];
            attrs.push(("maxOccurs", max.map_or_else(|| "unbounded".to_owned(), |m| m.to_string())));
            xml.open("xs:element", &attrs);
            xml.open("xs:complexType", &[]);
            xml.open("xs:sequence", &[]);
            self.element(xml, "item", items, 1, Some(1), depth + 1);
            xml.close("xs:sequence");
            xml.close("xs:complexType");
            xml.close("xs:element");
            return;
        }
        self.element(xml, name, items, min, max, depth + 1);
    }

    /// The type of the object `schema`: named `name`, or written where it is used. `nullable`: an empty element is one too.
    fn complex_type(&mut self, xml: &mut Xml, name: Option<&str>, schema: &'a Value, nullable: bool, depth: usize) {
        let required: HashSet<&str> = match get(schema, "required").map(|v| &v.data) {
            Some(Data::Array(names)) => names.iter().filter_map(text_of).collect(),
            _ => HashSet::new(),
        };
        let mut head: Vec<(&str, String)> = name.map(|n| ("name", n.to_owned())).into_iter().collect();
        if is_free(schema) {
            head.push(("mixed", "true".to_owned()));
            xml.open("xs:complexType", &head);
            xml.open("xs:sequence", &[]);
            xml.leaf("xs:any", &[("minOccurs", "0".to_owned()), ("maxOccurs", "unbounded".to_owned()), ("processContents", "lax".to_owned())]);
            xml.close("xs:sequence");
            xml.leaf("xs:anyAttribute", &[("processContents", "lax".to_owned())]);
            xml.close("xs:complexType");
            return;
        }
        if !matches!(get(schema, "additionalProperties").map(|v| &v.data), Some(Data::Bool(false))) {
            self.notes.add("Members that the JSON Schema does not name are refused by the XML Schema.".to_owned());
        }
        let mut text: Option<&'a Value> = None;
        let mut attributes: Vec<(String, &'a Value, bool)> = Vec::new();
        let mut elements: Vec<(String, &'a Value, bool)> = Vec::new();
        let mut names = HashSet::new();
        for member in get(schema, "properties").map(members_of).unwrap_or_default() {
            let needed = required.contains(member.key.as_str());
            if member.key == "#text" {
                text = Some(&member.value);
            } else if let Some(attribute) = member.key.strip_prefix('@') {
                // (Declarations of namespaces and of where the schema is are not attributes a schema declares.)
                if attribute == "xmlns" || attribute.starts_with("xmlns:") || attribute.starts_with("xsi:") {
                    continue;
                }
                let attribute = repair_ncname(attribute);
                if names.insert(format!("@{attribute}")) {
                    attributes.push((attribute, &member.value, needed));
                }
            } else {
                let element = repair_ncname(&member.key);
                if element != member.key {
                    self.notes.add(format!("'{}' is not a name in XML: it is written '{element}', as Convert writes it.", member.key));
                }
                if names.insert(element.clone()) {
                    elements.push((element, &member.value, needed));
                } else {
                    self.notes.add(format!("Two members are written '{element}' in XML: only the first is declared."));
                }
            }
        }
        for missing in &required {
            if get(schema, "properties").and_then(|p| p.get(missing)).is_none() {
                self.notes.add(format!("The required member {missing} has no schema of its own and is not declared."));
            }
        }
        // (Convert writes `null` as an empty element: it has none of the attributes, and no text.)
        if nullable {
            for attribute in &mut attributes {
                attribute.2 = false;
            }
        }
        if let (Some(of), true) = (text, elements.is_empty()) {
            let value = match self.shape(of, depth + 1).0 {
                Shape::Scalar(of, kind) => Some((of, kind)),
                Shape::Named(at) => self.single(at, depth),
                _ => None,
            };
            let kind = match value {
                Some((of, kind)) if !nullable => self.facets(of, kind).0,
                _ => "xs:string",
            };
            xml.open("xs:complexType", &head);
            xml.open("xs:simpleContent", &[]);
            xml.open("xs:extension", &[("base", kind.to_owned())]);
            self.attributes(xml, &attributes, depth);
            xml.close("xs:extension");
            xml.close("xs:simpleContent");
            xml.close("xs:complexType");
            return;
        }
        if text.is_some() {
            head.push(("mixed", "true".to_owned()));
        }
        xml.open("xs:complexType", &head);
        if !elements.is_empty() {
            // (Members have no order: where none repeats, the elements may come in any.)
            let any_order = elements.len() > 1 && elements.iter().all(|(_, of, _)| !matches!(self.shape(of, depth + 1).0, Shape::Array(_)));
            let group = if any_order { "xs:all" } else { "xs:sequence" };
            if !any_order && elements.len() > 1 {
                self.notes.add("Where a member is a list, the XML elements have to come in the order the schema names the members.".to_owned());
            }
            let optional: Vec<(&str, String)> = if nullable { vec![("minOccurs", "0".to_owned())] } else { Vec::new() };
            xml.open(group, &optional);
            for (element, of, needed) in &elements {
                self.element(xml, element, of, u32::from(*needed), Some(1), depth + 1);
            }
            xml.close(group);
        }
        self.attributes(xml, &attributes, depth);
        xml.close("xs:complexType");
    }

    fn attributes(&mut self, xml: &mut Xml, attributes: &[(String, &'a Value, bool)], depth: usize) {
        for (name, schema, needed) in attributes {
            let mut attrs = vec![("name", name.clone())];
            if *needed {
                attrs.push(("use", "required".to_owned()));
            }
            let (shape, nullable) = self.shape(schema, depth + 1);
            let value = match shape {
                Shape::Scalar(of, kind) => Some((of, kind)),
                Shape::Named(at) if self.single(at, depth).is_some() => {
                    attrs.push(("type", self.queue(at, nullable)));
                    xml.leaf("xs:attribute", &attrs);
                    continue;
                }
                _ => None,
            };
            let (base, facets) = match value {
                Some((of, kind)) => self.facets(of, kind),
                None => ("xs:string", Vec::new()),
            };
            // (Convert writes `null` as an attribute with no text.)
            let or_empty = nullable && (base != "xs:string" || !facets.is_empty());
            if facets.is_empty() && !or_empty {
                attrs.push(("type", base.to_owned()));
                xml.leaf("xs:attribute", &attrs);
            } else {
                xml.open("xs:attribute", &attrs);
                Self::simple_type(xml, None, base, &facets, or_empty);
                xml.close("xs:attribute");
            }
        }
    }
}

/// An object schema that names no member and does not close the object.
fn is_free(schema: &Value) -> bool {
    let named = schema.get("properties").map(members_of).is_some_and(|m| !m.is_empty());
    !named && !matches!(schema.get("additionalProperties").map(|v| &v.data), Some(Data::Bool(false)))
}

/// `base`, or `base` with a number, whichever is not taken yet.
fn free_name(taken: &mut HashSet<String>, base: &str) -> String {
    let mut name = base.to_owned();
    let mut n = 1u32;
    while !taken.insert(name.clone()) {
        n = n.saturating_add(1);
        name = format!("{base}{n}");
    }
    name
}

/// The definitions of `root`, by the pointer a `$ref` writes them with, each with a type name of its own.
fn definitions(root: &Value) -> Vec<Definition<'_>> {
    let mut out: Vec<Definition<'_>> = Vec::new();
    let mut taken = HashSet::new();
    for keyword in ["$defs", "definitions"] {
        for member in root.get(keyword).map(members_of).unwrap_or_default() {
            let base = repair_ncname(&member.key);
            let name = free_name(&mut taken, &base);
            let nullable_name = free_name(&mut taken, &format!("{base}_or_null"));
            let pointer = format!("#/{keyword}/{}", member.key.replace('~', "~0").replace('/', "~1"));
            out.push(Definition { pointer, name, nullable_name, schema: &member.value });
        }
    }
    out
}

/// The XML Schema of what Convert writes for the instances of the JSON Schema `text`.
pub fn json_schema_to_xsd(text: &str) -> Result<Translated, String> {
    let read = parse(text, &Options { dialect: Dialect::Json5, ..Options::default() });
    if let Some(problem) = read.diagnostics.first() {
        return Err(format!("the JSON Schema has errors, so it is not translated: {}", problem.message()));
    }
    let root = read.root.ok_or_else(|| "the JSON Schema is empty".to_owned())?;
    if !matches!(root.data, Data::Object(_)) {
        return Err("a JSON Schema is an object".to_owned());
    }
    let mut builder =
        Builder { definitions: definitions(&root), queue: VecDeque::new(), queued: HashSet::new(), written: 0, notes: Notes::default() };
    // What the root says, through the references that stand for it.
    let mut top: &Value = &root;
    for _ in 0..MAX_DEPTH {
        let Some(target) = top.get("$ref").and_then(text_of).and_then(|to| builder.definition(to)) else { break };
        let Some(next) = builder.definitions.get(target).map(|d| d.schema) else { break };
        top = next;
    }
    let only = match top.get("properties").map(members_of) {
        Some([one])
            if !one.key.starts_with(['@', '#'])
                && matches!(top.get("required").map(|v| &v.data), Some(Data::Array(names)) if names.iter().any(|n| text_of(n) == Some(&one.key))) =>
        {
            Some((repair_ncname(&one.key), &one.value))
        }
        _ => None,
    };
    // (Convert makes no root element of a list: an object whose one member is a list is under `root`, like any other.)
    let only = only.filter(|(_, of)| !matches!(builder.shape(of, 0).0, Shape::Array(_)));
    let required = match top.get("required").map(|v| &v.data) {
        Some(Data::Array(names)) => names.len(),
        _ => 0,
    };
    if only.is_none() && required < 2 && top.get("properties").map(members_of).is_some_and(|m| !m.is_empty()) {
        builder.notes.add("Data with only one member is written by Convert with that member as the root element, not under root.".to_owned());
    }
    let (name, schema) = only.unwrap_or_else(|| ("root".to_owned(), top));
    let mut xml = Xml::new();
    xml.indent();
    // (A root that is an array is `item` elements under `root`, as Convert writes it.)
    if matches!(builder.shape(schema, 0).0, Shape::Array(_)) && name == "root" {
        xml.open("xs:element", &[("name", name)]);
        xml.open("xs:complexType", &[]);
        xml.open("xs:sequence", &[]);
        builder.element(&mut xml, "item", schema, 0, None, 1);
        xml.close("xs:sequence");
        xml.close("xs:complexType");
        xml.close("xs:element");
    } else {
        builder.element(&mut xml, &name, schema, 1, Some(1), 0);
    }
    while let Some((at, nullable)) = builder.queue.pop_front() {
        let type_name = builder.type_name(at, nullable);
        let Some(of) = builder.definitions.get(at).map(|d| d.schema) else { continue };
        match builder.shape(of, 0).0 {
            Shape::Object(of) => builder.complex_type(&mut xml, Some(&type_name), of, nullable, 0),
            Shape::Scalar(of, kind) => {
                let (base, facets) = builder.facets(of, kind);
                Builder::simple_type(&mut xml, Some(&type_name), base, &facets, nullable && (base != "xs:string" || !facets.is_empty()));
            }
            // (Only objects and single values are referred to by name.)
            Shape::Anything | Shape::Array(_) | Shape::Named(_) => {}
        }
        if builder.written > MAX_ELEMENTS {
            break;
        }
    }
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    for note in &builder.notes.0 {
        text.push_str(&comment(note));
    }
    text.push_str(&format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\">\n"));
    text.push_str(&xml.into_text());
    text.push_str("</xs:schema>\n");
    Ok(Translated { text, notes: builder.notes.0 })
}
