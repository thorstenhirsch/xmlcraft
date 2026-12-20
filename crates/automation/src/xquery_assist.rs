//! `xquery_complete`, `xquery_hover` and `xquery_definition`: what may be written at a place of an XQuery query, what a function or a
//! variable there is, and where it is declared (in the query or in a module it imports).
//!
//! The query is an open XQuery document (`id`), a file (`path`, through the root confinement) or `text`. The modules it imports
//! are read through the session's resolver, confined to the root, relative to the query's file. The element and attribute names
//! offered after `/` and `@` come from the document the query runs on: `context_id` or `context_path`.

use serde_json::{Value, json};
use xmlcraft_engine::xquery::ResolverModules;
use xmlcraft_engine::xquery_assist::{MAX_TEXT, PathIndex, XQueryCompletion, complete, definition, hover, read_imports};
use xmlcraft_text::Buffer;

use crate::documents::{Source, fail, index_of, json_result, position_arg, position_json, source, source_and_position_properties};
use crate::tools::ToolDef;
use crate::validate::local_schema_resolver;
use crate::{Automation, Content, Result, ToolError};

/// What the three tools say of the query and the place (a macro: `concat!` takes only literals).
macro_rules! source_words {
    () => {
        " The query is an open document (`id`, an .xq, .xquery, .xqy, .xql or .xqm file), a file (`path`) or `text`; the place is \
                      `line` and `column` (from 1) or a byte `offset` (on a character boundary). The modules the query imports are read like \
                      schemas (open documents first, catalogs, files inside the root, copies already in the cache; never downloaded), \
                      relative to the query's file."
    };
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut complete_properties = source_and_position_properties();
    if let Some(map) = complete_properties.as_object_mut() {
        map.insert(
            "explicit".into(),
            json!({ "type": "boolean", "description": "Treat the call as a request for completion (Edit ▸ Complete): what fits is listed before anything is typed" }),
        );
        map.insert(
            "context_id".into(),
            json!({ "type": "integer", "minimum": 1, "description": "The open XML document the query runs on: its element and attribute names are offered after / and @" }),
        );
        map.insert("context_path".into(), json!({ "type": "string", "description": "The same, as a file inside the root" }));
    }
    vec![
        ToolDef {
            name: "xquery_complete",
            title: "What may be written here in an XQuery query",
            description: concat!(
                "What may be written at a place of an XQuery query. After `$`: the variables in scope (the function's parameters, the \
                 variables bound before the place, the globals, the public globals of imported modules with the query's prefix). After \
                 `@` and `/`: the attribute and element names the context document has at that step of the path. After an operand: the operators and the clauses \
                 still open (`return`, `where`, `then`, `else` …). After `declare`, `import`, `%`: what may follow. Elsewhere: functions \
                 (the query's own, the public ones of imported modules, the built-ins of Functions and Operators 3.1 with their \
                 signatures and what they do), keywords, the prefixes in scope and the context document's element names at that step. Nothing is \
                 offered inside a string, a comment or the text of a constructor. Each item has `label`, `kind`, `insert`, `cursor` (in \
                 the insert), `detail` (the signature or the declaration) and `info`; `start` and `end` are what it replaces.",
                source_words!()
            ),
            input_schema: json!({ "type": "object", "properties": complete_properties, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_complete,
        },
        ToolDef {
            name: "xquery_hover",
            title: "What a function or variable in an XQuery query is",
            description: concat!(
                "What the function or variable at a place of an XQuery query is: `title` is its signature or declaration, `text` what \
                 it does (a built-in), where it is declared (the query's own: the line; an imported module's: the module), or where a \
                 local variable is bound or which function it is a parameter of. `found: false` when nothing is named there.",
                source_words!()
            ),
            input_schema: json!({ "type": "object", "properties": source_and_position_properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_hover,
        },
        ToolDef {
            name: "xquery_definition",
            title: "Find the declaration of an XQuery function or variable",
            description: concat!(
                "Where the function or variable at a place of an XQuery query is declared: a function of the query (the one with as many \
                 parameters as the call has arguments, or `name#arity`), a global, a local variable's binding or a function's \
                 parameter, or a public function or variable of an imported module (`file` names the module). The result has `found`, \
                 `kind`, `name`, `file`, the byte range of the declared name and its `line` and `column` (from 1).",
                source_words!()
            ),
            input_schema: json!({ "type": "object", "properties": source_and_position_properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_definition,
        },
    ]
}

/// The query, the place and the location its imports are relative to.
fn query_at(a: &Automation, args: &Value, tool: &str) -> Result<(Source, Buffer, usize, String)> {
    let source = source(a, args)?;
    let named = source.id.is_some() || source.path.is_some();
    if named && !source.language.is_xquery() {
        return fail(format!("{tool} reads an XQuery query (.xq, .xquery, .xqy, .xql or .xqm)"));
    }
    if source.text.len() > MAX_TEXT {
        return fail("the query is too large to read");
    }
    let buffer = Buffer::from_text(&source.text);
    let offset = position_arg(&source.text, &buffer, args)?;
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Ok((source, buffer, offset, location))
}

/// The context document, when one is given: its names are those of the step the query is at.
fn context_index(a: &Automation, args: &Value) -> Result<Option<PathIndex>> {
    let text = match (args.get("context_id").and_then(Value::as_u64), args.get("context_path").and_then(Value::as_str)) {
        (Some(id), None) => {
            let doc = a.session.document(index_of(a, id)?).ok_or_else(|| ToolError::Failed(format!("no document has the id {id}")))?;
            doc.editor().text()
        }
        (None, Some(path)) => {
            let path = a.confinement.resolve_read(path)?;
            let loaded = xmlcraft_platform::files::read_file(&path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
            xmlcraft_text::encoding::decode(&loaded.bytes, &xmlcraft_text::encoding::sniff(&loaded.bytes)).text
        }
        (None, None) => return Ok(None),
        _ => return Err(ToolError::InvalidArgs("give context_id or context_path, not both".into())),
    };
    if text.len() > MAX_TEXT {
        return fail("the context document is too large to read");
    }
    Ok(Some(PathIndex::new(&text)))
}

fn xquery_complete(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, buffer, offset, location) = query_at(a, args, "xquery_complete")?;
    let explicit = args.get("explicit").and_then(Value::as_bool).unwrap_or(false);
    let names = context_index(a, args)?.map(|i| i.names_at(&source.text, offset));
    let modules = read_imports(&source.text, &location, &ResolverModules::new(local_schema_resolver(a)));
    let found = complete(&source.text, offset, explicit, &modules, names.as_ref());
    let (line, column) = position_json(&buffer, offset);
    let mut answer = completion_json(found.as_ref(), offset);
    answer["line"] = json!(line);
    answer["column"] = json!(column);
    answer["offset"] = json!(offset);
    answer["modules"] = json!(modules.iter().map(|m| m.location.as_str()).collect::<Vec<_>>());
    answer["lossy"] = json!(source.lossy);
    json_result(answer)
}

/// The `start`, `end`, `count` and `items` of a completion (an empty list at `offset` when there is none).
pub(crate) fn completion_json(found: Option<&XQueryCompletion>, offset: usize) -> Value {
    let (start, end, items) = match found {
        Some(c) => (
            c.replace.start,
            c.replace.end,
            c.items
                .iter()
                .map(|i| json!({ "label": i.label, "kind": i.kind.as_str(), "insert": i.insert, "cursor": i.cursor, "detail": i.detail, "info": i.info }))
                .collect::<Vec<_>>(),
        ),
        None => (offset, offset, Vec::new()),
    };
    json!({ "start": start, "end": end, "count": items.len(), "items": items })
}

fn xquery_hover(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, _, offset, location) = query_at(a, args, "xquery_hover")?;
    let modules = read_imports(&source.text, &location, &ResolverModules::new(local_schema_resolver(a)));
    let found = hover(&source.text, offset, &modules);
    let value = match found {
        Some(h) => json!({ "offset": offset, "found": true, "start": h.range.start, "end": h.range.end, "title": h.title, "text": h.text }),
        None => json!({ "offset": offset, "found": false }),
    };
    json_result(value)
}

fn xquery_definition(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (source, _, offset, location) = query_at(a, args, "xquery_definition")?;
    let resolver = local_schema_resolver(a);
    let found = definition(&source.text, &location, offset, &resolver).map_err(ToolError::Failed)?;
    let mut value = json!({ "offset": offset, "found": found.is_some(), "file": Value::Null, "lossy": source.lossy });
    if let Some(d) = found {
        value["kind"] = json!(d.kind.as_str());
        value["name"] = json!(d.name);
        if !d.location.is_empty() && d.location != location {
            value["file"] = json!(d.location);
        }
        value["start"] = json!(d.start);
        value["end"] = json!(d.end);
        value["line"] = json!(d.line.saturating_add(1));
        value["column"] = json!(d.column.saturating_add(1));
        value["end_line"] = json!(d.end_line.saturating_add(1));
        value["end_column"] = json!(d.end_column.saturating_add(1));
    }
    json_result(value)
}
