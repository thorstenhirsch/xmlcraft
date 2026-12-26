//! A grammar written in another grammar language: a DTD as an XML Schema, an XML Schema as a DTD or a JSON Schema, a JSON Schema as
//! an XML Schema.
//!
//! The grammar is read as validation reads it (the files it includes or refers to are found by the resolver), the translation is
//! `xmlcraft_infer::translate`'s, and what it wrote is read back: a problem in it is one more note, not a surprise later.

use xmlcraft_dtd::{Dtd, ResolvingSubsetLoader, compile, parse_dtd_file, parse_external_subset};
use xmlcraft_infer::translate::{Translated, dtd_to_xsd, json_schema_to_xsd, xsd_to_dtd, xsd_to_json_schema};
use xmlcraft_json_syntax::{Data, Dialect, Options, parse as parse_json};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::Severity;
use xmlcraft_xsd::schema::{ElementId, Schema};
use xmlcraft_xsd::{ResolvingLoader, assemble, load};

/// The most bytes of a grammar that is translated.
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The most problems of the grammar or of the result that are named.
const MAX_REPORTED: usize = 3;

/// A language a grammar is translated from or to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaLanguage {
    Dtd,
    Xsd,
    JsonSchema,
}

impl SchemaLanguage {
    pub fn name(self) -> &'static str {
        match self {
            SchemaLanguage::Dtd => "dtd",
            SchemaLanguage::Xsd => "xsd",
            SchemaLanguage::JsonSchema => "json-schema",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [SchemaLanguage::Dtd, SchemaLanguage::Xsd, SchemaLanguage::JsonSchema].into_iter().find(|l| l.name() == name)
    }
}

/// What a grammar written in `from` can be translated to; the first is what is meant when nothing is said.
pub fn targets(from: SchemaLanguage) -> &'static [SchemaLanguage] {
    match from {
        SchemaLanguage::Dtd | SchemaLanguage::JsonSchema => &[SchemaLanguage::Xsd],
        SchemaLanguage::Xsd => &[SchemaLanguage::Dtd, SchemaLanguage::JsonSchema],
    }
}

/// Whether the JSON text is a schema rather than data: it names the JSON Schema dialect it is written in, or it describes an object
/// by its properties, or holds definitions.
pub fn is_json_schema(text: &str) -> bool {
    if text.len() > MAX_BYTES {
        return false;
    }
    let read = parse_json(text, &Options { dialect: Dialect::Json5, ..Options::default() });
    let Some(root) = read.root else { return false };
    let string_of = |key: &str| match root.get(key).map(|v| &v.data) {
        Some(Data::String(s)) => Some(s.clone()),
        _ => None,
    };
    let is_object = |key: &str| matches!(root.get(key).map(|v| &v.data), Some(Data::Object(_)));
    string_of("$schema").is_some_and(|s| s.contains("json-schema.org"))
        || (string_of("type").as_deref() == Some("object") && is_object("properties"))
        || is_object("$defs")
}

fn refused(what: &str, errors: &[String]) -> String {
    let named = errors.iter().take(MAX_REPORTED).cloned().collect::<Vec<_>>().join(" ");
    format!("{what} has errors, so it is not translated: {named}")
}

fn to_be_fixed(problems: impl Iterator<Item = String>) -> impl Iterator<Item = String> {
    problems.take(MAX_REPORTED).map(|p| format!("To be fixed by hand in the result: {p}"))
}

/// The DTD that `text` at `location` is, with the parts it refers to.
fn read_dtd(text: &str, location: &str, resolver: &Resolver) -> Result<Dtd, String> {
    let mut loader = ResolvingSubsetLoader::new(resolver);
    let parsed = parse_dtd_file(text, location, &mut loader);
    let errors: Vec<String> =
        parsed.diagnostics.iter().filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message()).collect();
    if !errors.is_empty() {
        return Err(refused("the DTD", &errors));
    }
    if parsed.dtd.elements.is_empty() {
        return Err("the DTD declares no element".to_owned());
    }
    Ok(parsed.dtd)
}

/// The XML Schema that `text` at `location` is, with what it includes and imports, and what is wrong with it.
fn read_xsd(text: &str, location: &str, resolver: &Resolver) -> (Schema, Vec<String>) {
    let documents = load(text, location, &mut ResolvingLoader::new(resolver));
    let assembly = assemble(&documents);
    let errors = documents
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| d.diagnostic.message())
        .collect();
    (assembly.schema, errors)
}

/// The grammar `text` (at `location`, when it is a file), written in `from`, in the language `to`.
pub fn convert_grammar(text: &str, location: &str, from: SchemaLanguage, to: SchemaLanguage, resolver: &Resolver) -> Result<Translated, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("grammars of more than {} MB are not translated", MAX_BYTES / (1024 * 1024)));
    }
    if !targets(from).contains(&to) {
        return Err(format!("{} is not translated to {}", from.name(), to.name()));
    }
    crate::validation::install_schema_xpath();
    match from {
        SchemaLanguage::Dtd | SchemaLanguage::JsonSchema => {
            let mut done = match from {
                SchemaLanguage::Dtd => dtd_to_xsd(&read_dtd(text, location, resolver)?, None),
                _ => json_schema_to_xsd(text)?,
            };
            let (_, problems) = read_xsd(&done.text, "", resolver);
            done.notes.extend(to_be_fixed(problems.into_iter()));
            Ok(done)
        }
        SchemaLanguage::Xsd => {
            let (schema, errors) = read_xsd(text, location, resolver);
            if !errors.is_empty() {
                return Err(refused("the schema", &errors));
            }
            if !(0..schema.elements.len()).any(|i| schema.is_global(ElementId(i))) {
                return Err("the schema declares no global element".to_owned());
            }
            if to == SchemaLanguage::JsonSchema {
                return Ok(xsd_to_json_schema(&schema));
            }
            let mut done = xsd_to_dtd(&schema);
            let read = parse_external_subset(&done.text);
            let compiled = compile(&read.dtd, None);
            let problems = read.diagnostics.iter().chain(&compiled.diagnostics);
            let problems = problems.filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message());
            done.notes.extend(to_be_fixed(problems));
            Ok(done)
        }
    }
}
