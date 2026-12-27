//! RELAX NG (`xmlcraft-relaxng`): the schemas a document names with `<?xml-model?>` (the W3C note "Associating Schemas with XML
//! documents"), checking a document against them, and checking a schema itself, in the XML or the compact syntax. The schema documents
//! are read through the resolver: the open documents first, then the catalogs and files.

use std::ops::Range;

use xmlcraft_relaxng::{Compiled, ResolvingLoader, compile};
pub use xmlcraft_relaxng::{NAMESPACE, Syntax, highlight};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{Code, Diagnostic, Severity, SyntaxKind, SyntaxNode, parse};

use crate::analysis::{MAX_ANALYSED_BYTES, Skipped};
use crate::validation::{MAX_PROBLEMS, Validation, ValidityProblem, Verdict, finish};

/// The `type` of an `xml-model` instruction for a schema in the compact syntax.
pub const COMPACT_TYPE: &str = "application/relax-ng-compact-syntax";

/// The most schemas of one document that are checked.
const MAX_SCHEMAS: usize = 8;

/// A RELAX NG schema that a document names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub href: String,
    /// The `type` says it is written in the compact syntax (otherwise its name says).
    pub compact: bool,
    /// The processing instruction.
    pub span: Range<usize>,
}

/// A value of a pseudo-attribute as it is meant: with the predefined and character references read.
fn unescaped(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or_default());
        rest = rest.get(at..).unwrap_or_default();
        let found = rest.get(1..).and_then(|r| r.split_once(';')).and_then(|(name, after)| {
            let c = match name {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, after))
        });
        match found {
            Some((c, after)) => {
                out.push(c);
                rest = after;
            }
            None => {
                out.push('&');
                rest = rest.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// The RELAX NG schema that one processing instruction (all of it, `<?` to `?>`) names, if it is an `xml-model` for one: it says so
/// with `schematypens` or the `type` of the compact syntax, or with neither, by a name that ends in `.rng` or `.rnc`. One in a `group`
/// is an alternative, which is not used unless the person chooses it.
fn named_by(pi: &str) -> Option<(String, bool)> {
    let body = pi.strip_prefix("<?xml-model").filter(|rest| rest.starts_with(char::is_whitespace))?;
    let body = body.strip_suffix("?>").unwrap_or(body);
    let pseudo = |name: &str| crate::schematron::pseudo(body, name).map(|v| unescaped(&v));
    if pseudo("group").is_some_and(|g| !g.is_empty()) {
        return None;
    }
    let href = pseudo("href").filter(|h| !h.trim().is_empty())?;
    let (schema_types, kind) = (pseudo("schematypens"), pseudo("type"));
    let compact = kind.as_deref() == Some(COMPACT_TYPE);
    let relaxng = match schema_types {
        Some(namespace) => namespace == NAMESPACE || compact,
        None => {
            let lower = href.to_ascii_lowercase();
            compact || kind.as_deref().is_none_or(|k| k == "application/xml") && (lower.ends_with(".rng") || lower.ends_with(".rnc"))
        }
    };
    relaxng.then_some((href, compact))
}

/// Whether a schema given by this name is a RELAX NG schema, in the XML or the compact syntax.
pub fn is_schema_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".rng") || lower.ends_with(".rnc")
}

/// The RELAX NG schemas that the processing instructions before the root element name.
pub fn named(root: &SyntaxNode, text: &str) -> Vec<Named> {
    let mut found = Vec::new();
    for node in root.children() {
        if node.kind() == SyntaxKind::Element || found.len() >= MAX_SCHEMAS {
            break;
        }
        if node.kind() != SyntaxKind::ProcessingInstruction {
            continue;
        }
        let span = usize::from(node.text_range().start())..usize::from(node.text_range().end());
        if let Some((href, compact)) = text.get(span.clone()).and_then(named_by) {
            found.push(Named { href, compact, span });
        }
    }
    found
}

/// Whether `root` is the root of a document that is a RELAX NG schema in the XML syntax.
pub fn is_schema_document(root: &SyntaxNode) -> bool {
    xmlcraft_validate::root_namespace(root).as_deref() == Some(NAMESPACE)
}

/// What checking a document against RELAX NG found.
#[derive(Debug, Default)]
pub struct Checked {
    pub problems: Vec<ValidityProblem>,
    /// The schema documents that were read, as (location, text): to say where in them a problem is.
    pub documents: Vec<(String, String)>,
}

fn problem(code: Code, span: Range<usize>, args: Vec<String>, file: Option<String>) -> ValidityProblem {
    ValidityProblem { diagnostic: Diagnostic::new(code, span, args), file, declaration: None }
}

/// What is wrong with a schema, as problems; `main` is the location of the schema that is the document being checked (its problems
/// have no file).
fn schema_problems(compiled: &Compiled, main: Option<&str>) -> Vec<ValidityProblem> {
    compiled
        .errors
        .iter()
        .map(|e| {
            let file = (main != Some(e.location.as_str())).then(|| e.location.clone());
            problem(Code::RelaxNgSchema, e.span.clone(), vec![e.message.clone()], file)
        })
        .collect()
}

/// The schema `href` of the document at `location`, compiled; or why there is none.
pub fn schema(href: &str, compact: bool, location: &str, resolver: &Resolver) -> Result<xmlcraft_relaxng::Schema, String> {
    let mut loader = ResolvingLoader::new(resolver);
    let found = loader.fetch(href, location)?;
    let syntax = if compact { Syntax::Compact } else { Syntax::of(&found.location, &found.text) };
    let compiled = compile(&found.text, &found.location, syntax, &mut loader);
    compiled.schema.ok_or_else(|| {
        let first = compiled.errors.first().map_or_else(String::new, |e| e.message.clone());
        format!("it is not a correct schema: {first}")
    })
}

/// Validate the document `text` at `location` against the RELAX NG schemas it names (or against `explicit`, a schema given instead).
/// `None` when there is none. The text is expected to be well-formed.
pub fn check(text: &str, location: &str, resolver: &Resolver, explicit: Option<&str>) -> Option<Checked> {
    let parsed = parse(text);
    let root = parsed.syntax();
    let schemas = match explicit {
        Some(href) => vec![Named { href: href.to_owned(), compact: false, span: root_name_span(&root) }],
        None => named(&root, text),
    };
    if schemas.is_empty() {
        return None;
    }
    let mut out = Checked::default();
    for schema in schemas {
        let mut loader = ResolvingLoader::new(resolver);
        let unusable = |why: String| problem(Code::RelaxNgUnavailable, schema.span.clone(), vec![schema.href.clone(), why], None);
        match loader.fetch(&schema.href, location) {
            Err(why) => out.problems.push(unusable(why)),
            Ok(found) => {
                let syntax = if schema.compact { Syntax::Compact } else { Syntax::of(&found.location, &found.text) };
                let compiled = compile(&found.text, &found.location, syntax, &mut loader);
                match &compiled.schema {
                    Some(compiled) => out
                        .problems
                        // (The kind goes with the message, for the quick fixes.)
                        .extend(
                            compiled
                                .validate(&root)
                                .into_iter()
                                .map(|p| problem(Code::RelaxNgValidity, p.span, vec![p.message, p.kind.key().to_owned()], None)),
                        ),
                    None => {
                        let first = compiled.errors.first().map_or_else(String::new, |e| e.message.clone());
                        out.problems.push(unusable(format!("it is not a correct schema: {first}")));
                        out.problems.extend(schema_problems(&compiled, None));
                    }
                }
            }
        }
        out.documents.append(&mut loader.read);
    }
    out.problems.truncate(MAX_PROBLEMS);
    Some(out)
}

/// The byte range of the name of the root element (empty at the start when there is none).
fn root_name_span(root: &SyntaxNode) -> Range<usize> {
    root.children()
        .find(|c| c.kind() == SyntaxKind::Element)
        .and_then(|e| e.children().find(|c| c.kind() == SyntaxKind::StartTag))
        .and_then(|t| t.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name))
        .map_or(0..0, |t| usize::from(t.text_range().start())..usize::from(t.text_range().end()))
}

/// What is wrong with the text of a schema in the compact syntax, as the diagnostics the analysis lists while it is typed.
pub(crate) fn syntax_diagnostics(text: &str) -> Vec<Diagnostic> {
    xmlcraft_relaxng::compact_syntax_errors(text).into_iter().map(|e| Diagnostic::new(Code::RelaxNgSchema, e.span, vec![e.message])).collect()
}

/// Check that `text`, a schema at `location` written in `syntax`, is a correct RELAX NG schema. The documents it includes are read
/// through `resolver`; the ones that were read are returned too. A schema in the XML syntax that is not well-formed is not read: its
/// syntax problems are the answer.
pub fn check_schema(text: &str, version: u64, location: &str, syntax: Syntax, resolver: &Resolver) -> (Validation, Vec<(String, String)>) {
    if text.len() > MAX_ANALYSED_BYTES {
        return (Validation::skipped(version, Skipped::TooLarge), Vec::new());
    }
    let syntax_problems: Vec<ValidityProblem> = match syntax {
        Syntax::Xml => parse(text)
            .diagnostics()
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| ValidityProblem { diagnostic: d.clone(), file: None, declaration: None })
            .collect(),
        Syntax::Compact => {
            syntax_diagnostics(text).into_iter().map(|diagnostic| ValidityProblem { diagnostic, file: None, declaration: None }).collect()
        }
    };
    if !syntax_problems.is_empty() {
        let mut checked = finish(version, syntax_problems);
        checked.verdict = Verdict::NotWellFormed;
        return (checked, Vec::new());
    }
    let mut loader = ResolvingLoader::new(resolver);
    let compiled = compile(text, location, syntax, &mut loader);
    (finish(version, schema_problems(&compiled, Some(location))), loader.read)
}

/// The problems `extra` added to those of `validation`. What says only that the document names no DTD is left out: it has a grammar.
pub(crate) fn extend(validation: Validation, version: u64, extra: Vec<ValidityProblem>) -> Validation {
    let truncated = validation.truncated;
    // What was cut off the list still counts, whatever it said.
    let unlisted = validation.found.saturating_sub(validation.problems.len());
    let cut_invalid = unlisted > 0 && validation.verdict == Verdict::Invalid;
    let mut all: Vec<ValidityProblem> = validation.problems.into_iter().filter(|p| p.diagnostic.code != Code::VcNoDtd).collect();
    all.extend(extra);
    let mut out = finish(version, all);
    out.truncated |= truncated;
    out.found = out.found.saturating_add(unlisted);
    if cut_invalid {
        out.verdict = Verdict::Invalid;
    }
    out
}

/// What RELAX NG has to say of the document `text` at `location`: the check against the schemas it names and, for a document that is
/// a schema, whether it is a correct one. `None` when neither applies. The text is expected to be well-formed.
pub fn check_document(text: &str, location: &str, resolver: &Resolver) -> Option<Checked> {
    let parsed = parse(text);
    let schema = is_schema_document(&parsed.syntax()).then(|| check_schema(text, 0, location, Syntax::Xml, resolver));
    let named = check(text, location, resolver, None);
    match schema {
        None => named,
        Some((validation, documents)) => {
            let mut out = named.unwrap_or_default();
            out.problems.extend(validation.problems);
            out.documents.extend(documents);
            Some(out)
        }
    }
}

/// [`check_document`] added to `validation`.
pub fn with_problems(validation: Validation, version: u64, text: &str, location: &str, resolver: &Resolver) -> Validation {
    match check_document(text, location, resolver) {
        Some(found) => extend(validation, version, found.problems),
        None => validation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pi: &str) -> Option<(String, bool)> {
        named_by(pi)
    }

    #[test]
    fn an_xml_model_names_a_relax_ng_schema_by_its_type_or_its_name() {
        let ng = "schematypens=\"http://relaxng.org/ns/structure/1.0\"";
        assert_eq!(names(&format!("<?xml-model href=\"a.rng\" {ng}?>")), Some(("a.rng".into(), false)));
        assert_eq!(names(&format!("<?xml-model href='a.xml' {ng} ?>")), Some(("a.xml".into(), false)), "the type says it, not the name");
        assert_eq!(names("<?xml-model type=\"application/relax-ng-compact-syntax\" href=\"s\"?>"), Some(("s".into(), true)));
        assert_eq!(names("<?xml-model href=\"a.RNC\"?>"), Some(("a.RNC".into(), false)));
        assert_eq!(names("<?xml-model href=\"a&amp;b&#x41;.rng\" type=\"application/xml\"?>"), Some(("a&bA.rng".into(), false)));
        for other in [
            "<?xml-model href=\"a.xsd\"?>",
            "<?xml-model href=\"a.rng\" schematypens=\"http://purl.oclc.org/dsdl/schematron\"?>",
            "<?xml-model href=\"a.rng\" type=\"text/plain\"?>",
            "<?xml-model href=\"a.rng\" group=\"strict\"?>",
            "<?xml-model href=\"\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>",
            "<?xml-model?>",
            "<?xml-modelhref=\"a.rng\"?>",
            "<?xml-stylesheet href=\"a.rng\"?>",
        ] {
            assert_eq!(names(other), None, "{other}");
        }
    }

    #[test]
    fn a_verdict_reached_from_problems_that_are_not_listed_stands() {
        // The errors of this one were all cut off the list.
        let cut = Validation {
            version: 1,
            verdict: Verdict::Invalid,
            problems: Vec::new(),
            truncated: true,
            found: 5,
            invoice: None,
            consulted: Vec::new(),
        };
        let out = extend(cut, 1, Vec::new());
        assert_eq!((out.verdict, out.found, out.truncated), (Verdict::Invalid, 5, true));
    }

    #[test]
    fn only_instructions_before_the_root_count() {
        let text = "<?xml-model href=\"a.rnc\"?>\n<r><?xml-model href=\"b.rnc\"?></r>";
        let parsed = parse(text);
        let found = named(&parsed.syntax(), text);
        assert_eq!(found.len(), 1);
        assert_eq!(text.get(found[0].span.clone()), Some("<?xml-model href=\"a.rnc\"?>"));
    }
}
