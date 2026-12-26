//! `json_validate`: a JSON document checked against a JSON Schema (drafts 04 to 2020-12). The schema is a file (`schema`), text
//! (`schema_text`) or the file the document's own `$schema` names; the documents it refers to are files read through the root
//! confinement (relative to the schema). A schema of a draft and an OpenAPI description are checked against the bundled schema for
//! that when no schema is given. Nothing is downloaded.

use serde_json::{Value, json};
use xmlcraft_engine::language::Language;
use xmlcraft_json::{Draft, Loader, SchemaSet};
use xmlcraft_json_syntax::{Data, Dialect, Options, Severity, parse};
use xmlcraft_platform::file_uri;
use xmlcraft_text::Buffer;

use crate::documents::{Source, analysis_of, fail, json_result, language_source_properties, position_json, severity_name, source, text_arg};
use crate::file_access::Confinement;
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most violations one call lists.
const MAX_LISTED: usize = 500;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "json_validate",
        title: "Validate against a JSON Schema",
        description: "Check a JSON, YAML or BSON document (an open document `id`, a file `path`, or `text` with `language` json, jsonc, json5, jsonl, yaml or bson; a BSON document is checked as the values its Extended JSON stands for: `{\"$numberInt\": \"5\"}` is 5, an `$oid` or `$date` is a string) against a JSON Schema: drafts 04, 06, 07, \
                      2019-09 and 2020-12, the draft taken from the schema's `$schema` (else `draft`, else 2020-12). The schema is a file (`schema`), text (`schema_text`), or, when \
                      neither is given, the file the document's own `$schema` (or a YAML document's `# yaml-language-server: $schema=` comment) names (a relative path or a file: URI). Without them, a document whose `$schema` names a draft is a \
                      schema and is checked against that draft's bundled meta-schema, and an OpenAPI description against the schema of its version. Schemas it refers to with `$ref` are read as files, relative \
                      to the schema; nothing is downloaded. Returns whether it is valid and the violations, each with the place in the instance (a JSON Pointer and a position in \
                      the text), the keyword that was not met and a message; syntax errors of the document are listed too (`syntax_errors`), and `warnings` such as a name used twice in an object (the last one is the value checked, as JSON readers in common use keep it).",
        input_schema: {
            let mut properties = language_source_properties();
            if let Some(map) = properties.as_object_mut() {
                map.insert(
                    "schema".into(),
                    json!({ "type": "string", "description": "A schema file (relative paths from the folder of the document)" }),
                );
                map.insert("schema_text".into(), json!({ "type": "string", "description": "The schema itself, instead of a file" }));
                map.insert(
                    "draft".into(),
                    json!({ "type": "string", "enum": ["04", "06", "07", "2019-09", "2020-12"], "description": "The draft when the schema has no `$schema` (default 2020-12)" }),
                );
            }
            json!({ "type": "object", "properties": properties, "additionalProperties": false })
        },
        read_only: true,
        destructive: false,
        handler: json_validate,
    }]
}

/// Schemas as files: a `file:` URI or a path, through the root confinement.
struct ConfinedSchemas<'a> {
    confinement: &'a Confinement,
}

impl Loader for ConfinedSchemas<'_> {
    fn load(&self, uri: &str) -> Option<String> {
        let path = if uri.contains("://") || uri.starts_with("file:") { file_uri::path_of(uri)? } else { uri.to_owned() };
        let real = self.confinement.resolve_read(&path).ok()?;
        let loaded = xmlcraft_platform::files::read_file(&real).ok()?;
        Some(String::from_utf8_lossy(&loaded.bytes).into_owned())
    }
}

fn json_validate(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let mut source = source(a, args)?;
    if source.language.is_xml() && args.get("language").is_none() {
        source.language = Language::Json(xmlcraft_engine::language::JsonFlavor::Json);
    }
    let language = source.language;
    let Some(instances) = xmlcraft_engine::json_validation::instance_values(&source.text, language) else {
        return fail(
            "json_validate reads JSON, YAML and BSON: give language json, jsonc, json5, jsonl, yaml or bson for text, or a document with such a name",
        );
    };
    let instance_buffer = Buffer::from_text(&source.text);
    let diagnostics = analysis_of(&source)?.diagnostics;
    let listed_of = |severity: Severity| -> Vec<Value> {
        diagnostics
            .iter()
            .filter(|d| d.severity() == severity)
            .take(MAX_LISTED)
            .map(|d| {
                let (line, column) = position_json(&instance_buffer, d.span.start.min(instance_buffer.len()));
                json!({ "severity": severity_name(d.severity()), "code": d.code.key(), "message": d.message(), "line": line, "column": column })
            })
            .collect()
    };
    let (syntax_errors, mut warnings) = (listed_of(Severity::Error), listed_of(Severity::Warning));

    let named =
        instances.first().and_then(|root| root.get("$schema")).and_then(|v| if let Data::String(s) = &v.data { Some(s.clone()) } else { None });
    // With no schema given, a document that says what it is (a schema of a draft, an OpenAPI description) is checked against the
    // bundled schema for that, as the window checks it.
    let by_what_it_is = (text_arg(args, "schema").is_none()
        && text_arg(args, "schema_text").is_none()
        && named.as_deref().is_none_or(|name| Draft::from_uri(name).is_some()))
    .then(|| xmlcraft_engine::json_validation::schema_reference(&source.text, language))
    .flatten();
    let set = match by_what_it_is {
        Some(reference) => {
            let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let resolver = crate::validate::local_schema_resolver(a);
            xmlcraft_engine::json_validation::load_schema_set(&reference, &location, &resolver).map_err(ToolError::Failed)?
        }
        None => given_schema(a, args, &source, named.as_deref())?,
    };

    let mut listed: Vec<Value> = Vec::new();
    let (mut count, mut truncated, mut valid) = (0usize, false, syntax_errors.is_empty());
    for root in &instances {
        let outcome = set.validate(root);
        truncated |= outcome.truncated;
        valid &= outcome.is_valid();
        for v in outcome.violations {
            count += 1;
            if listed.len() >= MAX_LISTED {
                truncated = true;
                continue;
            }
            let span = root.span_of_pointer(&v.instance).unwrap_or(root.span.clone());
            let (start, end) = (span.start, span.end);
            let (line, column) = position_json(&instance_buffer, start.min(instance_buffer.len()));
            let (end_line, end_column) = position_json(&instance_buffer, end.min(instance_buffer.len()));
            listed.push(json!({
                "instance_pointer": v.instance, "schema_pointer": v.schema, "keyword": v.keyword, "message": v.message,
                "line": line, "column": column, "end_line": end_line, "end_column": end_column, "start": start, "end": end,
            }));
        }
        for v in outcome.warnings.into_iter().take(MAX_LISTED.saturating_sub(warnings.len())) {
            let span = root.span_of_pointer(&v.instance).unwrap_or(root.span.clone());
            let (line, column) = position_json(&instance_buffer, span.start.min(instance_buffer.len()));
            warnings.push(json!({
                "severity": "warning", "code": "json-schema.format", "message": v.message,
                "instance_pointer": v.instance, "schema_pointer": v.schema, "line": line, "column": column,
            }));
        }
    }
    json_result(json!({
        "valid": valid,
        "draft": set.draft().name(),
        "violation_count": count,
        "violations": listed,
        "truncated": truncated,
        "syntax_errors": syntax_errors,
        "warnings": warnings,
        "schema_problems": set.problems.iter().map(|p| json!({ "document": p.document, "pointer": p.pointer, "message": p.message })).collect::<Vec<_>>(),
        "lossy": source.lossy,
    }))
}

/// The schema of the arguments (`schema_text`, or the file `schema`), else the file the document's `$schema` names (`named`).
fn given_schema(a: &Automation, args: &Value, source: &Source, named: Option<&str>) -> Result<SchemaSet> {
    let confinement = &a.confinement;
    let (schema_text, schema_location): (String, String) = if let Some(text) = text_arg(args, "schema_text") {
        (text.to_owned(), String::new())
    } else {
        let wanted = match (text_arg(args, "schema"), named) {
            (Some(path), _) => path.to_owned(),
            (None, Some(name)) if Draft::from_uri(name).is_none() => name.to_owned(),
            _ => return fail("no schema: give `schema` (a file) or `schema_text`, or let the document's `$schema` name a file"),
        };
        let relative_to = source.path.as_deref().and_then(|p| p.parent());
        let location = if wanted.starts_with("file:") {
            file_uri::path_of(&wanted).unwrap_or(wanted)
        } else if std::path::Path::new(&wanted).is_absolute() || relative_to.is_none() {
            wanted
        } else {
            relative_to.map(|d| d.join(&wanted).to_string_lossy().into_owned()).unwrap_or(wanted)
        };
        let real = confinement.resolve_read(&location)?;
        let loaded = xmlcraft_platform::files::read_file(&real).map_err(|e| ToolError::Failed(format!("{}: {e}", real.display())))?;
        (String::from_utf8_lossy(&loaded.bytes).into_owned(), real.to_string_lossy().into_owned())
    };
    let schema_read = parse(&schema_text, &Options { dialect: Dialect::Jsonc, ..Options::default() });
    if let Some(problem) = schema_read.diagnostics.iter().find(|d| d.severity() == Severity::Error) {
        let (line, column) = position_json(&Buffer::from_text(&schema_text), problem.span.start.min(schema_text.len()));
        return fail(format!("the schema is not valid JSON (line {line}, column {column}: {})", problem.message()));
    }
    let Some(schema_root) = schema_read.root else { return fail("the schema is empty") };
    let default_draft = match text_arg(args, "draft") {
        Some(name) => {
            Draft::from_name(name).ok_or_else(|| ToolError::InvalidArgs(format!("draft is 04, 06, 07, 2019-09 or 2020-12, not {name:?}")))?
        }
        None => Draft::D2020_12,
    };
    let base = if schema_location.is_empty() { String::new() } else { file_uri::uri_of(&schema_location) };
    Ok(SchemaSet::new(schema_root, &base, default_draft, &ConfinedSchemas { confinement }))
}
