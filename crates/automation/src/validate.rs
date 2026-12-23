//! `xml_validate`: a document checked against the DTD it names, or against an XML Schema (given, or named by `xsi:schemaLocation` /
//! `xsi:noNamespaceSchemaLocation` in a document that has no DOCTYPE), and against the RELAX NG schemas its `xml-model` instructions
//! name (or one given). The external parts of a DTD and the schema documents are files
//! read through the root confinement (a relative identifier is taken from the folder of the document, a `file:` URI is a path), and
//! the schemas that ship with the app; nothing is downloaded.

use std::sync::Arc;

use serde_json::{Value, json};
use xmlcraft_dtd::DtdDiagnostic;
use xmlcraft_engine::language::Language;
use xmlcraft_engine::relaxng::{self, Checked};
use xmlcraft_engine::validation::{ResolverFactory, ValidationOptions};
use xmlcraft_relaxng::Syntax;
use xmlcraft_resolve::{Buffers, FileAccess, Resolver, normalized};
use xmlcraft_syntax::{Code, Diagnostic, Severity, SyntaxKind, SyntaxNode, parse};
use xmlcraft_text::Buffer;
use xmlcraft_validate::{Declaration, SchemaOutcome, check, check_against_schema_with, schema_hints};
use xmlcraft_xsd::ResolvingLoader;

use crate::documents::{fail, json_result, position_json, severity_name, source, source_properties};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result};

/// The most problems one call lists.
pub(crate) const MAX_PROBLEMS: usize = 500;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "xml_validate",
            title: "Validate against a DTD, an XML Schema or RELAX NG",
            description: "Check a document (an open document `id`, a file `path`, or `text`) for well-formedness and, when it is well-formed, validity. With `schema` (a path of a \
                      schema document, relative paths from the folder of the document) or, in a document with no DOCTYPE, the schema its root element names with \
                      `xsi:schemaLocation` / `xsi:noNamespaceSchemaLocation`, it is validated against that XML Schema (by the version `xsd_version` says: `auto`, the default, reads a schema as XSD 1.1 only when its `vc:minVersion` asks for it, \
                      and as 1.0 otherwise; what XSD 1.1 adds and is not supported yet is reported, and a document is then not reported valid) (an electronic invoice in UBL 2.1 that names none is checked against the UBL schema that ships with the app; the schema documents it includes and imports \
                      are found as files, in the open documents, or among the schemas that ship with the app); otherwise against the DTD its DOCTYPE declares: the internal \
                      subset and the external subset and parameter entities that are files. Nothing is downloaded. A document with neither has nothing to be valid against. \
                      A document larger than 32 MiB is validated as it is read, not held (`streamed` is then true; a file named by `path` is read in pieces and may be larger than what can be opened): against the DTD or the XML Schema as above, with memory that does not grow with the document. What cannot be checked that way (an XSD 1.1 assertion or alternative over more than is kept, a limit that was reached, Schematron rules, a RELAX NG schema, XBRL consistency) is reported as an error, never passed over, and only the first problems are listed (`errors` counts all). \
                      A RELAX NG schema is applied too when an `<?xml-model?>` instruction before the root element names one (`schematypens` of RELAX NG, the \
                      `type` `application/relax-ng-compact-syntax`, or an `href` ending in `.rng` or `.rnc`), or when `schema` ends in `.rng` or `.rnc` (the XML or \
                      the compact syntax; it is then the only check); its problems say what was expected. A document that is itself a RELAX NG schema is also checked \
                      as one, and a `.rnc` file is only checked as a schema. When a RELAX NG schema applies, `schemas` lists what was read. \
                      Returns the counts and the problems with their position and message; `kind` says whether a problem is about well-formedness, validity or the schema \
                      (`schema_errors` counts those), and `file` names the external text a problem is in; `schemas` lists the schema documents that were read. A validity problem of a rule that is declared somewhere has a \
                      `declaration` with the `file` (null for the document itself, whose internal DTD subset declares it), `line` and `column` of the element, attribute, type, facet or \
                      DTD declaration; there is none where that is not known.",
            input_schema: json!({
                "type": "object",
                "properties": validate_properties(),
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: xml_validate,
        },
        ToolDef {
            name: "schema_check",
            title: "Check that an XML Schema or RELAX NG schema is itself valid",
            description: "Check an XML Schema document (an open document `id`, a file `path`, or `text`) as a schema itself: that it is well-formed, \
                          that the documents it includes or imports can be read, and that its components assemble (a type or a group it names is \
                          defined, a derivation is allowed, and so on). Relative locations are taken from the folder of the schema, and the documents \
                          it names are found among the open documents, the schemas that ship with the app, the catalogs and files through the root \
                          confinement; nothing is downloaded unless the session works online. A schema that is not well-formed is not assembled: \
                          its syntax problems are returned (`kind` well-formedness). A RELAX NG schema (a `.rnc` file, or XML whose root is in the RELAX NG \
                          namespace) is checked against the RELAX NG specification and its restrictions, with what it includes. `xsd_version` (`auto`, `1.0` or `1.1`) is the version of XML Schema it is read by. Returns `valid`, the counts, and the problems with their position and the file they are in.",
            input_schema: json!({
                "type": "object",
                "properties": schema_check_properties(),
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: schema_check,
        },
    ]
}

fn validate_properties() -> Value {
    let mut properties = schema_check_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "schema".into(),
            json!({ "type": "string", "description": "A schema document to validate against (XML Schema, or RELAX NG when it ends in .rng or .rnc), instead of the DTD or the schema the document names" }),
        );
    }
    properties
}

fn schema_check_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "language".into(),
            json!({
                "type": "string",
                "enum": ["xml", "rnc"],
                "description": "What `text` is written in: `rnc` for a RELAX NG schema in the compact syntax (default xml; an open document or a file is read by its name)",
            }),
        );
        map.insert(
            "xsd_version".into(),
            json!({
                "type": "string",
                "enum": ["auto", "1.0", "1.1"],
                "description": "The version of XML Schema the schema is read by: `auto` (the default) is 1.1 when the schema's `vc:minVersion` asks for more than 1.0, else 1.0",
            }),
        );
    }
    properties
}

/// The `xsd_version` of a call: `auto` when it is not given.
fn validation_options(args: &Value) -> Result<ValidationOptions> {
    match args.get("xsd_version") {
        None | Some(Value::Null) => Ok(ValidationOptions::default()),
        Some(Value::String(name)) => match ValidationOptions::with_xsd_version_named(name) {
            Some(options) => Ok(options),
            None => fail(format!("xsd_version '{name}' is not one of auto, 1.0 and 1.1")),
        },
        Some(_) => fail("xsd_version must be a string: auto, 1.0 or 1.1"),
    }
}

/// The files a schema may be read from: the ones the root confinement lets through.
struct ConfinedFiles {
    confinement: crate::file_access::Confinement,
}

impl FileAccess for ConfinedFiles {
    fn read(&self, path: &str) -> std::result::Result<Vec<u8>, String> {
        let real = self.confinement.resolve_read(path).map_err(|e| e.to_string())?;
        xmlcraft_platform::files::read_file(&real).map(|loaded| loaded.bytes).map_err(|e| format!("{}: {e}", real.display()))
    }

    /// The real path the confinement lets through (links followed, the case the system has for it), so that a file asked for under two
    /// names is one document; as it is spelled when the confinement does not let it through.
    fn identity(&self, path: &str) -> String {
        match self.confinement.resolve_read(path) {
            Ok(real) => normalized(&real.to_string_lossy()),
            Err(_) => normalized(path),
        }
    }
}

/// The documents that are open, by their paths: a schema that is being edited is validated against as it is.
struct OpenDocuments {
    open: Vec<(String, Arc<str>)>,
    /// An open document is kept under the path the confinement resolved, so a location is resolved the same way to find it.
    confinement: crate::file_access::Confinement,
}

impl Buffers for OpenDocuments {
    fn text(&self, location: &str) -> Option<Arc<str>> {
        // One place has several spellings (the verbatim `\\?\C:\…` of a Windows path from the system, `C:/…` once a reference was joined to
        // it); the confinement gives the real path, which is how an open document is kept.
        let find = |wanted: &str| {
            let wanted = normalized(wanted);
            self.open.iter().find(|(l, _)| normalized(l) == wanted).map(|(_, t)| t.clone())
        };
        find(location).or_else(|| find(&self.confinement.resolve_read(location).ok()?.to_string_lossy()))
    }
}

fn schema_check(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let options = validation_options(args)?;
    let source = source(a, args)?;
    if source.text.len() > xmlcraft_engine::analysis::MAX_ANALYSED_BYTES {
        return fail("the text is too large to analyse");
    }
    if let Some(syntax) = relaxng_syntax(&source) {
        return check_relaxng_schema(a, &source, syntax);
    }
    if source.language != Language::Xml {
        return fail("schema_check reads an XML Schema or RELAX NG schema document");
    }
    let resolver = schema_resolver(a);
    let mut loader = ResolvingLoader::new(&resolver);
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let found = xmlcraft_engine::validation::check_schema_with(&source.text, 0, &location, &mut loader, &options);
    let own = Buffer::from_text(&source.text);
    let read: Vec<(String, Buffer)> = loader.read.iter().map(|(location, text)| (location.clone(), Buffer::from_text(text))).collect();
    let problems: Vec<Value> = found
        .problems
        .iter()
        .map(|problem| {
            let (file, buffer) = match &problem.file {
                None => (None, Some(&own)),
                Some(file) => (Some(file.clone()), read.iter().find(|(location, _)| location == file).map(|(_, buffer)| buffer)),
            };
            let kind = if found.verdict == xmlcraft_engine::validation::Verdict::NotWellFormed { "well-formedness" } else { "schema" };
            describe_problem(kind, &problem.diagnostic, file, buffer)
        })
        .collect();
    json_result(json!({
        "kind": "xsd",
        "well_formed": found.verdict != xmlcraft_engine::validation::Verdict::NotWellFormed,
        "valid": found.verdict == xmlcraft_engine::validation::Verdict::Valid,
        "errors": found.error_count(),
        "warnings": found.warning_count(),
        "documents": read.iter().map(|(location, _)| location).collect::<Vec<_>>(),
        "problems": problems.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": problems.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    }))
}

fn xml_validate(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let options = validation_options(args)?;
    let schema = args.get("schema").and_then(Value::as_str);
    // A large XML file is read in pieces: all of it is never held, and it may be larger than what is opened.
    if let Some(large) = crate::validate_large::large_file(a, args)? {
        return crate::validate_large::validate(a, &large, schema, &options);
    }
    let source = source(a, args)?;
    if source.text.len() > xmlcraft_engine::analysis::MAX_ANALYSED_BYTES {
        if source.language != xmlcraft_engine::language::Language::Xml {
            return fail("the text is too large to analyse");
        }
        return crate::validate_large::validate(a, &crate::validate_large::Large::Text(source), schema, &options);
    }
    if source.language == Language::Dtd {
        if args.get("schema").is_some() {
            return fail("a DTD file is checked as a DTD, not against a schema");
        }
        return check_dtd_file(a, &source);
    }
    if source.language == Language::RelaxNgCompact {
        if args.get("schema").is_some() {
            return fail("a RELAX NG schema is checked as a schema, not against one");
        }
        return check_relaxng_schema(a, &source, Syntax::Compact);
    }
    let parsed = parse(&source.text);
    let root = parsed.syntax();
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let well_formed = !parsed.diagnostics().iter().any(|d| d.severity() == Severity::Error);
    // A RELAX NG schema given takes the place of what the document names.
    if let Some(given) = schema.filter(|s| is_relaxng_name(s)) {
        let found = well_formed.then(|| relaxng::check(&source.text, &location, &schema_resolver(a), Some(given))).flatten();
        return json_result(relaxng_only(&source, parsed.diagnostics(), found.as_ref()));
    }
    // What the document names by `xml-model` is checked along with its grammar.
    let named = (schema.is_none() && well_formed).then(|| relaxng::check_document(&source.text, &location, &schema_resolver(a))).flatten();
    let has_doctype = root.children().any(|c| c.kind() == SyntaxKind::Doctype);
    if schema.is_some() || (!has_doctype && !schema_hints(&root).is_empty()) {
        return validate_against_schema(a, &source, &root, parsed.diagnostics(), schema, &options, named.as_ref());
    }
    // An electronic invoice that names no grammar is checked against the schema that ships for its syntax (as the window does).
    if !has_doctype && let Some(implicit) = xmlcraft_engine::validation::implicit_schema(&source.text) {
        return validate_against_schema(a, &source, &root, parsed.diagnostics(), Some(&implicit), &options, named.as_ref());
    }
    if !has_doctype && named.is_some() {
        return json_result(relaxng_only(&source, parsed.diagnostics(), named.as_ref()));
    }
    // The external parts of the DTD are found the way a schema's documents are: open documents, the catalogs, the DTDs that ship with
    // the app, and files through the root confinement; nothing is downloaded.
    let resolver = schema_resolver(a);
    let mut loader = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
    let found = check(&parsed.syntax(), &source.text, parsed.diagnostics(), &location, &mut loader);
    let own = Buffer::from_text(&source.text);
    let buffers: Vec<Option<(String, Buffer)>> = found
        .sources
        .iter()
        .map(|location| loader.texts().iter().find(|(l, _)| l == location).map(|(l, text)| (l.clone(), Buffer::from_text(text))))
        .collect();
    let describe = |kind: &str, d: &DtdDiagnostic| -> Value {
        let (file, buffer) = match d.source {
            0 => (None, Some(&own)),
            n => match buffers.get(n).and_then(Option::as_ref) {
                Some((file, buffer)) => (Some(file.clone()), Some(buffer)),
                None => (found.sources.get(n).cloned(), None),
            },
        };
        let mut value = json!({
            "kind": kind,
            "severity": severity_name(d.diagnostic.severity()),
            "code": d.diagnostic.code.key(),
            "message": d.diagnostic.message(),
            "file": file,
            "start": d.diagnostic.span.start,
            "end": d.diagnostic.span.end,
        });
        if let Some(buffer) = buffer {
            let (line, column) = position_json(buffer, d.diagnostic.span.start.min(buffer.len()));
            let (end_line, end_column) = position_json(buffer, d.diagnostic.span.end.min(buffer.len()));
            value["line"] = json!(line);
            value["column"] = json!(column);
            value["end_line"] = json!(end_line);
            value["end_column"] = json!(end_column);
        }
        value
    };
    let count = |list: &[DtdDiagnostic], severity: Severity| list.iter().filter(|d| d.diagnostic.severity() == severity).count();
    let well_formed = count(&found.well_formedness, Severity::Error) == 0;
    let invalid = count(&found.validity, Severity::Error);
    let validity = found.validity.iter().zip(&found.declarations).map(|(d, at)| {
        let mut value = describe("validity", d);
        if let Some(at) = at {
            let (file, buffer) = match at.document {
                0 => (None, Some(&own)),
                n => match buffers.get(n).and_then(Option::as_ref) {
                    Some((file, buffer)) => (Some(file.clone()), Some(buffer)),
                    None => (None, None),
                },
            };
            add_declaration(&mut value, file, buffer, at);
        }
        value
    });
    let all: Vec<Value> = found.well_formedness.iter().map(|d| describe("well-formedness", d)).chain(validity).collect();
    let mut result = json!({
        "well_formed": well_formed,
        "valid": well_formed && invalid == 0,
        "validated": well_formed,
        "errors": count(&found.well_formedness, Severity::Error) + invalid,
        "warnings": count(&found.well_formedness, Severity::Warning) + count(&found.validity, Severity::Warning),
        "problems": all.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": all.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    });
    if let Some(named) = &named {
        add_relaxng(&mut result, &own, named);
    }
    json_result(result)
}

/// Whether a `schema` argument names a RELAX NG schema.
fn is_relaxng_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".rng") || lower.ends_with(".rnc")
}

/// The syntax of the RELAX NG schema `source` is, if it is one.
fn relaxng_syntax(source: &crate::documents::Source) -> Option<Syntax> {
    match source.language {
        Language::RelaxNgCompact => Some(Syntax::Compact),
        Language::Xml => relaxng::is_schema_document(&parse(&source.text).syntax()).then_some(Syntax::Xml),
        _ => None,
    }
}

/// `schema_check` (and `xml_validate` of a `.rnc` file): a RELAX NG schema checked as a schema.
fn check_relaxng_schema(a: &mut Automation, source: &crate::documents::Source, syntax: Syntax) -> Result<Vec<Content>> {
    let resolver = schema_resolver(a);
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let (found, documents) = relaxng::check_schema(&source.text, 0, &location, syntax, &resolver);
    let own = Buffer::from_text(&source.text);
    let buffers: Vec<(String, Buffer)> = documents.iter().map(|(location, text)| (location.clone(), Buffer::from_text(text))).collect();
    let well_formed = found.verdict != xmlcraft_engine::validation::Verdict::NotWellFormed;
    let problems: Vec<Value> = found
        .problems
        .iter()
        .map(|problem| {
            let (file, buffer) = match &problem.file {
                None => (None, Some(&own)),
                Some(file) => (Some(file.clone()), buffers.iter().find(|(location, _)| location == file).map(|(_, buffer)| buffer)),
            };
            describe_problem(if well_formed { "schema" } else { "well-formedness" }, &problem.diagnostic, file, buffer)
        })
        .collect();
    json_result(json!({
        "kind": "relaxng",
        "well_formed": well_formed,
        "valid": found.verdict == xmlcraft_engine::validation::Verdict::Valid,
        "errors": found.error_count(),
        "warnings": found.warning_count(),
        "documents": buffers.iter().map(|(location, _)| location).collect::<Vec<_>>(),
        "problems": problems.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": problems.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    }))
}

/// The answer of `xml_validate` when RELAX NG is the whole check. `found` is missing for a document that is not well-formed.
fn relaxng_only(source: &crate::documents::Source, syntax: &[Diagnostic], found: Option<&Checked>) -> Value {
    let own = Buffer::from_text(&source.text);
    let problems: Vec<Value> = syntax.iter().map(|d| describe_problem("well-formedness", d, None, Some(&own))).collect();
    let errors = syntax.iter().filter(|d| d.severity() == Severity::Error).count();
    let mut result = json!({
        "kind": "relaxng",
        "well_formed": errors == 0,
        "valid": errors == 0,
        "validated": found.is_some(),
        "errors": errors,
        "warnings": syntax.iter().filter(|d| d.severity() == Severity::Warning).count(),
        "problems": problems.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": problems.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    });
    if let Some(found) = found {
        add_relaxng(&mut result, &own, found);
    }
    result
}

/// Add what RELAX NG found to the answer of a validation (`own` is the document's text).
fn add_relaxng(result: &mut Value, own: &Buffer, found: &Checked) {
    let buffers: Vec<(&String, Buffer)> = found.documents.iter().map(|(location, text)| (location, Buffer::from_text(text))).collect();
    let described: Vec<Value> = found
        .problems
        .iter()
        .map(|problem| {
            let (file, buffer) = match &problem.file {
                None => (None, Some(own)),
                Some(file) => (Some(file.clone()), buffers.iter().find(|(location, _)| *location == file).map(|(_, buffer)| buffer)),
            };
            let kind = if problem.diagnostic.code == Code::RelaxNgValidity { "validity" } else { "schema" };
            describe_problem(kind, &problem.diagnostic, file, buffer)
        })
        .collect();
    let count = |severity| found.problems.iter().filter(|p| p.diagnostic.severity() == severity).count() as u64;
    let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
    let add = |value: &Value, more: u64| json!(value.as_u64().unwrap_or(0).saturating_add(more));
    result["errors"] = add(&result["errors"], errors);
    result["warnings"] = add(&result["warnings"], warnings);
    result["valid"] = json!(result["valid"] == json!(true) && errors == 0);
    let read = found.documents.iter().map(|(location, _)| json!(location));
    match result["schemas"].as_array_mut() {
        Some(schemas) => schemas.extend(read),
        None => result["schemas"] = Value::Array(read.collect()),
    }
    let mut truncated = result["truncated"] == json!(true);
    if let Some(list) = result["problems"].as_array_mut() {
        list.extend(described);
        truncated |= list.len() > MAX_PROBLEMS;
        list.truncate(MAX_PROBLEMS);
    }
    result["truncated"] = json!(truncated);
}

/// A DTD file on its own (`.dtd`, `.mod`, `.ent`), checked as the window checks it (F8): read as an external subset with the modules
/// it references, its declarations put together. Its own syntax errors are its "well-formedness" problems, as `xml_wellformed` lists
/// them; what is wrong in the modules, the validity constraints and the parts that could not be read are the others.
fn check_dtd_file(a: &mut Automation, source: &crate::documents::Source) -> Result<Vec<Content>> {
    let resolver = schema_resolver(a);
    let mut loader = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let found = xmlcraft_engine::validation::check_dtd_file(&source.text, 0, &location, &mut loader);
    let own = Buffer::from_text(&source.text);
    let syntax = xmlcraft_engine::analysis::analyze_as(source.language, &source.text, 0);
    let read: Vec<(String, Buffer)> = loader.texts().iter().map(|(location, text)| (location.clone(), Buffer::from_text(text))).collect();
    let well_formed = syntax.error_count() == 0;
    let problems: Vec<Value> = syntax
        .diagnostics
        .iter()
        .map(|d| describe_problem("well-formedness", d, None, Some(&own)))
        .chain(found.problems.iter().map(|problem| {
            let (file, buffer) = match &problem.file {
                None => (None, Some(&own)),
                Some(file) => (Some(file.clone()), read.iter().find(|(location, _)| location == file).map(|(_, buffer)| buffer)),
            };
            describe_problem("validity", &problem.diagnostic, file, buffer)
        }))
        .collect();
    json_result(json!({
        "kind": "dtd",
        "well_formed": well_formed,
        "valid": well_formed && found.verdict == xmlcraft_engine::validation::Verdict::Valid,
        "validated": well_formed,
        "errors": syntax.error_count() + found.error_count(),
        "warnings": syntax.warning_count() + found.warning_count(),
        "documents": read.iter().map(|(location, _)| location).collect::<Vec<_>>(),
        "problems": problems.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": problems.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    }))
}

/// Add to `problem` where its rule is declared (`buffer` is the text of `file`, the document itself when there is no file); nothing
/// when the text is not known or does not reach that far.
fn add_declaration(problem: &mut Value, file: Option<String>, buffer: Option<&Buffer>, at: &Declaration) {
    let Some(buffer) = buffer.filter(|b| at.range.start <= b.len()) else { return };
    let (line, column) = position_json(buffer, at.range.start);
    problem["declaration"] = json!({ "file": file, "line": line, "column": column });
}

/// One problem as the tool reports it: where it is in the text it is about (`buffer`, when that text is known) and which text.
fn describe_problem(kind: &str, diagnostic: &Diagnostic, file: Option<String>, buffer: Option<&Buffer>) -> Value {
    let mut value = json!({
        "kind": kind,
        "severity": severity_name(diagnostic.severity()),
        "code": diagnostic.code.key(),
        "message": diagnostic.message(),
        "file": file,
        "start": diagnostic.span.start,
        "end": diagnostic.span.end,
    });
    if let Some(buffer) = buffer {
        let position = |offset: usize| position_json(buffer, offset.min(buffer.len()));
        add_position(&mut value, position(diagnostic.span.start), position(diagnostic.span.end));
    }
    value
}

/// Where a problem starts and ends, as line and column.
pub(crate) fn add_position(value: &mut Value, (line, column): (usize, usize), (end_line, end_column): (usize, usize)) {
    value["line"] = json!(line);
    value["column"] = json!(column);
    value["end_line"] = json!(end_line);
    value["end_column"] = json!(end_column);
}

/// The resolver the schema documents of a call are found with: the documents that are open (as they are being edited, not as saved), the
/// schemas that ship with the app, files through the root confinement and, if the program gave the session a network that downloads, the
/// web through the cache (the root confines files, not that).
pub(crate) fn schema_resolver(a: &Automation) -> Resolver {
    let (buffers, files) = resolver_inputs(a);
    a.network().resolver_with_files(buffers, files)
}

/// [`schema_resolver`] as a factory, for a check of many files that makes one for each (the documents that are open are given to it
/// by the check): files through the root confinement, downloads as the session's network does them.
pub(crate) fn resolver_factory(a: &Automation) -> ResolverFactory {
    let network = a.network().clone();
    let files: Arc<dyn FileAccess> = Arc::new(ConfinedFiles { confinement: a.confinement.clone() });
    Arc::new(move |buffers| network.resolver_with_files(buffers, files.clone()))
}

/// [`schema_resolver`] that never downloads (the cache is still read): for what a person is shown while typing (XQuery completion,
/// hover and Go to Definition), which must not wait for the web nor reach it.
pub(crate) fn local_schema_resolver(a: &Automation) -> Resolver {
    let (buffers, files) = resolver_inputs(a);
    a.network().local_resolver_with_files(buffers, files)
}

fn resolver_inputs(a: &Automation) -> (Arc<OpenDocuments>, Arc<ConfinedFiles>) {
    let open: Vec<(String, Arc<str>)> = a
        .session()
        .documents()
        .iter()
        .filter_map(|d| d.path().map(|p| (p.to_string_lossy().into_owned(), Arc::from(d.editor().text().as_str()))))
        .collect();
    (Arc::new(OpenDocuments { open, confinement: a.confinement.clone() }), Arc::new(ConfinedFiles { confinement: a.confinement.clone() }))
}

/// The check against an XML Schema.
fn validate_against_schema(
    a: &mut Automation,
    source: &crate::documents::Source,
    root: &SyntaxNode,
    syntax: &[Diagnostic],
    schema: Option<&str>,
    options: &ValidationOptions,
    named: Option<&Checked>,
) -> Result<Vec<Content>> {
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = schema_resolver(a);
    let mut loader = ResolvingLoader::new(&resolver);
    // A schema given by a relative path is taken from the folder of the document, as the ones the document names are.
    let found = check_against_schema_with(root, syntax, &location, schema, &mut loader, options.xsd_version);
    let own = Buffer::from_text(&source.text);
    let buffers: Vec<Option<Buffer>> =
        found.sources.iter().map(|l| loader.read.iter().find(|(read, _)| read == l).map(|(_, text)| Buffer::from_text(text))).collect();
    let mut problems: Vec<Value> = Vec::new();
    problems.extend(found.well_formedness.iter().map(|d| describe_problem("well-formedness", d, None, Some(&own))));
    let declarations = found.declarations.iter().map(Option::as_ref).chain(std::iter::repeat(None));
    problems.extend(found.validity.iter().zip(declarations).map(|(d, at)| {
        let mut value = describe_problem("validity", d, None, Some(&own));
        if let Some(at) = at {
            let buffer = buffers.get(at.document).and_then(Option::as_ref);
            add_declaration(&mut value, found.sources.get(at.document).cloned(), buffer, at);
        }
        value
    }));
    problems.extend(found.schema_problems.iter().map(|p| {
        let file = found.sources.get(p.source).cloned();
        let buffer = buffers.get(p.source).and_then(Option::as_ref);
        describe_problem("schema", &p.diagnostic, file, buffer)
    }));
    let well_formed = !found.well_formedness.iter().any(|d| d.severity() == Severity::Error);
    let validated = found.outcome == SchemaOutcome::Validated;
    let invalid = found.validity.iter().filter(|d| d.severity() == Severity::Error).count();
    let note = match &found.outcome {
        SchemaOutcome::NoSchema(why) => Some(why.clone()),
        _ => None,
    };
    let mut result = json!({
        "kind": "xsd",
        "well_formed": well_formed,
        "valid": validated && invalid == 0,
        "validated": validated,
        "errors": found.well_formedness.iter().filter(|d| d.severity() == Severity::Error).count() + invalid,
        "warnings": found.well_formedness.iter().chain(&found.validity).filter(|d| d.severity() == Severity::Warning).count(),
        "schema_errors": found.schema_errors(),
        "schemas": found.sources,
        "xsd_version": found.xsd_version.map(|v| v.name()),
        "note": note,
        "problems": problems.iter().take(MAX_PROBLEMS).collect::<Vec<_>>(),
        "truncated": problems.len() > MAX_PROBLEMS,
        "lossy": source.lossy,
    });
    if let Some(named) = named {
        add_relaxng(&mut result, &own, named);
    }
    json_result(result)
}
