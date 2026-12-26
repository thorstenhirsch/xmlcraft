//! A grammar written in the other grammar language: a DTD as an XML Schema, an XML Schema as a DTD.
//!
//! The grammar is read as validation reads it (the files it includes or refers to are found by the resolver), the translation is
//! `xmlcraft_infer::translate`'s, and what it wrote is read back: a problem in it is one more note, not a surprise later.

use xmlcraft_dtd::{Dtd, ResolvingSubsetLoader, compile, parse_dtd_file, parse_external_subset};
use xmlcraft_infer::translate::{Translated, dtd_to_xsd, xsd_to_dtd};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::Severity;
use xmlcraft_xsd::{ResolvingLoader, assemble, load};

pub use crate::generate::GrammarKind;

/// The most bytes of a grammar that is translated.
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The most problems of the grammar or of the result that are named.
const MAX_REPORTED: usize = 3;

/// What a grammar written in `from` is translated to.
pub fn translated_to(from: GrammarKind) -> GrammarKind {
    match from {
        GrammarKind::Dtd => GrammarKind::Xsd,
        GrammarKind::Xsd => GrammarKind::Dtd,
    }
}

fn refused(what: &str, errors: &[String]) -> String {
    let named = errors.iter().take(MAX_REPORTED).cloned().collect::<Vec<_>>().join(" ");
    format!("{what} has errors, so it is not translated: {named}")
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

/// The grammar `text` (at `location`, when it is a file), written in `from`, in the other language.
pub fn convert_grammar(text: &str, location: &str, from: GrammarKind, resolver: &Resolver) -> Result<Translated, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("grammars of more than {} MB are not translated", MAX_BYTES / (1024 * 1024)));
    }
    crate::validation::install_schema_xpath();
    match from {
        GrammarKind::Dtd => {
            let mut done = dtd_to_xsd(&read_dtd(text, location, resolver)?, None);
            let documents = load(&done.text, "", &mut ResolvingLoader::new(resolver));
            let assembly = assemble(&documents);
            let problems = documents.diagnostics.iter().chain(&assembly.diagnostics);
            let problems = problems.filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message());
            done.notes.extend(problems.take(MAX_REPORTED).map(|p| format!("To be fixed by hand in the result: {p}")));
            Ok(done)
        }
        GrammarKind::Xsd => {
            let documents = load(text, location, &mut ResolvingLoader::new(resolver));
            let assembly = assemble(&documents);
            let errors: Vec<String> = documents
                .diagnostics
                .iter()
                .chain(&assembly.diagnostics)
                .filter(|d| d.diagnostic.severity() == Severity::Error)
                .map(|d| d.diagnostic.message())
                .collect();
            if !errors.is_empty() {
                return Err(refused("the schema", &errors));
            }
            let mut done = xsd_to_dtd(&assembly.schema);
            if !done.text.contains("<!ELEMENT") {
                return Err("the schema declares no global element".to_owned());
            }
            let read = parse_external_subset(&done.text);
            let compiled = compile(&read.dtd, None);
            let problems = read.diagnostics.iter().chain(&compiled.diagnostics);
            let problems = problems.filter(|d| d.diagnostic.severity() == Severity::Error).map(|d| d.diagnostic.message());
            done.notes.extend(problems.take(MAX_REPORTED).map(|p| format!("To be fixed by hand in the result: {p}")));
            Ok(done)
        }
    }
}
