//! `xquery_eval`: an XQuery 3.1 query run with an optional document as the context item; `xquery_profile`: the same run with the
//! profiler.
//!
//! The document is an open document (`id`), a file (`path`, through the root confinement) or `text`; without one the query runs
//! with no context item. External variables come from `variables`, documents `fn:doc` may open from `documents` (nothing else is
//! read). Nothing is changed.

use serde_json::{Value, json};
use xmlcraft_text::Buffer;
use xmlcraft_xquery::{Limits, Options, ParamValue, Serialization, Variable, XqueryProfile, evaluate, profile};

use crate::documents::{fail, json_result, source, source_properties};
use crate::tools::ToolDef;
use crate::xpath::{bounded, error_text, items_json};
use crate::xslt::{MAX_INSTRUCTIONS, MAX_MS, MAX_TOP, millis, place_json, whole};
use crate::{Automation, Content, Result, ToolError};

/// The most items one answer lists.
const MAX_ITEMS: usize = 1000;
/// The most interpreter steps a run may take.
const MAX_STEPS: u64 = 1_000_000_000;
/// The most bytes of serialized output returned.
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

/// The properties of a query's arguments: the document, the query, its namespaces, variables and documents.
pub(crate) fn query_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert("query".into(), json!({ "type": "string", "description": "The XQuery 3.1 query (a main module: an optional prolog and a body)" }));
        map.insert(
            "namespaces".into(),
            json!({ "type": "object", "additionalProperties": { "type": "string" }, "description": "Prefixes the query uses besides its own declarations, with their namespaces (xml, xs, xsi, fn, local, math, map, array and err are known)" }),
        );
        map.insert(
            "variables".into(),
            json!({ "type": "object", "additionalProperties": { "type": ["string", "number", "boolean"] }, "description": "Values for the query's external variables (`declare variable $name external;`), by name without `$`: a string is xs:string, a number xs:integer or xs:double, a boolean xs:boolean" }),
        );
        map.insert(
            "documents".into(),
            json!({ "type": "object", "additionalProperties": { "type": "string" }, "description": "Documents fn:doc may open: URI to XML text. Nothing else is read (no files, no network)" }),
        );
    }
    properties
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut properties = query_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "serialize".into(),
            json!({ "type": "string", "enum": ["xml", "text", "json", "adaptive"], "description": "Also return the result serialized (`serialized`): the XML, text, JSON or adaptive output method" }),
        );
        map.insert("max_items".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_ITEMS, "description": "The most items listed (default 100; the answer says how many there are)" }));
        map.insert(
            "max_steps".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_STEPS, "description": "Stop the run after this many interpreter steps (default 50 000 000; XMLC0001)" }),
        );
    }
    vec![
        ToolDef {
            name: "xquery_eval",
            title: "Run an XQuery",
            description: "Run an XQuery 3.1 query, with the document (if one is given) as the context item. Returns `count` and `items` as xpath_eval \
                      lists them (a node of the document has its `path`, `line` and `column`; a node the query built has neither and its `text` is \
                      its serialization) and, with `serialize`, `serialized`. Supported: the prolog (namespaces, variables, functions, options), \
                      FLWOR with group by, order by, count and windows, switch, typeswitch, try/catch, direct and computed constructors. Not \
                      supported (refused with their codes): schema import and validate, module import, XQuery Update, Full-Text. An error has \
                      the W3C code, says whether the query did not compile or failed running, and where in the query.",
            input_schema: json!({ "type": "object", "properties": properties, "required": ["query"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_eval,
        },
        profile_tool(),
    ]
}

fn profile_tool() -> ToolDef {
    let mut properties = query_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "top".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_TOP, "description": "The most hot spots listed (default 20)" }),
        );
        map.insert(
            "max_instructions".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_INSTRUCTIONS, "description": "Stop the run after this many engine instructions (default 50 000 000)" }),
        );
        map.insert("max_ms".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_MS, "description": "Stop the run after this many milliseconds (default 60 000)" }));
        map.insert("max_items".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_ITEMS, "description": "The most items of the result listed (default 100; `count` says how many there are)" }));
    }
    ToolDef {
        name: "xquery_profile",
        title: "Profile an XQuery",
        description: "Run an XQuery 3.1 query once (arguments as xquery_eval) and say where its time went, with places in the query \
                      (`span`, `line`, `column`). `functions`: each declared function with its `calls`, `self_instructions` (while it was the \
                      innermost declared function running) and `total_instructions` (each call to its end, counted once when it recurses); \
                      `outside_instructions` is the rest, so the self counts add up to `instructions`. `clauses`: each FLWOR clause and \
                      return with its `hits` (a for: items bound; order by, group by, count, window: tuples, groups or windows; let, where, \
                      return: evaluations), `self_instructions` and `total_instructions`. `hot`: the parts with the most own instructions; \
                      `tree`: the parts (expressions) with their depth, parent, hits and items. At most 500 clauses and 500 parts are \
                      listed: `clause_count` and `parts` say how many there are, `clauses_truncated` and `tree_truncated` whether some \
                      were left out; the result lists at most `max_items` items (`count`, `truncated`). Times (`*_ms`) where a clock is available. \
                      The run stops at `max_instructions` or `max_ms` (`stopped`), and runaway recursion stops with an error; the counts \
                      until then are returned. Nothing is changed.",
        input_schema: json!({ "type": "object", "properties": properties, "required": ["query"], "additionalProperties": false }),
        read_only: true,
        destructive: false,
        handler: xquery_profile,
    }
}

/// The document of a query's arguments (its text), when one is given.
pub(crate) fn context_text(a: &mut Automation, args: &Value, tool: &str) -> Result<Option<String>> {
    let has_source = args.get("id").is_some() || args.get("path").is_some() || args.get("text").is_some();
    if !has_source {
        return Ok(None);
    }
    let s = source(a, args)?;
    if !s.language.is_xml() && args.get("text").is_none() {
        return fail(format!("{tool} reads XML documents (a JSON or YAML document is not XML)"));
    }
    Ok(Some(s.text))
}

/// The options of a query's arguments: namespaces, variables and documents.
pub(crate) fn query_options(args: &Value) -> Result<Options> {
    let mut options = Options { namespaces: strings(args, "namespaces")?, documents: strings(args, "documents")?, ..Options::default() };
    match args.get("variables") {
        None => {}
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let value = match value {
                    Value::String(s) => ParamValue::String(s.clone()),
                    Value::Bool(b) => ParamValue::Boolean(*b),
                    Value::Number(n) => ParamValue::Number(n.to_string()),
                    _ => return Err(ToolError::InvalidArgs(format!("variables: ${name} is a string, a number or a boolean"))),
                };
                options.variables.push(Variable { name: name.clone(), value });
            }
        }
        Some(_) => return Err(ToolError::InvalidArgs("variables is an object of names and values".into())),
    }
    Ok(options)
}

pub(crate) fn query_arg(args: &Value) -> Result<&str> {
    args.get("query").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`query` is required".into()))
}

fn xquery_profile(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let query = query_arg(args)?;
    let text = context_text(a, args, "xquery_profile")?;
    let mut options = query_options(args)?;
    options.max_items = bounded(args, "max_items", 100, MAX_ITEMS)?;
    let top = usize::try_from(whole(args, "top", 20, MAX_TOP as u64)?).unwrap_or(20);
    let limits = Limits {
        max_instructions: whole(args, "max_instructions", Limits::default().max_instructions, MAX_INSTRUCTIONS)?,
        max_millis: Some(whole(args, "max_ms", 60_000, MAX_MS)?),
    };
    let p = profile(query, text.as_deref(), &options, &limits);
    let buffer = Buffer::from_text(query);
    let timed = p.profile.timed;
    let functions: Vec<Value> = p
        .functions
        .iter()
        .map(|f| {
            let mut v = json!({
                "name": f.name,
                "place": place_json(&f.declaration, &buffer),
                "placed": f.placed,
                "calls": f.cost.calls,
                "self_instructions": f.cost.self_instructions,
                "total_instructions": f.cost.total_instructions,
            });
            if timed {
                v["self_ms"] = json!(millis(f.cost.self_nanos));
                v["total_ms"] = json!(millis(f.cost.total_nanos));
            }
            v
        })
        .collect();
    let clauses: Vec<Value> = p
        .clauses
        .iter()
        .take(MAX_TOP)
        .map(|c| {
            let mut v = json!({
                "kind": c.kind.name(),
                "label": c.label,
                "place": place_json(&c.span, &buffer),
                "hits": c.hits,
                "self_instructions": c.self_instructions,
                "total_instructions": c.total_instructions,
            });
            if timed {
                v["self_ms"] = json!(millis(c.self_nanos));
                v["total_ms"] = json!(millis(c.total_nanos));
            }
            v
        })
        .collect();
    let mut answer = json!({
        "instructions": p.profile.instructions,
        "outside_instructions": p.outside.self_instructions,
        "stopped": p.profile.stopped,
        "timed": timed,
        "functions": functions,
        "clauses": clauses,
        "clause_count": p.clauses.len(),
        "clauses_truncated": p.clauses.len() > MAX_TOP,
        "tree_truncated": p.profile.nodes.len() > MAX_TOP,
        "hot": p.profile.hot.iter().take(top).map(|&i| part_json(&p, i, &buffer)).collect::<Vec<_>>(),
        "tree": (0..p.profile.nodes.len().min(MAX_TOP)).map(|i| part_json(&p, i, &buffer)).collect::<Vec<_>>(),
        "parts": p.profile.nodes.len(),
        "engine": "XQuery 3.1",
    });
    if timed {
        answer["ms"] = json!(millis(p.profile.nanos));
        answer["outside_ms"] = json!(millis(p.outside.self_nanos));
    }
    match &p.profile.result {
        Ok(done) => {
            let items = items_json(done, text.as_deref().unwrap_or(""));
            answer["count"] = json!(done.count);
            answer["truncated"] = json!(done.count > items.len());
            answer["items"] = json!(items);
        }
        Err(e) if p.profile.instructions == 0 => return fail(error_text(e).replace("of the expression", "of the query")),
        Err(e) => answer["error"] = json!(error_text(e).replace("of the expression", "of the query")),
    }
    json_result(answer)
}

fn part_json(p: &XqueryProfile, index: usize, query: &Buffer) -> Value {
    let Some(n) = p.profile.nodes.get(index) else { return Value::Null };
    let mut v = place_json(&n.span, query);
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

fn strings(args: &Value, name: &str) -> Result<Vec<(String, String)>> {
    match args.get(name) {
        None => Ok(Vec::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| {
                v.as_str().map(|s| (k.clone(), s.to_owned())).ok_or_else(|| ToolError::InvalidArgs(format!("{name}: the value of {k} is a string")))
            })
            .collect(),
        Some(_) => Err(ToolError::InvalidArgs(format!("{name} is an object"))),
    }
}

fn xquery_eval(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let query = query_arg(args)?;
    let text = context_text(a, args, "xquery_eval")?;
    let mut options = query_options(args)?;
    options.serialize = match args.get("serialize") {
        None => None,
        Some(Value::String(s)) => {
            Some(Serialization::parse(s).ok_or_else(|| ToolError::InvalidArgs(format!("serialize is xml, text, json or adaptive, not {s:?}")))?)
        }
        Some(_) => return Err(ToolError::InvalidArgs("serialize is a string".into())),
    };
    options.max_items = bounded(args, "max_items", 100, MAX_ITEMS)?;
    options.max_output = MAX_OUTPUT;
    if let Some(v) = args.get("max_steps") {
        options.max_steps = v
            .as_u64()
            .filter(|n| (1..=MAX_STEPS).contains(n))
            .ok_or_else(|| ToolError::InvalidArgs(format!("max_steps is a whole number from 1 to {MAX_STEPS}")))?;
    }
    match evaluate(query, text.as_deref(), &options) {
        Ok(done) => {
            let items = items_json(&done.result, text.as_deref().unwrap_or(""));
            let mut answer =
                json!({ "count": done.result.count, "truncated": done.result.count > items.len(), "items": items, "engine": "XQuery 3.1" });
            if let Some(s) = done.serialized {
                answer["serialized"] = json!(s);
            }
            json_result(answer)
        }
        Err(e) => fail(error_text(&e).replace("of the expression", "of the query")),
    }
}
