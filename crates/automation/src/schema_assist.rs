//! `xsd_complete`, `dtd_complete` and `dtd_definition`: what may be written at a place of a schema or a DTD file, and where what a DTD
//! file names is declared.

use serde_json::{Value, json};
use xmlcraft_engine::analysis::MAX_ANALYSED_BYTES;
use xmlcraft_engine::language::Language;
use xmlcraft_text::Buffer;

use crate::documents::{Source, fail, json_result, language_source_properties, position_arg, position_json, source};
use crate::tools::ToolDef;
use crate::validate::local_schema_resolver;
use crate::{Automation, Content, Result};

fn properties() -> Value {
    let mut properties = language_source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert("line".into(), json!({ "type": "integer", "minimum": 1 }));
        map.insert("column".into(), json!({ "type": "integer", "minimum": 1 }));
        map.insert(
            "offset".into(),
            json!({ "type": "integer", "minimum": 0, "description": "A byte offset of the text, instead of line and column" }),
        );
    }
    properties
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut explicit = properties();
    if let Some(map) = explicit.as_object_mut() {
        map.insert("explicit".into(), json!({ "type": "boolean", "description": "Treat the call as a request for completion (default true)" }));
    }
    vec![
        ToolDef {
            name: "xsd_complete",
            title: "What a type, base or ref of an XML Schema may name",
            description: "The names that may be written as the value of the attribute at a position of an XML Schema document (`type`, `base`, `itemType`, `memberTypes`, `ref`, `substitutionGroup`, \
                          `refer`, `defaultAttributes`): the components the schema declares, those of what it includes and imports (read from this computer only, never downloaded) and, for types, the built-in ones, \
                          written with the prefixes in scope. Put the position inside the quotes (`line` and `column` from 1, or a byte `offset`). `attribute` is the attribute there. Each item has the `value`, what it is (`detail`) and \
                          its `documentation`. A name whose namespace no prefix in scope says comes with `declare`, the \
                          namespace declaration to insert at `declare.offset` of the root element's tag (else null). `count` 0 means the attribute there names no component, or the text is not a schema.",
            input_schema: json!({ "type": "object", "properties": properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xsd_complete,
        },
        ToolDef {
            name: "dtd_complete",
            title: "What may be written here in a DTD file",
            description: "What may be written at a position of a DTD file (`.dtd`, `.mod`, `.ent`; `text` needs `language` dtd): element names in content models and after `<!ATTLIST`, the names still to be declared after `<!ELEMENT`, \
                          parameter entities after `%`, entities after `&` in a literal, attribute types and defaults, notation names and keywords. Modules the file brings in are read from this computer only. Each item has the `label`, the `insert` text, \
                          the `cursor` in it and a `detail`; `start` and `end` say what it replaces.",
            input_schema: json!({ "type": "object", "properties": explicit, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: dtd_complete,
        },
        ToolDef {
            name: "dtd_definition",
            title: "Find where a name of a DTD file is declared",
            description: "Find where what is named at a position of a DTD file is declared: an element of a content model or of `<!ATTLIST`, a parameter entity (`%name;`), an entity (`&name;`) or a notation, also in the modules the file brings in (read with the \
                          resolver; never downloaded). `line` and `column` (from 1) or a byte `offset` say the place; the result has `found`, the `kind`, the `name`, the `file` (when it is another one), the byte range and the `line` and `column` (from 1) \
                          where the declared name starts and ends.",
            input_schema: json!({ "type": "object", "properties": properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: dtd_definition,
        },
        ToolDef {
            name: "dtd_references",
            title: "Where a name of a DTD file is written",
            description: "The places of a DTD file (`.dtd`, `.mod`, `.ent`; `text` needs `language` dtd) that name what is at a position: an element (its declaration, attribute lists and content models), a parameter entity, \
                          an entity or a notation, each followed only as that kind, never into comments or values. `line` and `column` (from 1) or a byte `offset` say the place; each place says whether it is a `declaration`. Other files are not searched.",
            input_schema: json!({ "type": "object", "properties": properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: dtd_references,
        },
        ToolDef {
            name: "dtd_rename",
            title: "Rename a name of a DTD file",
            description: "Give the element, parameter entity, entity or notation at a position (`line` and `column`, from 1, or a byte `offset`) of an open DTD file (`id`) a new `name`, everywhere the file writes it, as one undoable edit. \
                          Refused when the file only uses the name, or the new one is declared already. Other files are not changed.",
            input_schema: json!({ "type": "object", "properties": {
                "id": { "type": "integer" }, "name": { "type": "string", "minLength": 1 }, "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 1 }, "offset": { "type": "integer", "minimum": 0 }
            }, "required": ["id", "name"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: dtd_rename,
        },
    ]
}

/// The document, the place and where the document is.
fn at(a: &Automation, args: &Value, language: Language, wanted: &str) -> Result<(Source, usize, String)> {
    let source = source(a, args)?;
    if source.text.len() > MAX_ANALYSED_BYTES {
        return fail("the text is too large to analyse");
    }
    if source.language != language {
        return fail(wanted);
    }
    let buffer = Buffer::from_text(&source.text);
    let offset = position_arg(&source.text, &buffer, args)?;
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Ok((source, offset, location))
}

fn xsd_complete(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, offset, location) = at(a, args, Language::Xml, "xsd_complete reads an XML Schema document, which is XML")?;
    let text = &source.text;
    // The attribute whose value the place is in, if it is in one.
    let context = xmlcraft_engine::xml_complete::context(text, offset, true);
    let value = context.and_then(|c| match c.kind {
        xmlcraft_engine::xml_complete::Kind::Value(name) => Some((name, c.start)),
        _ => None,
    });
    let resolver = local_schema_resolver(a);
    let mut load = |wanted: &str, from: &str| {
        let found = resolver.resolve(&xmlcraft_resolve::Request::uri(wanted, from).local_only(), &mut xmlcraft_resolve::Budget::default()).ok()?;
        let decoded = xmlcraft_text::encoding::decode(&found.bytes, &xmlcraft_text::encoding::sniff(&found.bytes));
        Some((found.location, decoded.text))
    };
    let offers = value
        .as_ref()
        .and_then(|(name, start)| xmlcraft_engine::xsd_complete::references(text, *start, name, &location, &mut load))
        .unwrap_or_default();
    let (line, column) = position_json(&Buffer::from_text(text), offset);
    let items: Vec<Value> = offers
        .iter()
        .map(|o| {
            let declare = o.declare.as_ref().map(|d| json!({ "offset": d.at, "text": d.text }));
            json!({ "value": o.value, "detail": o.detail, "documentation": o.info, "declare": declare })
        })
        .collect();
    json_result(json!({
        "line": line, "column": column, "offset": offset,
        "attribute": value.map(|(name, _)| name), "count": items.len(), "items": items, "lossy": source.lossy,
    }))
}

fn dtd_complete(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, offset, location) = at(a, args, Language::Dtd, "dtd_complete reads a DTD file: give language dtd for text")?;
    let explicit = args.get("explicit").and_then(Value::as_bool).unwrap_or(true);
    let resolver = local_schema_resolver(a);
    let found = xmlcraft_engine::dtd_assist::complete(&source.text, &location, offset, explicit, &resolver);
    let (line, column) = position_json(&Buffer::from_text(&source.text), offset);
    let (start, end, items) = match found {
        Some(c) => (
            c.replace.start,
            c.replace.end,
            c.items.iter().map(|i| json!({ "label": i.label, "insert": i.insert, "cursor": i.cursor, "detail": i.detail })).collect::<Vec<_>>(),
        ),
        None => (offset, offset, Vec::new()),
    };
    json_result(json!({
        "line": line, "column": column, "offset": offset, "start": start, "end": end, "count": items.len(), "items": items,
        "lossy": source.lossy,
    }))
}

fn dtd_references(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, offset, _) = at(a, args, Language::Dtd, "dtd_references reads a DTD file: give language dtd for text")?;
    let Some(found) = xmlcraft_engine::dtd_refs::occurrences(&source.text, offset) else { return json_result(json!({ "found": false })) };
    let buffer = Buffer::from_text(&source.text);
    let places: Vec<Value> = found
        .ranges
        .iter()
        .enumerate()
        .map(|(i, range)| {
            let (line, column) = position_json(&buffer, range.start);
            json!({ "line": line, "column": column, "offset": range.start, "end": range.end, "declaration": found.declarations.contains(&i) })
        })
        .collect();
    json_result(json!({
        "found": true, "kind": found.kind, "name": found.name, "count": places.len(), "places": places, "partial": found.partial,
        "lossy": source.lossy,
    }))
}

fn dtd_rename(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = crate::documents::index_of(a, crate::documents::id_arg(args)?)?;
    let Some(name) = crate::documents::text_arg(args, "name") else { return Err(crate::ToolError::InvalidArgs("dtd_rename needs a name".into())) };
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    if doc.language() != Language::Dtd {
        return fail("dtd_rename renames in a DTD file");
    }
    let text = doc.editor().text();
    let offset = position_arg(&text, &Buffer::from_text(&text), args)?;
    let (found, edits) = xmlcraft_engine::dtd_refs::rename(&text, offset, name).map_err(|why| crate::ToolError::Failed(why.to_string()))?;
    if !doc.editor_mut().apply_edits(&edits) {
        return fail("the text could not be changed");
    }
    json_result(json!({
        "kind": found.kind, "old": found.name, "new": name, "places": found.ranges.len(), "document": crate::documents::describe(doc),
    }))
}

fn dtd_definition(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, offset, location) = at(a, args, Language::Dtd, "dtd_definition reads a DTD file: give language dtd for text")?;
    let resolver = local_schema_resolver(a);
    let found = xmlcraft_engine::dtd_assist::definition(&source.text, &location, offset, &resolver).map_err(crate::ToolError::Failed)?;
    crate::definition::named_definition("dtd", offset, &location, source.lossy, found)
}
