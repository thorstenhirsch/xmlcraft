//! A check of documents against a grammar given as text: for a generated sample, which need not name the grammar it was made
//! from.

use xmlcraft_dtd::{LoadRequest, Loaded, ResolvingSubsetLoader, SubsetLoader, doctype_parts};
use xmlcraft_json::SchemaSet;
use xmlcraft_json_syntax::{Dialect, Options as JsonOptions};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{Code, Diagnostic, Severity, parse};
use xmlcraft_validate::load_hinted;
use xmlcraft_xsd::{ResolvingLoader, assemble, dom, load};

use crate::json_validation::load_schema_from_text;

/// A function that gives the problems of a document.
pub type Check<'r> = Box<dyn FnMut(&str) -> Vec<Diagnostic> + 'r>;

/// Which kind of grammar a text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Xsd,
    Dtd,
    JsonSchema,
    /// A document that names the grammar, by a DOCTYPE, a schema location or its namespace.
    Named,
}

/// A grammar as text, with where it is (empty when it has no file): what its relative references are read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grammar {
    pub kind: Kind,
    pub text: String,
    pub location: String,
}

/// The name a DTD is given in the DOCTYPE that is put before a sample to check it.
const SAMPLE_DTD: &str = "sample.dtd";

/// The DTD of the text is served first, then what it refers to is read.
struct Given<'a> {
    text: Option<&'a str>,
    location: &'a str,
    files: ResolvingSubsetLoader<'a>,
}

impl SubsetLoader for Given<'_> {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        match self.text.take() {
            Some(text) => Ok(Loaded { text: text.to_owned(), location: self.location.to_owned() }),
            None => self.files.load(request),
        }
    }
}

/// Where a DOCTYPE may go: after the XML declaration, when there is one.
fn prolog_end(text: &str) -> usize {
    let start = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let declared = text.get(start..).is_some_and(|t| t.starts_with("<?xml") && t.get(5..).is_some_and(|r| r.starts_with([' ', '\t', '\r', '\n'])));
    match text.find("?>") {
        Some(end) if declared => end + 2,
        _ => start,
    }
}

/// The problems of `text` with `declaration`, a DOCTYPE, put before its root element: `dtd` is read where the DOCTYPE first
/// asks for something, when it is given, and the files it names after that.
fn with_doctype(text: &str, declaration: &str, dtd: Option<&str>, location: &str, resolver: &Resolver) -> Vec<Diagnostic> {
    let at = prolog_end(text);
    let (Some(before), Some(after)) = (text.get(..at), text.get(at..)) else { return Vec::new() };
    let typed = format!("{before}{declaration}{after}");
    let mut subsets = Given { text: dtd, location, files: ResolvingSubsetLoader::new(resolver) };
    let mut schemas = ResolvingLoader::new(resolver);
    let checked = crate::validation::validate(&typed, 0, location, &mut subsets, &mut schemas);
    // Back to the places of the text that was given.
    let back = |place: usize| if place <= at { place } else { place.saturating_sub(declaration.len()).max(at) };
    checked
        .in_document()
        .map(|d| {
            let mut d = d.clone();
            d.span = back(d.span.start)..back(d.span.end);
            d
        })
        .collect()
}

/// A check against the XML Schema in `documents`, or why it cannot be used.
fn schema_check<'r>(assembly: xmlcraft_xsd::Assembly, problems: impl Iterator<Item = String>) -> Result<Check<'r>, String> {
    let mut problems = problems;
    if let Some(problem) = problems.next() {
        return Err(problem);
    }
    Ok(Box::new(move |text: &str| {
        let parsed = parse(text);
        let mut found = parsed.diagnostics().to_vec();
        found.extend(xmlcraft_validate::validate_against_schema(&parsed.syntax(), &assembly.schema));
        found
    }))
}

impl Grammar {
    /// A function that gives the problems of a document held against this grammar, or why the grammar cannot be used.
    pub fn checker<'r>(&'r self, resolver: &'r Resolver) -> Result<Check<'r>, String> {
        match self.kind {
            Kind::Xsd => {
                let mut loader = ResolvingLoader::new(resolver);
                let documents = load(&self.text, &self.location, &mut loader);
                crate::validation::install_schema_xpath();
                let assembly = assemble(&documents);
                let broken: Vec<String> = documents
                    .diagnostics
                    .iter()
                    .chain(&assembly.diagnostics)
                    .filter(|d| d.diagnostic.severity() == Severity::Error)
                    .map(|d| d.diagnostic.message())
                    .collect();
                schema_check(assembly, broken.into_iter())
            }
            Kind::Dtd => Ok(Box::new(move |text: &str| {
                let tree = dom::build(&parse(text).syntax());
                let Some(root) = tree.root().and_then(|r| tree.elements.get(r)) else { return parse(text).diagnostics().to_vec() };
                let declaration = format!("<!DOCTYPE {} SYSTEM \"{SAMPLE_DTD}\">", root.qname);
                with_doctype(text, &declaration, Some(&self.text), &self.location, resolver)
            })),
            Kind::Named => {
                let parsed = parse(&self.text);
                let syntax = parsed.syntax();
                if let Some(doctype) = doctype_parts(&syntax).filter(|p| p.system.is_some() || p.public.is_some() || p.subset.is_some()) {
                    let Some(declaration) = self.text.get(doctype.range) else { return Err("the DOCTYPE cannot be read".to_owned()) };
                    return Ok(Box::new(move |text: &str| with_doctype(text, declaration, None, &self.location, resolver)));
                }
                let hints = crate::generate::hints_of(&self.text, &syntax);
                if hints.is_empty() {
                    return Err("the document names no grammar".to_owned());
                }
                crate::validation::install_schema_xpath();
                let mut loader = ResolvingLoader::new(resolver);
                let loaded = load_hinted(hints, &self.location, &mut loader).map_err(|miss| miss.why)?;
                let broken: Vec<String> =
                    loaded.problems.iter().filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message()).collect();
                schema_check(loaded.assembly, broken.into_iter())
            }
            Kind::JsonSchema => {
                let set: SchemaSet = load_schema_from_text(&self.text, &self.location, resolver)?;
                Ok(Box::new(move |text: &str| {
                    let read = xmlcraft_json_syntax::parse(text, &JsonOptions { dialect: Dialect::Json5, ..JsonOptions::default() });
                    let broken = read.diagnostics.iter().any(|d| d.severity() == xmlcraft_json_syntax::Severity::Error);
                    let Some(value) = read.root.filter(|_| !broken) else {
                        return vec![Diagnostic::new(Code::JsonSchemaViolation, 0..0, vec!["the text is no JSON".to_owned()])];
                    };
                    set.validate(&value)
                        .violations
                        .into_iter()
                        .map(|v| {
                            let at = value.span_of_pointer(&v.instance).unwrap_or_else(|| value.span.clone());
                            Diagnostic::new(Code::JsonSchemaViolation, at, vec![format!("{} ({})", v.message, v.keyword)])
                        })
                        .collect()
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use xmlcraft_resolve::{Environment, FileAccess, FixedClock, Policy};

    use super::*;
    use crate::validation::OpenDocuments;

    struct NoFiles;

    impl FileAccess for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("{path}: no such file"))
        }
    }

    fn resolver() -> Resolver {
        let buffers = Arc::new(OpenDocuments::new(Vec::new()));
        let env = Environment { buffers, files: Arc::new(NoFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
    }

    fn checked(kind: Kind, grammar: &str, text: &str) -> Vec<String> {
        let resolver = resolver();
        let grammar = Grammar { kind, text: grammar.to_owned(), location: String::new() };
        let mut check = grammar.checker(&resolver).expect("usable");
        check(text).iter().filter(|d| d.severity() == Severity::Error).map(|d| text.get(d.span.clone()).unwrap_or_default().to_owned()).collect()
    }

    #[test]
    fn a_document_is_held_against_a_grammar_it_does_not_name() {
        let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"n\" type=\"xs:int\"/></xs:schema>";
        assert_eq!(checked(Kind::Xsd, xsd, "<n>1</n>"), Vec::<String>::new());
        assert_eq!(checked(Kind::Xsd, xsd, "<n>x</n>").len(), 1);
        let dtd = "<!ELEMENT a (b)><!ELEMENT b EMPTY><!ATTLIST b k (x|y) #REQUIRED>";
        assert_eq!(checked(Kind::Dtd, dtd, "<?xml version=\"1.0\"?>\n<a><b k=\"x\"/></a>"), Vec::<String>::new());
        let wrong = checked(Kind::Dtd, dtd, "<?xml version=\"1.0\"?>\n<a><b k=\"z\"/></a>");
        assert!(wrong.len() == 1 && wrong[0].contains('z'), "the place is in the text as given: {wrong:?}");
        let schema = r#"{"type": "object", "properties": {"n": {"type": "integer"}}}"#;
        assert_eq!(checked(Kind::JsonSchema, schema, r#"{"n": 1}"#), Vec::<String>::new());
        // As in the editor, a problem of a member is shown at its name.
        assert_eq!(checked(Kind::JsonSchema, schema, r#"{"n": "x"}"#), ["\"n\""]);
        assert_eq!(checked(Kind::JsonSchema, schema, "{").len(), 1);
        let broken = Grammar { kind: Kind::Xsd, text: "<a".to_owned(), location: String::new() };
        assert!(broken.checker(&resolver()).is_err());
    }

    #[test]
    fn a_sample_is_held_against_what_the_document_it_was_made_for_names() {
        let instance = "<?xml version=\"1.0\"?>\n<!DOCTYPE a [<!ELEMENT a (#PCDATA)><!ATTLIST a k (x|y) #REQUIRED>]>\n<a k=\"x\">t</a>";
        assert_eq!(checked(Kind::Named, instance, "<a k=\"y\">u</a>"), Vec::<String>::new());
        let wrong = checked(Kind::Named, instance, "<a k=\"z\">u</a>");
        assert!(wrong.len() == 1 && wrong[0].contains('z'), "{wrong:?}");
        let nothing = Grammar { kind: Kind::Named, text: "<a/>".to_owned(), location: String::new() };
        assert!(nothing.checker(&resolver()).is_err());
    }
}
