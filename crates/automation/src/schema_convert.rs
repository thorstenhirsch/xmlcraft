//! `schema_convert`: a DTD written as an XML Schema, or an XML Schema as a DTD.
//!
//! The source is an open document, a file (through the root confinement) or text; the files it includes or refers to are read as
//! validation reads them. Nothing is written: the text of the result is returned for the caller to open (`doc_new`) or save.

use serde_json::{Value, json};
use xmlcraft_engine::generate::{GrammarKind, grammar_kind, is_instance};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schema_convert::{convert_grammar, translated_to};

use crate::documents::{fail, json_result, source, source_properties};
use crate::tools::ToolDef;
use crate::validate::schema_resolver;
use crate::{Automation, Content, Result, ToolError};

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "from".into(),
            json!({ "type": "string", "enum": ["xsd", "dtd"], "description": "What the source is written in; detected when not given" }),
        );
    }
    vec![ToolDef {
        name: "schema_convert",
        title: "Convert between DTD and XML Schema",
        description: "Write a DTD as an XML Schema, or an XML Schema as a DTD. Give an open document (`id`), a file (`path`) or `text`. The files the \
                      grammar includes or refers to are read as validation reads them; a grammar with errors is refused. Returns `from`, `to`, `text` \
                      and `notes`: what the other language cannot say (a DTD has no data types, namespaces or counts beyond ?, * and +; a schema has no \
                      entities), which is also written as comments at the top of `text`. Nothing is written to disk.",
        input_schema: json!({ "type": "object", "properties": properties, "additionalProperties": false }),
        read_only: true,
        destructive: false,
        handler: schema_convert,
    }]
}

fn schema_convert(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let grammar = source(a, args)?;
    let from = match args.get("from").and_then(Value::as_str) {
        Some("xsd") => GrammarKind::Xsd,
        Some("dtd") => GrammarKind::Dtd,
        Some(other) => return Err(ToolError::InvalidArgs(format!("from is xsd or dtd, not {other:?}"))),
        None if grammar.language == Language::Dtd => GrammarKind::Dtd,
        None if is_instance(&grammar.text) => return fail("this is a document, not a grammar: give an XML Schema or a DTD".to_owned()),
        None => grammar_kind(&grammar.text),
    };
    let location = grammar.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = schema_resolver(a);
    let done = xmlcraft_engine::guard(|| convert_grammar(&grammar.text, &location, from, &resolver))
        .map_err(|_| ToolError::Failed("the translation failed; this is a bug".to_owned()))?
        .map_err(ToolError::Failed)?;
    json_result(json!({ "from": from.name(), "to": translated_to(from).name(), "text": done.text, "notes": done.notes, "lossy": grammar.lossy }))
}
