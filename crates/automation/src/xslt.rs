//! `xslt_transform`: a stylesheet applied to a document (XSLT on the `xee` engine). `xslt_profile`: the same, profiled (what each
//! template rule and each part of the stylesheet's expressions ran for and what it cost).
//!
//! The document is an open document (`id`), a file (`path`, through the root confinement) or `text`. The stylesheet is `stylesheet` (an
//! object with an `id`, a `path` or `text`); without it the one the document names with `<?xml-stylesheet href=…?>` is read, relative
//! to the document. Nothing is changed: the result is returned (open it with `doc_new` and `doc_set_text`, or save it). With
//! `mapping`, `xslt_transform` also says which instruction wrote each place of the result and which source node it was working on.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use xmlcraft_engine::xslt::stylesheet_of;
use xmlcraft_query::{
    BackMapping, Limits, MAX_MAPPED_ENTRIES, MappedKind, Param, ParamValue, XsltProfile, declared_params_from, transform_from, transform_mapped,
    xslt_profile_from,
};
use xmlcraft_text::Buffer;

use crate::documents::{fail, json_result, position_json, source, source_properties};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most text one answer returns (the length is always the real one).
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// The entries of a mapping listed when `max_mappings` is not given.
const DEFAULT_MAPPINGS: u64 = 2_000;

/// The most hot spots and parts a profile lists.
pub(crate) const MAX_TOP: usize = 500;
/// The most instructions a profiled run may take.
pub(crate) const MAX_INSTRUCTIONS: u64 = 1_000_000_000;
/// The longest a profiled run may take (milliseconds).
pub(crate) const MAX_MS: u64 = 600_000;

/// The properties of the XSLT tools: the document, `params` and `stylesheet`.
pub(crate) fn xslt_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "params".into(),
            json!({
                "description": "Values for the global `xsl:param`s of the stylesheet: an object of names and values (a JSON string is passed as xs:string, a number as xs:integer or xs:double, true or false as xs:boolean) or a list of {name, value, type} with `type` string, number or boolean. A parameter that is not given has its default; a required one must be given; a name the stylesheet does not declare is an error.",
                "anyOf": [
                    { "type": "object", "additionalProperties": { "type": ["string", "number", "boolean"] } },
                    { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "value": {}, "type": { "type": "string", "enum": ["string", "number", "boolean"] } }, "required": ["name"], "additionalProperties": false } }
                ]
            }),
        );
        map.insert(
            "stylesheet".into(),
            json!({
                "type": "object",
                "description": "The XSLT stylesheet: an open document (`id`), a file (`path`) or `text`. Without it the stylesheet the document names with an xml-stylesheet processing instruction is used",
                "properties": { "id": { "type": "integer", "minimum": 0 }, "path": { "type": "string" }, "text": { "type": "string" } },
                "additionalProperties": false
            }),
        );
    }
    properties
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut properties = xslt_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "mapping".into(),
            json!({ "type": "boolean", "description": "Also say where the places of the result came from (XSLT back-mapping), as `mapping`" }),
        );
        map.insert(
            "max_mappings".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_MAPPED_ENTRIES, "description": "The most entries of `mapping` (default 2000)" }),
        );
    }
    let mut profiled = xslt_properties();
    if let Some(map) = profiled.as_object_mut() {
        map.insert(
            "top".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_TOP, "description": "The most hot spots listed (default 20)" }),
        );
        map.insert(
            "max_instructions".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_INSTRUCTIONS, "description": "Stop the run after this many engine instructions (default 50 000 000)" }),
        );
        map.insert("max_ms".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_MS, "description": "Stop the run after this many milliseconds (default 60 000)" }));
    }
    vec![
        ToolDef {
            name: "xslt_profile",
            title: "Profile an XSLT transformation",
            description: "Apply an XSLT stylesheet to a document once with the profiler. `templates`: each template rule of the stylesheet (in the order of its text; \
                      then the engine's built-in rules that ran) with its `match`, its `span` and `line` in the stylesheet, `hits` (the times it was applied), \
                      the engine instructions and time while it was the innermost rule (`self_instructions`, `self_ms`: its own work, its expressions and \
                      finding the rules for what it applies templates to) and from its start to its end (`total_…`, with the rules it applied; a rule \
                      inside itself counted once); `outside_instructions` is the rest, so the self counts add up to `instructions`. `hot` and `tree`: the \
                      parts of the stylesheet's expressions (select, test, match, …; a path is its steps) as xpath_profile lists them, with `span`, `line` \
                      and `column` in the stylesheet. `xslt_instructions`: the XSLT instructions that ran (xsl:for-each, xsl:value-of, xsl:if, xsl:choose/when/otherwise, xsl:variable, xsl:apply-templates, literal result elements, …; the first 500 in the order of the text, `xslt_instruction_count` says how many) with a `label` (`xsl:for-each select=\"item\"`, `<li>`), the `place` of the start tag, its `level` in its template, its `template` (an index into `templates`), `hits` and self and total costs as for the rules (an instruction inside itself counted once); `instructions` counts one more engine instruction for each time an instruction is entered and left. Returns the result `text` too (cut at 4 MB). A run \
                      over `max_instructions` or `max_ms` is stopped and says so (`stopped`); a rule that applies itself too deeply is an error. Nothing is changed.",
            input_schema: json!({ "type": "object", "properties": profiled, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_profile_tool,
        },
        ToolDef {
            name: "xslt_transform",
            title: "Transform a document with XSLT",
            description: "Apply an XSLT stylesheet to an XML document and return the result as `text`, serialized as the stylesheet's xsl:output asks (method xml, html, xhtml or text; the length is `bytes`; `truncated` says if the answer was cut). \
                      The engine is `xee` (vendored and extended by XmlCraft), which implements much of XSLT 3.0: template rules and modes, named templates, xsl:param and xsl:with-param (tunnel too), global variables and parameters, \
                      xsl:sort, for-each, for-each-group, choose, value-of, copy, element/attribute constructors and attribute sets, stylesheet functions, keys, xsl:number, xsl:message, xsl:strip-space, literal result elements, simplified stylesheets, xsl:include, xsl:import with xsl:apply-imports and xsl:next-match, and document(). Modules and documents are read relative to the stylesheet (or, for a node, to its document) from the open documents, the catalogs and files under the root, never from the web; a stylesheet given as `text` has no place to read from. xsl:analyze-string, xsl:iterate, xsl:try, character maps and xsl:result-document (each result is returned in `documents` with its `href`; no file is written). What it does not implement (packages, streaming, xsl:merge, xsl:evaluate, …) \
                      is an error that names it and its line, never a crash. `messages` lists what xsl:message said (`messages_dropped` counts those past the cap); `declared_params` lists the top-level `xsl:param`s with their `select`. \
                      With `mapping: true`, `mapping` says where the result came from: `entries` (in the order of the text, at most `max_mappings`; `truncated` says if there are more), each with its `kind` (element, attribute, text, comment or processing-instruction), its `output` place (`span` in bytes of the whole result, `line` and `column`), the `instruction` that wrote it (an index into `instructions`, or null when not known), the `source` place in the document of the node the instruction was working on (its context node, or null when not known), `indirect` (the source was found through a temporary tree) and `from_values` (text made of atomic values: the instruction put them into the tree). `instructions` lists each instruction with its `label`, `module` (an index into `modules`, the stylesheet given first; null and `builtin` for a built-in template rule) and the place of its start tag. Only the principal result is mapped; `unmapped` says why places are missing (character maps, …), and an origin is never guessed. Nothing is changed.",
            input_schema: json!({ "type": "object", "properties": properties, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_transform,
        },
    ]
}

/// The stylesheet's text, and its path when it is a file.
pub(crate) fn stylesheet_text(a: &Automation, args: &Value, doc_text: &str, doc_path: Option<&Path>) -> Result<(String, Option<PathBuf>)> {
    if let Some(sheet) = args.get("stylesheet") {
        if !sheet.is_object() {
            return Err(ToolError::InvalidArgs("stylesheet is an object with an id, a path or text".into()));
        }
        let found = source(a, sheet)?;
        return Ok((found.text, found.path));
    }
    let Some(href) = stylesheet_of(doc_text) else {
        return fail("give `stylesheet`, or name one in the document with <?xml-stylesheet type=\"text/xsl\" href=\"…\"?>");
    };
    let wanted = match doc_path.and_then(Path::parent) {
        Some(dir) => dir.join(&href),
        None => PathBuf::from(&href),
    };
    let found = source(a, &json!({ "path": wanted.to_string_lossy() }))?;
    Ok((found.text, found.path))
}

fn xslt_transform(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let document = source(a, args)?;
    if !document.language.is_xml() {
        return fail("xslt_transform reads XML documents");
    }
    let (sheet, sheet_path) = stylesheet_text(a, args, &document.text, document.path.as_deref())?;
    let params = params_arg(args)?;
    let sources = xmlcraft_engine::xslt::sources(crate::validate::schema_resolver(a), sheet_path.as_deref(), document.path.as_deref());
    let declared: Vec<Value> = declared_params_from(&sheet, &sources).iter().map(|d| json!({ "name": d.name, "select": d.select })).collect();
    let wanted = match args.get("mapping") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("mapping is true or false".into())),
    };
    let outcome = if wanted {
        let max = usize::try_from(whole(args, "max_mappings", DEFAULT_MAPPINGS, MAX_MAPPED_ENTRIES as u64)?).unwrap_or(MAX_MAPPED_ENTRIES);
        transform_mapped(&document.text, &sheet, &params, &sources, max).map(|m| (m.result.clone(), Some(m)))
    } else {
        transform_from(&document.text, &sheet, &params, &sources).map(|done| (done, None))
    };
    match outcome {
        Ok((done, mapping)) => {
            let truncated = done.text.len() > MAX_ANSWER_BYTES;
            let mut end = done.text.len().min(MAX_ANSWER_BYTES);
            while !done.text.is_char_boundary(end) {
                end -= 1;
            }
            let mut answer = json!({ "text": done.text.get(..end).unwrap_or_default(), "bytes": done.text.len(), "items": done.items, "truncated": truncated, "declared_params": declared, "messages": done.messages, "messages_dropped": done.messages_dropped });
            if let Some(mapping) = mapping {
                answer["mapping"] = mapping_json(&mapping, &document.text);
            }
            if !done.documents.is_empty() {
                // (Within the same size together as the principal result.)
                let mut left = MAX_ANSWER_BYTES;
                let documents: Vec<Value> = done
                    .documents
                    .iter()
                    .map(|d| {
                        let mut end = d.text.len().min(left);
                        while !d.text.is_char_boundary(end) {
                            end -= 1;
                        }
                        left = left.saturating_sub(end);
                        json!({ "href": d.href, "text": d.text.get(..end).unwrap_or_default(), "bytes": d.text.len(), "truncated": end < d.text.len() })
                    })
                    .collect();
                answer["documents"] = Value::Array(documents);
            }
            json_result(answer)
        }
        Err(e) => fail(e.to_string()),
    }
}

/// A mapping as the tool answers it: the places with their lines and columns.
fn mapping_json(mapping: &BackMapping, document: &str) -> Value {
    let result = Buffer::from_text(&mapping.result.text);
    let source = Buffer::from_text(document);
    let modules: Vec<Buffer> = mapping.modules.iter().map(|m| Buffer::from_text(&m.text)).collect();
    let instructions: Vec<Value> = mapping
        .instructions
        .iter()
        .map(|i| {
            let mut v = match i.module.and_then(|m| modules.get(m)) {
                Some(module) => place_json(&i.start_tag, module),
                None => json!({}),
            };
            v["label"] = json!(i.label);
            v["module"] = json!(i.module);
            v["builtin"] = json!(i.builtin);
            v
        })
        .collect();
    let entries: Vec<Value> = mapping
        .entries
        .iter()
        .map(|e| {
            json!({
                "kind": match e.kind {
                    MappedKind::Element => "element",
                    MappedKind::Attribute => "attribute",
                    MappedKind::Text => "text",
                    MappedKind::Comment => "comment",
                    MappedKind::ProcessingInstruction => "processing-instruction",
                },
                "output": place_json(&e.output, &result),
                "instruction": e.instruction,
                "source": e.source.as_ref().map(|s| place_json(s, &source)),
                "indirect": e.indirect,
                "from_values": e.from_values,
            })
        })
        .collect();
    json!({
        "modules": mapping.modules.iter().map(|m| m.location.clone()).collect::<Vec<_>>(),
        "instructions": instructions,
        "entries": entries,
        "truncated": mapping.truncated,
        "unmapped": mapping.unmapped,
    })
}

pub(crate) fn millis(nanos: u64) -> f64 {
    (nanos as f64 / 1_000.0).round() / 1_000.0
}

pub(crate) fn whole(args: &Value, name: &str, default: u64, max: u64) -> Result<u64> {
    match args.get(name) {
        None => Ok(default),
        Some(v) => {
            v.as_u64().filter(|n| (1..=max).contains(n)).ok_or_else(|| ToolError::InvalidArgs(format!("{name} is a whole number from 1 to {max}")))
        }
    }
}

pub(crate) fn place_json(span: &std::ops::Range<usize>, sheet: &Buffer) -> Value {
    let (line, column) = position_json(sheet, span.start.min(sheet.len()));
    json!({ "span": [span.start, span.end], "line": line, "column": column })
}

fn part_json(p: &XsltProfile, index: usize, sheet: &Buffer) -> Value {
    let Some(n) = p.profile.nodes.get(index) else { return Value::Null };
    let mut v = place_json(&n.span, sheet);
    v["index"] = json!(index);
    v["text"] = json!(n.text);
    v["depth"] = json!(n.depth);
    v["parent"] = json!(n.parent);
    v["hits"] = json!(n.hits);
    v["items"] = json!(n.items);
    v["self_instructions"] = json!(n.self_instructions);
    v["total_instructions"] = json!(n.total_instructions);
    if p.profile.timed {
        v["self_ms"] = json!(millis(n.self_nanos));
        v["total_ms"] = json!(millis(n.total_nanos));
    }
    v
}

fn xslt_profile_tool(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let document = source(a, args)?;
    if !document.language.is_xml() {
        return fail("xslt_profile reads XML documents");
    }
    let (sheet, sheet_path) = stylesheet_text(a, args, &document.text, document.path.as_deref())?;
    let params = params_arg(args)?;
    let sources = xmlcraft_engine::xslt::sources(crate::validate::schema_resolver(a), sheet_path.as_deref(), document.path.as_deref());
    let top = usize::try_from(whole(args, "top", 20, MAX_TOP as u64)?).unwrap_or(20);
    let limits = Limits {
        max_instructions: whole(args, "max_instructions", Limits::default().max_instructions, MAX_INSTRUCTIONS)?,
        max_millis: Some(whole(args, "max_ms", 60_000, MAX_MS)?),
    };
    let p = xslt_profile_from(&document.text, &sheet, &params, &sources, &limits);
    let buffer = Buffer::from_text(&sheet);
    let templates: Vec<Value> = p
        .templates
        .iter()
        .map(|t| {
            let mut v = json!({
                "label": t.template.label,
                "match": t.template.pattern,
                "name": t.template.name,
                "mode": t.template.mode,
                "builtin": t.template.builtin,
                "hits": t.hits,
                "self_instructions": t.self_instructions,
                "total_instructions": t.total_instructions,
            });
            if let Some(span) = &t.template.span {
                v["place"] = place_json(span, &buffer);
            }
            if p.profile.timed {
                v["self_ms"] = json!(millis(t.self_nanos));
                v["total_ms"] = json!(millis(t.total_nanos));
            }
            v
        })
        .collect();
    let steps: Vec<Value> = p
        .instructions
        .iter()
        .take(MAX_TOP)
        .map(|i| {
            let mut v = json!({
                "label": i.label,
                "level": i.level,
                "template": i.template,
                "hits": i.hits,
                "self_instructions": i.self_instructions,
                "total_instructions": i.total_instructions,
                "place": place_json(&i.span, &buffer),
            });
            if p.profile.timed {
                v["self_ms"] = json!(millis(i.self_nanos));
                v["total_ms"] = json!(millis(i.total_nanos));
            }
            v
        })
        .collect();
    let mut answer = json!({
        "instructions": p.profile.instructions,
        "xslt_instructions": steps,
        "xslt_instruction_count": p.instructions.len(),
        "outside_instructions": p.outside_instructions,
        "stopped": p.profile.stopped,
        "timed": p.profile.timed,
        "templates": templates,
        "templates_placed": p.templates_placed,
        "hot": p.profile.hot.iter().take(top).map(|&i| part_json(&p, i, &buffer)).collect::<Vec<_>>(),
        "tree": (0..p.profile.nodes.len().min(MAX_TOP)).map(|i| part_json(&p, i, &buffer)).collect::<Vec<_>>(),
        "parts": p.profile.nodes.len(),
        "unmapped_expressions": p.unmapped,
    });
    if p.profile.timed {
        answer["ms"] = json!(millis(p.profile.nanos));
        answer["outside_ms"] = json!(millis(p.outside_nanos));
    }
    match (&p.profile.result, &p.output) {
        (Ok(_), Some(text)) => {
            answer["text"] = json!(text);
            answer["bytes"] = json!(text.len());
        }
        (Ok(_), None) => {}
        (Err(e), _) if p.templates.is_empty() => return fail(crate::xpath::error_text(e)),
        (Err(e), _) => answer["error"] = json!(crate::xpath::error_text(e)),
    }
    json_result(answer)
}

/// The `params` argument.
pub(crate) fn params_arg(args: &Value) -> Result<Vec<Param>> {
    let bad = |what: String| ToolError::InvalidArgs(format!("params: {what}"));
    let value_of = |name: &str, v: &Value, kind: Option<&str>| -> Result<ParamValue> {
        match (kind, v) {
            (Some("string"), Value::String(s)) | (None, Value::String(s)) => Ok(ParamValue::String(s.clone())),
            (Some("string"), Value::Number(n)) => Ok(ParamValue::String(n.to_string())),
            (Some("string"), Value::Bool(b)) => Ok(ParamValue::String(b.to_string())),
            (Some("number"), Value::String(s)) if s.trim().parse::<f64>().is_ok() => Ok(ParamValue::Number(s.trim().to_owned())),
            (Some("number") | None, Value::Number(n)) => Ok(ParamValue::Number(n.to_string())),
            (Some("boolean") | None, Value::Bool(b)) => Ok(ParamValue::Boolean(*b)),
            (Some("boolean"), Value::String(s)) if s == "true" || s == "false" => Ok(ParamValue::Boolean(s == "true")),
            _ => Err(bad(format!("the value of {name} is not a {}", kind.unwrap_or("string, number or boolean")))),
        }
    };
    match args.get("params") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(map)) => map.iter().map(|(name, v)| Ok(Param { name: name.clone(), value: value_of(name, v, None)? })).collect(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|entry| {
                let name = entry.get("name").and_then(Value::as_str).ok_or_else(|| bad("each entry has a name".to_owned()))?;
                let kind = entry.get("type").and_then(Value::as_str);
                if kind.is_some_and(|k| !["string", "number", "boolean"].contains(&k)) {
                    return Err(bad("type is string, number or boolean".to_owned()));
                }
                let v = entry.get("value").ok_or_else(|| bad(format!("{name} has no value")))?;
                Ok(Param { name: name.to_owned(), value: value_of(name, v, kind)? })
            })
            .collect(),
        Some(_) => Err(bad("an object of names and values, or a list of {name, value, type}".to_owned())),
    }
}
