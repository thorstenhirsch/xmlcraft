//! `schema_convert`: a grammar written in another grammar language (DTD, XML Schema, JSON Schema).
//!
//! The source is an open document, a file (through the root confinement) or text; the files it includes or refers to are read as
//! validation reads them. Nothing is written: the text of the result is returned for the caller to open (`doc_new`) or save.

use serde_json::{Value, json};
use xmlcraft_engine::generate::{GrammarKind, grammar_kind, is_instance};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schema_convert::{SchemaLanguage, convert_grammar, is_json_schema, targets};

use crate::documents::{fail, json_result, source, source_properties};
use crate::tools::ToolDef;
use crate::validate::schema_resolver;
use crate::{Automation, Content, Result, ToolError};

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "from".into(),
            json!({ "type": "string", "enum": ["xsd", "dtd", "json-schema"], "description": "What the source is written in; detected when not given" }),
        );
        map.insert(
            "to".into(),
            json!({ "type": "string", "enum": ["dtd", "xsd", "json-schema"], "description": "The language of the result: a DTD and a JSON Schema are written as an XML Schema, an XML Schema as a DTD (the default) or a JSON Schema" }),
        );
    }
    vec![ToolDef {
        name: "schema_convert",
        title: "Convert between DTD, XML Schema and JSON Schema",
        description: "Write a DTD as an XML Schema, an XML Schema as a DTD or a JSON Schema, or a JSON Schema as an XML Schema. Give an open document \
                      (`id`), a file (`path`) or `text`. The files the grammar includes or refers to are read as validation reads them; a grammar with \
                      errors is refused. A JSON Schema written from an XML Schema, and an XML Schema written from a JSON Schema, fit what data_convert \
                      writes from the documents (`guess_types` on, from XML). Returns `from`, `to`, `text` and `notes`: what the other language cannot \
                      say. Nothing is written to disk.",
        input_schema: json!({ "type": "object", "properties": properties, "additionalProperties": false }),
        read_only: true,
        destructive: false,
        handler: schema_convert,
    }]
}

/// The language the argument `key` names, when it is given.
fn language(args: &Value, key: &str) -> Result<Option<SchemaLanguage>> {
    match args.get(key).and_then(Value::as_str) {
        None => Ok(None),
        Some(name) => {
            SchemaLanguage::parse(name).map(Some).ok_or_else(|| ToolError::InvalidArgs(format!("{key} is xsd, dtd or json-schema, not {name:?}")))
        }
    }
}

fn schema_convert(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let grammar = source(a, args)?;
    let from = match language(args, "from")? {
        Some(from) => from,
        None if grammar.language == Language::Dtd => SchemaLanguage::Dtd,
        None if matches!(grammar.language, Language::Json(_)) || grammar.text.trim_start().starts_with('{') => {
            if !is_json_schema(&grammar.text) {
                return fail("this is JSON data, not a JSON Schema (give from: \"json-schema\" if it is one)".to_owned());
            }
            SchemaLanguage::JsonSchema
        }
        None if is_instance(&grammar.text) => {
            return fail("this is a document, not a grammar: give an XML Schema, a DTD or a JSON Schema".to_owned());
        }
        None => match grammar_kind(&grammar.text) {
            GrammarKind::Xsd => SchemaLanguage::Xsd,
            GrammarKind::Dtd => SchemaLanguage::Dtd,
        },
    };
    let to = language(args, "to")?.or_else(|| targets(from).first().copied()).unwrap_or(SchemaLanguage::Xsd);
    if !targets(from).contains(&to) {
        return Err(ToolError::InvalidArgs(format!("{} is not written as {}", from.name(), to.name())));
    }
    let location = grammar.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = schema_resolver(a);
    let done = xmlcraft_engine::guard(|| convert_grammar(&grammar.text, &location, from, to, &resolver))
        .map_err(|_| ToolError::Failed("the translation failed; this is a bug".to_owned()))?
        .map_err(ToolError::Failed)?;
    json_result(json!({ "from": from.name(), "to": to.name(), "text": done.text, "notes": done.notes, "lossy": grammar.lossy }))
}
