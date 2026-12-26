//! Grammars written in another grammar language: DTD and XML Schema, XML Schema and JSON Schema.
//!
//! The two languages do not say the same things, so what the other one cannot express is listed in the notes, and written at the top of
//! the result: a translation accepts every document the original accepted wherever that can be done, and says where it accepts more.

mod from_dtd;
mod from_json_schema;
mod from_xsd;
mod json;
mod to_json_schema;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use xmlcraft_syntax::XML_NAMESPACE;
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::schema::{ElementId, Schema};

pub use from_dtd::dtd_to_xsd;
pub use from_json_schema::json_schema_to_xsd;
pub use from_xsd::xsd_to_dtd;
pub use to_json_schema::xsd_to_json_schema;

/// The most notes one translation keeps.
const MAX_NOTES: usize = 40;

/// A grammar written in the other language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translated {
    pub text: String,
    /// What the other language cannot say, or could not be said.
    pub notes: Vec<String>,
}

/// The notes of a translation: each said once, and not without end.
#[derive(Default)]
struct Notes(Vec<String>);

impl Notes {
    fn add(&mut self, note: String) {
        if self.0.len() < MAX_NOTES && !self.0.contains(&note) {
            self.0.push(note);
        }
    }
}

/// The text of a comment that says `note`: `--` cannot be written in one.
fn comment(note: &str) -> String {
    let mut text = note.replace("--", "- -").replace("--", "- -");
    if text.ends_with('-') {
        text.push(' ');
    }
    format!("<!-- {text} -->\n")
}

/// The prefix documents of `schema` are written with for each of its namespaces: one namespace and nothing outside it is the
/// default one (no prefix), otherwise each has its own.
fn prefixes(schema: &Schema) -> BTreeMap<String, String> {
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
    namespaces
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
        .collect()
}

/// An element's name as documents write it.
fn written_name(prefixes: &BTreeMap<String, String>, name: &QName) -> String {
    match name.namespace.as_deref() {
        Some(XML_NAMESPACE) => format!("xml:{}", name.local),
        Some(namespace) => match prefixes.get(namespace).filter(|p| !p.is_empty()) {
            Some(prefix) => format!("{prefix}:{}", name.local),
            None => name.local.clone(),
        },
        None => name.local.clone(),
    }
}

/// An attribute's name as documents write it. No default namespace holds an attribute: one with a namespace has a prefix.
fn written_attribute(prefixes: &BTreeMap<String, String>, notes: &mut Notes, name: &QName) -> String {
    if let Some(namespace) = name.namespace.as_deref().filter(|n| *n != XML_NAMESPACE)
        && prefixes.get(namespace).is_none_or(String::is_empty)
    {
        notes.add(format!("The attribute {} of the namespace {namespace} is written with the prefix a.", name.local));
        return format!("a:{}", name.local);
    }
    written_name(prefixes, name)
}

/// The members of each substitution group, by its head.
fn substitution_members(schema: &Schema) -> HashMap<ElementId, Vec<ElementId>> {
    let mut members: HashMap<ElementId, Vec<ElementId>> = HashMap::new();
    for id in (0..schema.elements.len()).map(ElementId) {
        if let Some(head) = schema.element(id).and_then(|e| e.substitution_group) {
            members.entry(head).or_default().push(id);
        }
    }
    members
}

/// The elements that may be written where `id` is declared: itself unless it is abstract, and its substitution group.
fn substitutes(schema: &Schema, members: &HashMap<ElementId, Vec<ElementId>>, id: ElementId) -> Vec<ElementId> {
    let mut out = Vec::new();
    let mut open = vec![id];
    let mut seen = HashSet::new();
    while let Some(next) = open.pop() {
        if !seen.insert(next) {
            continue;
        }
        if schema.element(next).is_some_and(|e| !e.abstract_) {
            out.push(next);
        }
        if let Some(members) = members.get(&next) {
            open.extend(members.iter().rev());
        }
    }
    out
}
