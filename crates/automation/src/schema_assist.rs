//! `xsd_complete`, `dtd_complete` and `dtd_definition`: what may be written at a place of a schema or a DTD file, and where what a DTD
//! file names is declared. `dtd_rename` and `xsd_rename` change a name where it is written; `xsd_edit` changes a part of a schema.

use serde_json::{Value, json};
use xmlcraft_engine::analysis::MAX_ANALYSED_BYTES;
use xmlcraft_engine::language::Language;
use xmlcraft_engine::xsd_edit::{self, Change, Compositor};
use xmlcraft_engine::xsd_rename::{self, Refusal};
use xmlcraft_text::{Buffer, Edit};

use crate::documents::{Source, fail, json_result, language_source_properties, position_arg, position_json, source};
use crate::tools::ToolDef;
use crate::validate::{local_schema_resolver, schema_resolver};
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
            name: "xsd_rename",
            title: "Rename a component of an XML Schema",
            description: "Give the type, element, attribute, group, attribute group or key whose name is at a position (`line` and `column`, from 1, or a byte `offset`) of an open schema document (`id`) a new `name`, in its declaration \
                          and every reference to it, through the documents the schema includes and imports and the open ones that include it. Files that are not open are opened; each is changed as one undoable edit and none is saved. \
                          Documents that use the schema are not changed. Refused when the name is built in, declared nowhere that was read, taken, or written in a file that cannot be changed.",
            input_schema: json!({ "type": "object", "properties": {
                "id": { "type": "integer" }, "name": { "type": "string", "minLength": 1 }, "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 1 }, "offset": { "type": "integer", "minimum": 0 }
            }, "required": ["id", "name"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: xsd_rename,
        },
        ToolDef {
            name: "xsd_edit",
            title: "Change a part of an XML Schema",
            description: "Change what is at a position (`line` and `column`, from 1, or a byte `offset`) in the start tag of an element of an open schema document (`id`), as the schema diagram does. `change` is `occurs` (with `min` and \
                          `max`, a number or \"unbounded\"), `required` (of an attribute, with `required`), `add_element` or `add_attribute` (with `name`; of type string; on the schema element a global one), `add_type` (a complex type of the schema, with `name`), \
                          `add_compositor` (with `kind`), `set_type` (of an element or attribute, with `name` and the type's `namespace`), `remove`, `move` (with `down`), or `compositor` (with `kind`: sequence, choice or all). Each is a minimal edit and one undo step, \
                          not saved. Without `change`, answers what can be done there.",
            input_schema: json!({ "type": "object", "properties": {
                "id": { "type": "integer" }, "line": { "type": "integer", "minimum": 1 }, "column": { "type": "integer", "minimum": 1 }, "offset": { "type": "integer", "minimum": 0 },
                "change": { "type": "string", "enum": ["occurs", "required", "add_element", "add_attribute", "add_type", "add_compositor", "set_type", "remove", "move", "compositor"] },
                "namespace": { "type": "string" },
                "min": { "type": "integer", "minimum": 0 }, "max": { "type": ["integer", "string"] }, "required": { "type": "boolean" },
                "name": { "type": "string", "minLength": 1 }, "down": { "type": "boolean" }, "kind": { "type": "string", "enum": ["sequence", "choice", "all"] }
            }, "required": ["id"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: xsd_edit_tool,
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

fn xsd_rename(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = crate::documents::index_of(a, crate::documents::id_arg(args)?)?;
    let Some(name) = crate::documents::text_arg(args, "name") else { return Err(crate::ToolError::InvalidArgs("xsd_rename needs a name".into())) };
    let name = name.to_owned();
    let failed = |why: Refusal| crate::ToolError::Failed(why.to_string());
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    if !doc.language().is_xml() {
        return fail("xsd_rename renames in an XML Schema");
    }
    let text = doc.editor().text();
    let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let offset = position_arg(&text, &Buffer::from_text(&text), args)?;
    // The other schemas that are open: one that includes this one is changed with it.
    let others: Vec<(String, String)> = a
        .session
        .documents()
        .iter()
        .enumerate()
        .filter(|(at, other)| *at != index && other.language().is_xml())
        .filter_map(|(_, other)| Some((other.path()?.to_string_lossy().into_owned(), other.editor().text())))
        .filter(|(_, text)| xsd_rename::could_be_a_schema(text))
        .collect();
    let resolver = schema_resolver(a);
    let plan = xmlcraft_engine::guard(|| xsd_rename::plan(&text, &location, offset, &others, &resolver))
        .map_err(|_| crate::ToolError::Failed("the schema could not be read; this is a bug".into()))?
        .map_err(failed)?;
    plan.check(&name).map_err(failed)?;
    // Every file is opened and read first: nothing is changed unless all of them can be.
    let mut changes = Vec::new();
    for file in &plan.files {
        let at = if xmlcraft_resolve::normalized(&file.location) == xmlcraft_resolve::normalized(&location) {
            index
        } else {
            open_schema(a, &file.location)?
        };
        let Some(doc) = a.session.document(at) else { return fail("the document disappeared") };
        let ranges = xsd_rename::places(&doc.editor().text(), &file.location, &plan.component, &file.readings);
        if ranges.len() != file.places {
            return fail(format!("{} is not as it was read: nothing was changed", file.location));
        }
        changes.push((at, ranges.into_iter().map(|range| Edit { range, text: name.clone() }).collect::<Vec<_>>()));
    }
    let mut documents = Vec::new();
    for (at, edits) in changes {
        let Some(doc) = a.session.document_mut(at) else { return fail("the document disappeared") };
        if !doc.editor_mut().apply_edits(&edits) {
            return fail(format!("{} could not be changed", doc.name()));
        }
        documents.push(crate::documents::describe(doc));
    }
    json_result(json!({
        "kind": plan.component.kind.as_str(), "old": plan.component.name, "new": name, "places": plan.places(),
        "documents": documents, "notes": plan.notes,
    }))
}

/// The open document that is the file `location`, opened now if it is not yet (under the root, as any file is read).
fn open_schema(a: &mut Automation, location: &str) -> Result<usize> {
    let cannot = || crate::ToolError::Failed(format!("the name is written in {location}, which cannot be changed: nothing was changed"));
    let path = xmlcraft_resolve::file_path(location).ok_or_else(cannot)?;
    let path = a.confinement.resolve_read(&path).map_err(|_| cannot())?;
    let loaded = xmlcraft_platform::files::read_file(&path).map_err(|_| cannot())?;
    a.session.open(Some(path), &loaded.bytes, Some(loaded.stamp)).map_err(|e| crate::ToolError::Failed(e.to_string()))
}

/// What `change` and its arguments ask for.
fn change_of(what: &str, args: &Value) -> Result<Change> {
    let missing = |what: &str| crate::ToolError::InvalidArgs(what.to_owned());
    let number = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
    let flag = |key: &str| args.get(key).and_then(Value::as_bool);
    let name = || crate::documents::text_arg(args, "name").map(str::to_owned).ok_or_else(|| missing("this change needs a name"));
    Ok(match what {
        "occurs" => {
            let min = args.get("min").and_then(number).ok_or_else(|| missing("occurs needs min"))?;
            let max = match args.get("max") {
                Some(Value::String(word)) if word == "unbounded" => None,
                Some(value) => Some(number(value).ok_or_else(|| missing("max is a number or \"unbounded\""))?),
                None => return Err(missing("occurs needs max")),
            };
            Change::Occurs { min, max }
        }
        "required" => Change::Required(flag("required").ok_or_else(|| missing("required needs required"))?),
        "add_element" => Change::AddElement { name: name()? },
        "add_attribute" => Change::AddAttribute { name: name()? },
        "add_type" => Change::AddType { name: name()? },
        "set_type" => {
            let namespace = crate::documents::text_arg(args, "namespace").filter(|n| !n.is_empty()).map(str::to_owned);
            Change::SetType { namespace, name: name()? }
        }
        "remove" => Change::Remove,
        "move" => Change::Move { down: flag("down").ok_or_else(|| missing("move needs down"))? },
        "compositor" | "add_compositor" => {
            let kind = crate::documents::text_arg(args, "kind").and_then(Compositor::from_name);
            let kind = kind.ok_or_else(|| missing("this change needs kind: sequence, choice or all"))?;
            if what == "compositor" { Change::Compositor(kind) } else { Change::AddCompositor(kind) }
        }
        _ => return Err(missing("change is not one the tool knows")),
    })
}

fn xsd_edit_tool(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let index = crate::documents::index_of(a, crate::documents::id_arg(args)?)?;
    let Some(doc) = a.session.document(index) else { return fail("the document disappeared") };
    if !doc.language().is_xml() {
        return fail("xsd_edit changes an XML Schema");
    }
    let text = doc.editor().text();
    let offset = position_arg(&text, &Buffer::from_text(&text), args)?;
    let broken = |_| crate::ToolError::Failed("the schema could not be read; this is a bug".into());
    let refused = |why: xsd_edit::Refusal| crate::ToolError::Failed(why.to_string());
    let Some(what) = crate::documents::text_arg(args, "change") else {
        let offers = xmlcraft_engine::guard(|| xsd_edit::offers(&text, offset)).map_err(broken)?.map_err(refused)?;
        return json_result(json!({
            "occurs": offers.occurs.map(|(min, max)| json!({ "min": min, "max": max.map_or_else(|| json!("unbounded"), |m| json!(m)) })),
            "required": offers.required, "add_element": offers.add_element, "add_attribute": offers.add_attribute,
            "remove": offers.remove, "up": offers.up, "down": offers.down, "compositor": offers.compositor.map(Compositor::name),
            "add_compositor": offers.add_compositor, "set_type": offers.type_of.is_some(), "type": offers.type_of.flatten(),
        }));
    };
    let change = change_of(what, args)?;
    let made = xmlcraft_engine::guard(|| xsd_edit::change(&text, offset, &change)).map_err(broken)?.map_err(refused)?;
    let Some(doc) = a.session.document_mut(index) else { return fail("the document disappeared") };
    if !doc.editor_mut().apply_edits(&made.edits) {
        return fail("the schema could not be changed");
    }
    let at = position_json(doc.editor().buffer(), made.select.start);
    json_result(json!({ "document": crate::documents::describe(doc), "at": at }))
}

fn dtd_definition(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, offset, location) = at(a, args, Language::Dtd, "dtd_definition reads a DTD file: give language dtd for text")?;
    let resolver = local_schema_resolver(a);
    let found = xmlcraft_engine::dtd_assist::definition(&source.text, &location, offset, &resolver).map_err(crate::ToolError::Failed)?;
    crate::definition::named_definition("dtd", offset, &location, source.lossy, found)
}
