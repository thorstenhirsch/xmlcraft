//! A DTD as an XML Schema: every element a global declaration, every use of it a reference.

use std::collections::{BTreeSet, HashMap, HashSet};

use xmlcraft_dtd::{AttType, ContentSpec, Default as Given, Dtd, Occurs, Particle, ParticleKind, ValueReader, compile};
use xmlcraft_grammar::Name;
use xmlcraft_syntax::{XML_NAMESPACE, is_ncname};
use xmlcraft_xsd::XSD_NAMESPACE;

use super::{Notes, Translated, comment};
use crate::xsd::{Xml, escape};

/// How deep the groups of a content model are written.
const MAX_DEPTH: usize = 64;

/// One attribute of an element, as the DTD declares it.
struct Attribute {
    name: String,
    ty: AttType,
    /// `required`, `default` or `fixed`, with the value.
    given: Given,
}

struct Writer<'a> {
    /// The prefix the declarations of the schema's own namespace are written with in the DTD (often none).
    prefix: &'a str,
    notes: Notes,
    xml: Xml,
    imports_xml: bool,
}

fn split(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("", name))
}

fn occurs(value: Occurs) -> Vec<(&'static str, String)> {
    let (least, most) = match value {
        Occurs::Once => (None, None),
        Occurs::Optional => (Some("0"), None),
        Occurs::ZeroOrMore => (Some("0"), Some("unbounded")),
        Occurs::OneOrMore => (None, Some("unbounded")),
    };
    least.map(|v| ("minOccurs", v.to_owned())).into_iter().chain(most.map(|v| ("maxOccurs", v.to_owned()))).collect()
}

impl Writer<'_> {
    /// The local name of `name` if this schema can declare it: it has the schema's prefix and is a name without a colon.
    fn local<'n>(&self, name: &'n str) -> Option<&'n str> {
        let (prefix, local) = split(name);
        (prefix == self.prefix && is_ncname(local)).then_some(local)
    }

    /// A use of the element `name` in a content model.
    fn reference(&mut self, name: &str, value: Occurs) {
        if let Some(local) = self.local(name) {
            let mut attributes = vec![("ref", local.to_owned())];
            attributes.extend(occurs(value));
            self.xml.leaf("xs:element", &attributes);
        } else {
            self.notes.add(format!("The element {name} belongs to another namespace: any element of another namespace is let in there."));
            let mut attributes = vec![("namespace", "##other".to_owned()), ("processContents", "lax".to_owned())];
            attributes.extend(occurs(value));
            self.xml.leaf("xs:any", &attributes);
        }
    }

    fn particle(&mut self, particle: &Particle, depth: usize) {
        match &particle.kind {
            ParticleKind::Name(name) => self.reference(name, particle.occurs),
            ParticleKind::Sequence(items) | ParticleKind::Choice(items) => {
                let tag = if matches!(particle.kind, ParticleKind::Choice(_)) { "xs:choice" } else { "xs:sequence" };
                if depth >= MAX_DEPTH {
                    self.notes.add("A content model is nested too deeply: any elements are let in there.".to_owned());
                    self.xml.leaf("xs:any", &[("minOccurs", "0".to_owned()), ("processContents", "lax".to_owned())]);
                    return;
                }
                self.xml.open(tag, &occurs(particle.occurs));
                for item in items {
                    self.particle(item, depth + 1);
                }
                self.xml.close(tag);
            }
        }
    }

    fn attribute(&mut self, element: &str, attribute: &Attribute, reader: &ValueReader<'_>, grammar: &xmlcraft_grammar::Grammar) {
        let (prefix, local) = split(&attribute.name);
        let mut written: Vec<(&str, String)> = Vec::new();
        if prefix == "xml" && matches!(local, "lang" | "space" | "base" | "id") {
            self.imports_xml = true;
            written.push(("ref", attribute.name.clone()));
        } else if prefix.is_empty() && is_ncname(local) {
            written.push(("name", local.to_owned()));
        } else if prefix == self.prefix && is_ncname(local) {
            written.push(("name", local.to_owned()));
            written.push(("form", "qualified".to_owned()));
        } else {
            return;
        }
        // The value as it is in a document: the references replaced.
        let value = |literal: &str| {
            grammar
                .element(&Name::local(element))
                .and_then(|e| e.attributes.iter().find(|a| a.name.local == attribute.name))
                .and_then(|a| reader.read(literal, &a.ty).ok())
                .unwrap_or_else(|| literal.to_owned())
        };
        let by_reference = written.first().is_some_and(|(k, _)| *k == "ref");
        let listed = match &attribute.ty {
            AttType::Enumeration(values) | AttType::Notation(values) => Some(values),
            _ => None,
        };
        if matches!(attribute.ty, AttType::Notation(_)) {
            self.notes.add("An attribute of type NOTATION is written as a list of the names it may have.".to_owned());
        }
        if !by_reference && listed.is_none() {
            let ty = match attribute.ty {
                AttType::Id => "xs:ID",
                AttType::Idref => "xs:IDREF",
                AttType::Idrefs => "xs:IDREFS",
                AttType::Entity => "xs:ENTITY",
                AttType::Entities => "xs:ENTITIES",
                AttType::Nmtoken => "xs:NMTOKEN",
                AttType::Nmtokens => "xs:NMTOKENS",
                _ => "xs:string",
            };
            written.push(("type", ty.to_owned()));
        }
        match &attribute.given {
            Given::Required => written.push(("use", "required".to_owned())),
            Given::Implied => {}
            // (A schema gives an ID no default.)
            Given::Fixed(_) | Given::Value(_) if attribute.ty == AttType::Id => {
                self.notes.add(format!("The ID attribute {} of {element} has a default, which a schema cannot give.", attribute.name));
            }
            Given::Fixed(literal) => written.push(("fixed", value(literal))),
            Given::Value(literal) => written.push(("default", value(literal))),
        }
        match listed.filter(|_| !by_reference) {
            Some(values) => {
                self.xml.open("xs:attribute", &written);
                self.xml.open("xs:simpleType", &[]);
                self.xml.open("xs:restriction", &[("base", "xs:NMTOKEN".to_owned())]);
                for value in values {
                    self.xml.leaf("xs:enumeration", &[("value", value.clone())]);
                }
                self.xml.close("xs:restriction");
                self.xml.close("xs:simpleType");
                self.xml.close("xs:attribute");
            }
            None => self.xml.leaf("xs:attribute", &written),
        }
    }
}

/// The XML Schema that says what `dtd` says. `root` is the element a document starts with, when that is known: it is written first.
pub fn dtd_to_xsd(dtd: &Dtd, root: Option<&str>) -> Translated {
    // The first declaration of a name is the one that counts.
    let mut elements: Vec<(&str, Option<&ContentSpec>)> = Vec::new();
    let mut declared = HashSet::new();
    for element in &dtd.elements {
        if declared.insert(element.name.as_str()) {
            elements.push((&element.name, Some(&element.spec)));
        }
    }
    let mut attributes: HashMap<&str, Vec<Attribute>> = HashMap::new();
    let mut named = HashSet::new();
    let mut namespaces: HashMap<&str, &str> = HashMap::new();
    for list in &dtd.attlists {
        for def in &list.defs {
            if let Some(prefix) = def.name.strip_prefix("xmlns").and_then(|rest| if rest.is_empty() { Some("") } else { rest.strip_prefix(':') }) {
                if let Given::Fixed(value) | Given::Value(value) = &def.default {
                    namespaces.entry(prefix).or_insert(value);
                }
            } else if !def.name.starts_with("xsi:") && named.insert((list.element.as_str(), def.name.as_str())) {
                attributes.entry(&list.element).or_default().push(Attribute {
                    name: def.name.clone(),
                    ty: def.ty.clone(),
                    given: def.default.clone(),
                });
            }
        }
    }
    let first = root.filter(|r| declared.contains(r)).or_else(|| elements.first().map(|(name, _)| *name));
    let prefix = first.map(|name| split(name).0).unwrap_or_default();
    let namespace = namespaces.get(prefix).copied().filter(|n| !n.is_empty());
    if let Some(first) = first {
        elements.sort_by_key(|(name, _)| *name != first);
    }

    // Elements a content model or an attribute list names and no declaration makes.
    let mut mentioned = BTreeSet::new();
    let mut open: Vec<&Particle> = Vec::new();
    for (_, spec) in &elements {
        match spec {
            Some(ContentSpec::Mixed(names)) => mentioned.extend(names.iter().map(String::as_str)),
            Some(ContentSpec::Children(particle)) => open.push(particle),
            _ => {}
        }
    }
    while let Some(particle) = open.pop() {
        match &particle.kind {
            ParticleKind::Name(name) => {
                mentioned.insert(name.as_str());
            }
            ParticleKind::Sequence(items) | ParticleKind::Choice(items) => open.extend(items),
        }
    }
    mentioned.extend(attributes.keys().copied());
    let undeclared: Vec<&str> = mentioned.into_iter().filter(|name| !declared.contains(name)).collect();

    let mut writer = Writer { prefix, notes: Notes::default(), xml: Xml::new(), imports_xml: false };
    if !prefix.is_empty() && namespace.is_none() {
        writer.notes.add(format!("The DTD gives the prefix {prefix} no fixed namespace: set targetNamespace to the one the documents use."));
    }
    let compiled = compile(dtd, first);
    let reader = ValueReader::new(&compiled.grammar);
    writer.xml.indent();
    for (name, spec) in elements.iter().copied().chain(undeclared.iter().map(|n| (*n, None))) {
        let Some(local) = writer.local(name).map(str::to_owned) else {
            writer.notes.add(format!("The element {name} is not in this schema's namespace: declare it in a schema of its own."));
            continue;
        };
        let own = attributes.get(name).map(Vec::as_slice).unwrap_or_default();
        let other: Vec<&str> = own
            .iter()
            .map(|a| a.name.as_str())
            .filter(|a| {
                let (p, l) = split(a);
                !(p.is_empty() || p == prefix || (p == "xml" && matches!(l, "lang" | "space" | "base" | "id")))
            })
            .collect();
        if !other.is_empty() {
            writer.notes.add(format!(
                "The attributes {} of {name} belong to another namespace: any attribute of another namespace is let in there.",
                other.join(", ")
            ));
        }
        let written = own.len().saturating_sub(other.len()) > 0 || !other.is_empty();
        let named = ("name", local);
        let Some(spec) = spec else {
            writer.notes.add(format!("The element {name} is used and not declared: it may hold anything."));
            writer.xml.leaf("xs:element", &[named]);
            continue;
        };
        let text_only = matches!(spec, ContentSpec::Mixed(names) if names.is_empty());
        if text_only && !written {
            writer.xml.leaf("xs:element", &[named, ("type", "xs:string".to_owned())]);
            continue;
        }
        writer.xml.open("xs:element", &[named]);
        if matches!(spec, ContentSpec::Empty) && !written {
            writer.xml.leaf("xs:complexType", &[]);
            writer.xml.close("xs:element");
            continue;
        }
        let mixed = match spec {
            ContentSpec::Any => true,
            ContentSpec::Mixed(names) => !names.is_empty(),
            _ => false,
        };
        writer.xml.open("xs:complexType", &if mixed { vec![("mixed", "true".to_owned())] } else { Vec::new() });
        match spec {
            ContentSpec::Empty => {}
            ContentSpec::Any => {
                writer.xml.open("xs:sequence", &[]);
                writer.xml.leaf("xs:any", &[("minOccurs", "0".to_owned()), ("maxOccurs", "unbounded".to_owned())]);
                writer.xml.close("xs:sequence");
            }
            ContentSpec::Mixed(names) if names.is_empty() => {
                writer.xml.open("xs:simpleContent", &[]);
                writer.xml.open("xs:extension", &[("base", "xs:string".to_owned())]);
            }
            ContentSpec::Mixed(names) => {
                writer.xml.open("xs:choice", &[("minOccurs", "0".to_owned()), ("maxOccurs", "unbounded".to_owned())]);
                let mut seen = HashSet::new();
                for child in names.iter().filter(|n| seen.insert(n.as_str())) {
                    writer.reference(child, Occurs::Once);
                }
                writer.xml.close("xs:choice");
            }
            ContentSpec::Children(particle) => {
                // (A type holds a group, not a single element.)
                if matches!(particle.kind, ParticleKind::Name(_)) {
                    writer.xml.open("xs:sequence", &[]);
                    writer.particle(particle, 1);
                    writer.xml.close("xs:sequence");
                } else {
                    writer.particle(particle, 0);
                }
            }
        }
        for attribute in own {
            writer.attribute(name, attribute, &reader, &compiled.grammar);
        }
        if !other.is_empty() {
            writer.xml.leaf("xs:anyAttribute", &[("namespace", "##other".to_owned()), ("processContents", "lax".to_owned())]);
        }
        if text_only {
            writer.xml.close("xs:extension");
            writer.xml.close("xs:simpleContent");
        }
        writer.xml.close("xs:complexType");
        writer.xml.close("xs:element");
    }
    if !dtd.general_entities.is_empty() {
        writer.notes.add("The DTD declares entities, which a schema cannot: documents that use them still need the DTD for those.".to_owned());
    }
    if !dtd.notations.is_empty() {
        writer.notes.add("The notations of the DTD are not carried over.".to_owned());
    }
    if dtd.incomplete {
        writer.notes.add("Parts of the DTD could not be read, so what they declare is missing.".to_owned());
    }

    let Writer { notes, xml, imports_xml, .. } = writer;
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    for note in &notes.0 {
        text.push_str(&comment(note));
    }
    text.push_str(&format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\""));
    if let Some(namespace) = namespace {
        let namespace = escape(namespace);
        text.push_str(&format!("\n    targetNamespace=\"{namespace}\"\n    xmlns=\"{namespace}\"\n    elementFormDefault=\"qualified\""));
    }
    text.push_str(">\n");
    if imports_xml {
        text.push_str(&format!("  <xs:import namespace=\"{XML_NAMESPACE}\" schemaLocation=\"http://www.w3.org/2001/xml.xsd\"/>\n"));
    }
    text.push_str(&xml.into_text());
    text.push_str("</xs:schema>\n");
    Translated { text, notes: notes.0 }
}
