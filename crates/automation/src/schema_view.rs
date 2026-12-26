//! The schema tools: the content-model diagram of a component (`schema_diagram`), the documentation of a whole schema as one HTML
//! file (`schema_document`) and what the schema says about a place of a document (`info_at`). All take an XML Schema, or a document
//! that names one.

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_engine::schema_info::{SchemaInfo, info_at};
use xmlcraft_engine::schema_view::{SchemaModel, component_at, element_path, load_model, reveal_path, root_element_name, starting_component};
use xmlcraft_schema_view::svg::{SvgOptions, Theme, to_svg};
use xmlcraft_schema_view::{ComponentId, ComponentKind, Diagram, DocOptions, Expansion, Node, Place, ViewState, build, documentation};
use xmlcraft_syntax::parse;
use xmlcraft_text::Buffer;

use crate::documents::{Source, fail, json_result, position_arg, position_json, source, source_and_position_properties, source_properties, text_arg};
use crate::tools::ToolDef;
use crate::validate::schema_resolver;
use crate::{Automation, Content, Result, ToolError};

/// The most element levels a diagram may be asked to show.
const MAX_ASKED_DEPTH: u64 = 12;
/// The most component names listed with a diagram.
const MAX_LISTED: usize = 200;

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn with(mut properties: Value, extra: Value) -> Value {
    if let (Some(map), Value::Object(extra)) = (properties.as_object_mut(), extra) {
        map.extend(extra);
    }
    properties
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let schema = json!({ "type": "string", "description": "A schema to use: beside `id`, `path` or `text`, a location relative to that document instead of the schemas it names; alone, the schema file itself" });
    vec![
        ToolDef {
            name: "schema_diagram",
            title: "Schema diagram",
            description: "The content model of a component of an XML Schema as a tree: elements, attributes, sequences, choices, groups, \
                          wildcards, occurrences, types, facets, documentation and where each is declared; with `svg: true` also as a \
                          picture. Give an XML Schema, or a document that names one (`id`, `path` or `text`). Without `component` it is the \
                          schema's root element (the document's root element for a document), or the component at `line`/`column`/`offset`.",
            input_schema: object(
                with(
                    source_and_position_properties(),
                    json!({
                        "schema": schema,
                        "component": { "type": "string", "description": "A global component: its local name, or {namespace}local" },
                        "kind": { "type": "string", "enum": ComponentKind::ALL.iter().map(|k| k.name()).collect::<Vec<_>>(), "description": "The kind of `component`, when names are shared" },
                        "depth": { "type": "integer", "minimum": 0, "maximum": MAX_ASKED_DEPTH, "description": "Element levels to open (default 1: the content of the component)" },
                        "svg": { "type": "boolean", "description": "Also give the diagram as SVG" },
                        "theme": { "type": "string", "enum": ["light", "dark", "auto"], "description": "The colours of the SVG (default light)" },
                    }),
                ),
                &[],
            ),
            read_only: true,
            destructive: false,
            handler: schema_diagram,
        },
        ToolDef {
            name: "info_at",
            title: "Schema information at a position",
            description: "What the XML Schema says about the element or attribute at `line`/`column` (or `offset`) of a document, or, in a \
                          schema document, about the declaration written there: name and namespace, type and what it is derived from, \
                          occurrences, facets and allowed values, default and fixed values, content, attributes, documentation, and where \
                          each is declared. `found` is false, with a `reason`, where the schema says nothing: nothing is guessed. Give a \
                          document (`id`, `path` or `text`); `schema` overrides the schema it names.",
            input_schema: object(with(source_and_position_properties(), json!({ "schema": schema })), &[]),
            read_only: true,
            destructive: false,
            handler: info_at_position,
        },
        ToolDef {
            name: "schema_document",
            title: "Generate schema documentation",
            description: "Write the documentation of an XML Schema as one self-contained HTML file (inside the root; an existing file is \
                          replaced only with `overwrite: true`): every global element, type, group and attribute group with its diagram, \
                          content, attributes, facets, documentation and cross-links. Give a schema, or a document that names one.",
            input_schema: object(
                with(
                    source_properties(),
                    json!({
                        "schema": schema,
                        "out": { "type": "string", "description": "The HTML file to write" },
                        "overwrite": { "type": "boolean", "description": "Replace `out` when it exists (default false)" },
                        "title": { "type": "string", "description": "The heading (default: the schema's file name)" },
                        "depth": { "type": "integer", "minimum": 1, "maximum": 4, "description": "Element levels each diagram shows (default 1)" },
                    }),
                ),
                &["out"],
            ),
            read_only: false,
            destructive: true,
            handler: schema_document,
        },
    ]
}

/// The document asked about and the schema that describes it.
pub(crate) fn model(a: &mut Automation, args: &Value) -> Result<(Source, SchemaModel)> {
    let named = ["id", "path", "text"].iter().any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
    let schema = text_arg(args, "schema");
    // With only `schema`, that file is the document.
    let (source, explicit) = match (named, schema) {
        (false, Some(path)) => (source(a, &json!({ "path": path }))?, None),
        _ => (source(a, args)?, schema),
    };
    if !source.language.is_xml() {
        return Err(ToolError::InvalidArgs("schema diagrams are drawn for XML Schemas and XML documents".into()));
    }
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = schema_resolver(a);
    let model = load_model(&source.text, &location, explicit, &resolver).map_err(ToolError::Failed)?;
    Ok((source, model))
}

fn schema_diagram(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let depth = match args.get("depth") {
        None | Some(Value::Null) => 1,
        Some(v) => v
            .as_u64()
            .filter(|d| *d <= MAX_ASKED_DEPTH)
            .ok_or_else(|| ToolError::InvalidArgs(format!("depth is a number from 0 to {MAX_ASKED_DEPTH}")))?,
    };
    let kind = match text_arg(args, "kind") {
        None => None,
        Some(name) => Some(ComponentKind::from_name(name).ok_or_else(|| ToolError::InvalidArgs(format!("kind: unknown kind {name:?}")))?),
    };
    let theme = match text_arg(args, "theme") {
        None => Theme::Light,
        Some(name) => Theme::from_name(name).ok_or_else(|| ToolError::InvalidArgs("theme is light, dark or auto".into()))?,
    };
    let svg = args.get("svg").and_then(Value::as_bool).unwrap_or(false);
    let (source, model) = model(a, args)?;
    let buffer = Buffer::from_text(&source.text);
    let position = ["line", "column", "offset"].iter().any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
    let offset = if position { Some(position_arg(&source.text, &buffer, args)?) } else { None };
    let root_name = (!model.own).then(|| root_element_name(&parse(&source.text).syntax())).flatten();
    let component: ComponentId = match text_arg(args, "component") {
        Some(name) => match model.set.lookup(name, kind) {
            Some(id) => id,
            None => return fail(format!("the schema has no global component named {name:?}")),
        },
        None => offset
            .filter(|_| model.own)
            .and_then(|at| component_at(&model, 0, at))
            .or_else(|| starting_component(&model, root_name.as_ref()))
            .ok_or_else(|| ToolError::Failed("the schema declares nothing to draw".into()))?,
    };
    let mut state = ViewState::with_depth(usize::try_from(depth).unwrap_or(1));
    // The element at a place of a document is revealed in the diagram; a place of the schema itself selects what is written there.
    let mut selected = match offset.filter(|_| !model.own) {
        Some(at) => reveal_path(&model, component, &mut state, &element_path(&source.text, at)),
        None => None,
    };
    let diagram = build(&model.set, &[component], &state);
    if let Some(at) = offset.filter(|_| model.own) {
        selected = diagram.node_at(0, at).and_then(|i| diagram.node(i)).map(|n| n.key.clone());
    }
    let buffers = Buffers::of(&model);
    let tree = diagram.roots.first().and_then(|&r| node_json(&diagram, r, &buffers, &model));
    let found = model.set.component(component);
    let listed: Vec<Value> = model
        .set
        .components()
        .take(MAX_LISTED)
        .map(|(_, c)| json!({ "kind": c.kind.name(), "name": c.name.local, "namespace": c.name.namespace }))
        .collect();
    let mut value = json!({
        "component": found.map(|c| json!({ "kind": c.kind.name(), "name": c.name.local, "namespace": c.name.namespace })),
        "tree": tree,
        "selected": selected,
        "nodes": diagram.nodes.len(),
        "truncated": diagram.truncated,
        "schema_documents": model.locations,
        "components": listed,
        "component_count": model.set.components().count(),
        "problems": model.problems,
        "lossy": source.lossy,
    });
    if svg && let Some(map) = value.as_object_mut() {
        let title = found.map(|c| format!("Content model of {}", c.name.local)).unwrap_or_default();
        let picture = to_svg(&diagram, &SvgOptions { theme, title: &title, ..SvgOptions::default() });
        map.insert("svg".into(), Value::String(picture));
    }
    json_result(value)
}

/// The texts of the schema documents as buffers, to say places as lines and columns.
struct Buffers(Vec<Buffer>);

impl Buffers {
    fn of(model: &SchemaModel) -> Self {
        Self(model.texts.iter().map(|t| Buffer::from_text(t)).collect())
    }
}

/// A node and what is under it. (The diagram bounds how deep this goes.)
fn node_json(diagram: &Diagram, index: usize, buffers: &Buffers, model: &SchemaModel) -> Option<Value> {
    let node: &Node = diagram.node(index)?;
    let mut value = json!({ "key": node.key, "kind": node.kind.name(), "name": node.title() });
    let map = value.as_object_mut()?;
    let mut put = |key: &str, v: Value| {
        map.insert(key.to_owned(), v);
    };
    if let Some(namespace) = &node.namespace {
        put("namespace", json!(namespace));
    }
    if let Some(label) = &node.type_label {
        put("type", json!(label));
    }
    if let Some(note) = &node.note {
        put("note", json!(note));
    }
    put("min", json!(node.min));
    put("max", json!(node.max));
    if let Some(occurs) = node.occurrence() {
        put("occurs", json!(occurs));
    }
    for (on, name) in [
        (node.flags.abstract_, "abstract"),
        (node.flags.nillable, "nillable"),
        (node.flags.recursive, "recursive"),
        (node.flags.inherited, "inherited"),
        (node.flags.reference, "reference"),
        (node.flags.mixed, "mixed"),
        (node.flags.missing, "missing"),
        (node.expansion == Expansion::Closed, "collapsed"),
    ] {
        if on {
            put(name, json!(true));
        }
    }
    if let Some(text) = &node.documentation {
        put("documentation", json!(text));
    }
    if !node.details.is_empty() {
        let details: serde_json::Map<String, Value> = node.details.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect();
        put("details", Value::Object(details));
    }
    if let Some(place) = &node.declaration
        && let Some(buffer) = buffers.0.get(place.document)
    {
        if let Some(file) = model.locations.get(place.document).filter(|l| !l.is_empty()) {
            put("file", json!(file));
        }
        let (line, column) = position_json(buffer, place.start);
        put("line", json!(line));
        put("column", json!(column));
    }
    let children: Vec<Value> = match node.expansion {
        Expansion::Open => node.children.iter().filter_map(|&c| node_json(diagram, c, buffers, model)).collect(),
        _ => Vec::new(),
    };
    if !children.is_empty() {
        put("children", Value::Array(children));
    }
    Some(value)
}

fn schema_document(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let out = text_arg(args, "out").ok_or_else(|| ToolError::InvalidArgs("`out` (the HTML file to write) is required".into()))?;
    let overwrite = match args.get("overwrite") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("overwrite is true or false".into())),
    };
    let mut options = DocOptions { title: text_arg(args, "title").map(str::to_owned), ..DocOptions::default() };
    if let Some(v) = args.get("depth").filter(|v| !v.is_null()) {
        options.depth = v
            .as_u64()
            .filter(|d| (1..=4).contains(d))
            .and_then(|d| usize::try_from(d).ok())
            .ok_or_else(|| ToolError::InvalidArgs("depth is a number from 1 to 4".into()))?;
    }
    // Looked at as it was named: resolving it (which the root confinement does) would follow a link to what it leads to.
    let named = match a.root() {
        Some(root) => root.join(out),
        None => std::path::PathBuf::from(out),
    };
    if std::fs::symlink_metadata(&named).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("{out} is a symbolic link, and is not written through"));
    }
    let target = a.confinement.resolve_write(out)?;
    if target.exists() && !overwrite {
        return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
    }
    let (source, model) = model(a, args)?;
    // Never write the documentation over what it documents.
    let same = |location: &str| target.canonicalize().ok().is_some_and(|t| Path::new(location).canonicalize().ok() == Some(t));
    if source.path.as_deref().is_some_and(|p| same(&p.to_string_lossy())) || model.locations.iter().any(|l| same(l)) {
        return fail(format!("{} is one of the files being documented", target.display()));
    }
    let done = documentation(&model.set, &options);
    let written =
        xmlcraft_platform::files::write_file(&target, done.html.as_bytes()).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    let warnings: Vec<&str> = written.not_flushed.as_deref().into_iter().collect();
    json_result(json!({
        "written": target.display().to_string(),
        "bytes": done.html.len(),
        "components": done.components,
        "diagrams": done.diagrams,
        "omitted": done.omitted,
        "schema_documents": model.locations,
        "problems": model.problems,
        "warnings": warnings,
    }))
}

fn info_at_position(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    if !["line", "column", "offset"].iter().any(|k| args.get(*k).is_some_and(|v| !v.is_null())) {
        return Err(ToolError::InvalidArgs("give the place: `line` and `column`, or `offset`".into()));
    }
    let (source, model) = model(a, args)?;
    let buffer = Buffer::from_text(&source.text);
    let offset = position_arg(&source.text, &buffer, args)?;
    let buffers = Buffers::of(&model);
    let mut value = match info_at(&model, &source.text, offset, model.own.then_some(0)) {
        Ok(found) => facts_json(&found, &buffers, &model),
        Err(why) => json!({ "found": false, "reason": why.to_string() }),
    };
    if let Some(map) = value.as_object_mut() {
        map.insert("schema_documents".into(), json!(model.locations));
        map.insert("problems".into(), json!(model.problems));
        map.insert("lossy".into(), json!(source.lossy));
    }
    json_result(value)
}

/// `{file, line, column}` of a place of a schema document; the file is null for a schema that was given as text.
fn place_json(place: Option<&Place>, buffers: &Buffers, model: &SchemaModel) -> Option<Value> {
    let place = place?;
    let (line, column) = position_json(buffers.0.get(place.document)?, place.start);
    let file = model.locations.get(place.document).filter(|l| !l.is_empty());
    Some(json!({ "file": file, "line": line, "column": column }))
}

/// Put what there is into an object: nothing for what is empty or not known.
fn with_known(mut value: Value, fields: Vec<(&str, Value)>) -> Value {
    if let Some(map) = value.as_object_mut() {
        for (key, v) in fields {
            let empty = match &v {
                Value::Null | Value::Bool(false) => true,
                Value::Array(a) => a.is_empty(),
                _ => false,
            };
            if !empty {
                map.insert(key.to_owned(), v);
            }
        }
    }
    value
}

fn facts_json(found: &SchemaInfo, buffers: &Buffers, model: &SchemaModel) -> Value {
    let info = &found.info;
    let place = |p: &Option<Place>| place_json(p.as_ref(), buffers, model).unwrap_or(Value::Null);
    let bases: Vec<Value> = info
        .bases
        .iter()
        .map(|b| {
            with_known(
                json!({ "name": b.name }),
                vec![
                    ("derivation", json!(b.derivation)),
                    ("builtin", json!(b.builtin)),
                    ("missing", json!(b.missing)),
                    ("declaration", place(&b.declaration)),
                ],
            )
        })
        .collect();
    let facets: Vec<Value> = info
        .facets
        .iter()
        .map(|f| {
            with_known(
                json!({ "name": f.name, "value": f.value, "from": f.from }),
                vec![("fixed", json!(f.fixed)), ("declaration", place(&f.declaration))],
            )
        })
        .collect();
    let attributes: Vec<Value> = info
        .attributes
        .iter()
        .map(|a| {
            let mut value = with_known(
                json!({ "name": a.name, "type": a.type_label, "required": a.required }),
                vec![("namespace", json!(a.namespace)), ("declaration", place(&a.declaration))],
            );
            if let (Some((key, v)), Some(map)) = (&a.value, value.as_object_mut()) {
                map.insert((*key).to_owned(), json!(v));
            }
            value
        })
        .collect();
    let notes: Vec<Value> = info.notes.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect();
    let component = model.set.component(found.component);
    with_known(
        json!({
            "found": true,
            "kind": info.kind.name(),
            "name": info.name,
            "diagram": {
                "component": component.map(|c| json!({ "kind": c.kind.name(), "name": c.name.local, "namespace": c.name.namespace })),
                "selected": found.key,
            },
        }),
        vec![
            ("namespace", json!(info.namespace)),
            ("element", json!(found.element)),
            ("type", json!(info.type_label)),
            ("bases", json!(bases)),
            ("occurs", json!(info.occurs)),
            ("within", json!(info.within)),
            ("facets", json!(facets)),
            ("values", json!(info.values)),
            ("more_values", json!(info.more_values)),
            ("default", json!(info.default)),
            ("fixed", json!(info.fixed)),
            ("content", json!(info.content)),
            ("any_element", json!(info.any_element)),
            ("attributes", json!(attributes)),
            ("any_attribute", json!(info.any_attribute)),
            ("documentation", json!(info.documentation)),
            ("type_documentation", json!(info.type_documentation)),
            ("notes", json!(notes)),
            ("how", json!(found.how.iter().map(ToString::to_string).collect::<Vec<_>>())),
            ("declaration", place(&info.declaration)),
        ],
    )
}
