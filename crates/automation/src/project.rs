//! The project tools: a folder (inside the root) worked with as a whole, with the same implementation as the Project panel
//! (`xmlcraft_platform::project`): its files listed, every file the engine checks validated, and the declarations of its schemas found by
//! name. Files and folders are made, renamed, moved and deleted as the panel does it (`xmlcraft_platform::project_ops`); the other tools
//! change nothing.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use xmlcraft_engine::declarations::{DeclQuery, KindFilter};
use xmlcraft_platform::project::{CheckOptions, EntryKind, SchemaOptions, check_folder, index_schemas, is_checked, list_tree};
use xmlcraft_platform::project_ops::{self, New, Trash, Under};
use xmlcraft_platform::search::OpenText;

use crate::documents::{json_result, severity_name, text_arg};
use crate::files_find::{flag, real_folder};
use crate::tools::ToolDef;
use crate::validate::resolver_factory;
use crate::{Automation, Content, Result, ToolError};

/// The most files with problems one check lists, and the most problems in all.
const MAX_LISTED_FILES: usize = 500;
const MAX_LISTED_PROBLEMS: usize = 2_000;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "project_new",
            title: "Make a new file or folder",
            description: "Make an empty file or a folder called `name` in `folder` (inside the root). Nothing that is there is \
                          replaced. Returns its path.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "The folder to make it in" },
                    "name": { "type": "string", "description": "The name: one part of a path" },
                    "kind": { "type": "string", "enum": ["file", "folder"], "description": "What to make (default file)" },
                },
                "required": ["folder", "name"],
                "additionalProperties": false,
            }),
            read_only: false,
            destructive: false,
            handler: project_new,
        },
        ToolDef {
            name: "project_move",
            title: "Rename or move a file or folder",
            description: "Give the file or folder at `path` another `name`, move it `to` another folder, or both (inside the root). \
                          Nothing that is there is replaced, and links are not followed. Open documents keep their text, unsaved \
                          changes and undo history under the new path. Returns the new path and the ids of those documents.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The file or folder" },
                    "name": { "type": "string", "description": "Its new name" },
                    "to": { "type": "string", "description": "The folder to move it into" },
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
            read_only: false,
            destructive: true,
            handler: project_move,
        },
        ToolDef {
            name: "project_delete",
            title: "Delete a file or folder",
            description: "Move the file or folder at `path` (inside the root) to the Trash (macOS and freedesktop desktops). With \
                          `permanent`, delete it for good instead; this is needed where no Trash can take it. Open documents stay \
                          open; their ids are returned.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The file or folder" },
                    "permanent": { "type": "boolean", "description": "Delete for good, not into the Trash (default false)" },
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
            read_only: false,
            destructive: true,
            handler: project_delete,
        },
        ToolDef {
            name: "project_files",
            title: "List the files of a folder",
            description: "The files and folders under a folder (inside the root), folder by folder, to `depth` levels and at most \
                          `max_entries`, with their paths relative to the folder. Names that start with a dot and symbolic links are left \
                          out; node_modules and target are listed but not entered. `checked` says a file is one `project_validate` reads. \
                          `truncated` says there is more than is listed.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "The folder" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 32, "description": "How many levels of folders (default 4)" },
                    "max_entries": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "The most entries listed (default 1000)" },
                },
                "required": ["folder"],
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: project_files,
        },
        ToolDef {
            name: "project_validate",
            title: "Validate Project",
            description: "Check every file of a folder (inside the root) that the engine checks (XML and its vocabularies, XSD, DTD, JSON, \
                          YAML, BSON, HTML, XQuery): its syntax, and the file against what it names (a DTD, an XML Schema, a JSON Schema, \
                          Schematron rules), found as `xml_validate` finds them (open documents, the bundled schemas, the catalogs, files \
                          inside the root; downloads only when the session works online). A schema is checked as a schema, a DTD file as a \
                          DTD. Open documents are checked as they are in the session. Names that start with a dot, node_modules, target \
                          and symbolic links are not entered. Returns the counts by status (valid, well_formed: no grammar named, invalid, \
                          not_well_formed, skipped) and the files with problems (all files with `all`), with positions (line and column \
                          from 1) and the other document a problem is in (`file`).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "The folder" },
                    "max_files": { "type": "integer", "minimum": 1, "maximum": 5000, "description": "The most files checked (default 500)" },
                    "max_problems_per_file": { "type": "integer", "minimum": 0, "maximum": 500, "description": "The most problems listed for a file (default 20); the counts are complete" },
                    "all": { "type": "boolean", "description": "List every file, not only those with problems (default false)" },
                },
                "required": ["folder"],
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: project_validate,
        },
        ToolDef {
            name: "project_find_in_schemas",
            title: "Find in Schemas",
            description: "Find the declaration of an element, attribute, type, group, entity or notation by name across the XSDs (also those \
                          in a WSDL) and DTDs under a folder (inside the root). `name` is the name or a part of it (case ignored unless \
                          `exact`), `{namespace}name` looks in one namespace, and an empty name lists every declaration. Returns the hits \
                          (exact names first, then global declarations) with path, line and column from 1, kind, namespace, whether it is \
                          global, and what it is declared inside. Open documents are read as they are in the session.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "The folder" },
                    "name": { "type": "string", "description": "The name, or part of it (empty: every declaration)" },
                    "kind": { "type": "string", "enum": KindFilter::NAMES, "description": "Only this kind (`type`: simple and complex types; `group`: groups and attribute groups); default any" },
                    "exact": { "type": "boolean", "description": "Only the name exactly, case included (default false)" },
                    "max_hits": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "The most hits listed (default 100)" },
                },
                "required": ["folder", "name"],
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: project_find_in_schemas,
        },
    ]
}

/// A whole number argument from `min` to `max` (`default` when not given).
fn number(args: &Value, key: &str, default: usize, min: usize, max: usize) -> Result<usize> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| ToolError::InvalidArgs(format!("{key} is a whole number from {min} to {max}"))),
    }
}

fn folder_arg(a: &Automation, args: &Value) -> Result<std::path::PathBuf> {
    let folder = text_arg(args, "folder").ok_or_else(|| ToolError::InvalidArgs("`folder` is required".into()))?;
    real_folder(a, folder)
}

/// The documents of this session that are files: read as they are, not as they were saved.
fn open_documents(a: &Automation) -> Vec<OpenText> {
    a.session
        .documents()
        .iter()
        .filter_map(|doc| {
            let path = doc.path()?;
            Some(OpenText::new(path.to_path_buf(), doc.editor().text(), doc.editor().settings().eol, doc.editor().state_id()))
        })
        .collect()
}

/// The `path` argument of a tool that changes it: judged by the confinement as a path that is written.
fn changed_path(a: &Automation, args: &Value) -> Result<PathBuf> {
    let path = text_arg(args, "path").ok_or_else(|| ToolError::InvalidArgs("`path` is required".to_owned()))?;
    let resolved = a.confinement.resolve_write(path)?;
    // (Without a root a relative path is kept as it is, and `a.xml` has no folder to speak of.)
    Ok(if resolved.is_relative() { Path::new(".").join(resolved) } else { resolved })
}

/// The folder nothing is moved out of: the root, or without one the top of the file system.
fn outermost(a: &Automation, path: &Path) -> Result<PathBuf> {
    if let Some(root) = a.confinement.root() {
        return Ok(root.to_path_buf());
    }
    let real = std::fs::canonicalize(path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
    Ok(real.ancestors().last().map(Path::to_path_buf).unwrap_or(real))
}

/// The documents of the session that are `path` or lie under it.
fn documents_under(a: &Automation, path: &Path) -> Vec<Under> {
    project_ops::files_under(path, a.session.documents().iter().filter_map(|d| d.path().map(|p| (d.id(), p))))
}

fn failed(path: &Path, why: &project_ops::OpError) -> ToolError {
    ToolError::Failed(format!("{}: {why}", path.display()))
}

fn project_new(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let folder = folder_arg(a, args)?;
    let name = text_arg(args, "name").ok_or_else(|| ToolError::InvalidArgs("`name` is required".to_owned()))?;
    let what = match text_arg(args, "kind") {
        None | Some("file") => New::File,
        Some("folder") => New::Folder,
        Some(_) => return Err(ToolError::InvalidArgs("`kind` is file or folder".to_owned())),
    };
    let root = outermost(a, &folder)?;
    let made = project_ops::create(&root, &folder, name, what).map_err(|e| failed(&folder.join(name), &e))?;
    json_result(json!({ "path": made.display().to_string() }))
}

fn project_move(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let path = changed_path(a, args)?;
    let name = text_arg(args, "name");
    let to = match text_arg(args, "to") {
        Some(folder) => Some(real_folder(a, folder)?),
        None => None,
    };
    if name.is_none() && to.is_none() {
        return Err(ToolError::InvalidArgs("give a new `name`, a folder to move it `to`, or both".to_owned()));
    }
    let open = documents_under(a, &path);
    // A file that is written by its name keeps its extension while it is open.
    if let Some(name) = name
        && path.extension() != Path::new(name).extension()
        && let Some(doc) = a.session.documents().iter().find(|d| d.path().is_some() && d.is_binary_backed() && open.iter().any(|u| u.id == d.id()))
    {
        return Err(ToolError::Failed(format!("{} is open as a binary file: close it before giving it another extension", doc.name())));
    }
    let root = outermost(a, &path)?;
    let moved = match (&to, name) {
        (Some(folder), name) => project_ops::move_into(&root, &path, folder, name),
        (None, Some(name)) => project_ops::rename(&root, &path, name),
        (None, None) => Ok(path.clone()),
    }
    .map_err(|e| failed(&path, &e))?;
    let mut documents = Vec::new();
    for under in &open {
        if let Some(doc) = a.session.position_of(under.id).and_then(|i| a.session.document_mut(i)) {
            doc.relocate(under.now_at(&moved));
            documents.push(under.id);
        }
    }
    json_result(json!({ "path": moved.display().to_string(), "documents": documents }))
}

fn project_delete(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let path = changed_path(a, args)?;
    let permanent = flag(args, "permanent", false)?;
    let trash = if permanent {
        None
    } else {
        let trash = Trash::system().filter(|t| t.reaches(&path));
        Some(trash.ok_or_else(|| ToolError::Failed(format!("{}: {}; pass `permanent: true`", path.display(), project_ops::OpError::NoTrash)))?)
    };
    let documents: Vec<u64> = documents_under(a, &path).iter().map(|u| u.id).collect();
    let root = outermost(a, &path)?;
    project_ops::delete(&root, &path, trash.as_ref()).map_err(|e| failed(&path, &e))?;
    json_result(json!({ "path": path.display().to_string(), "permanent": permanent, "documents": documents }))
}

fn project_files(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let depth = number(args, "depth", 4, 1, 32)?;
    let max = number(args, "max_entries", 1000, 1, 10_000)?;
    let real = folder_arg(a, args)?;
    let (entries, truncated, links) = list_tree(&real, depth, max).map_err(|e| ToolError::Failed(format!("{}: {e}", real.display())))?;
    let listed: Vec<Value> = entries
        .iter()
        .map(|e| {
            let is_folder = e.kind == EntryKind::Folder;
            let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            json!({ "path": e.relative, "kind": if is_folder { "folder" } else { "file" }, "checked": !is_folder && is_checked(&name) })
        })
        .collect();
    json_result(json!({
        "folder": real.to_string_lossy(),
        "entries": listed,
        "truncated": truncated,
        "links_skipped": links,
    }))
}

fn project_validate(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let max_files = number(args, "max_files", 500, 1, 5_000)?;
    let per_file = number(args, "max_problems_per_file", 20, 0, 500)?;
    let all = flag(args, "all", false)?;
    let real = folder_arg(a, args)?;
    let options = CheckOptions { max_files, max_problems_per_file: per_file, open: open_documents(a), ..CheckOptions::default() };
    let report = check_folder(&real, &options, resolver_factory(a), &AtomicBool::new(false), &mut |_, _, _| {});
    let mut listed_problems = 0usize;
    let mut cut = false;
    let mut files = Vec::new();
    for file in &report.files {
        let has_something = file.errors > 0 || file.warnings > 0 || matches!(file.status.name(), "skipped");
        if !all && !has_something {
            continue;
        }
        if files.len() >= MAX_LISTED_FILES {
            cut = true;
            break;
        }
        let room = MAX_LISTED_PROBLEMS.saturating_sub(listed_problems);
        cut |= file.problems.len() > room;
        let problems: Vec<Value> = file
            .problems
            .iter()
            .take(room)
            .map(|p| {
                json!({
                    "severity": severity_name(p.severity),
                    "code": p.code,
                    "message": p.message,
                    "line": p.at.map(|s| s.line),
                    "column": p.at.map(|s| s.column),
                    "end_line": p.at.map(|s| s.end_line),
                    "end_column": p.at.map(|s| s.end_column),
                    "file": p.file.as_deref().map(|f| shown_location(&real, f)),
                })
            })
            .collect();
        listed_problems += problems.len();
        files.push(json!({
            "path": file.relative,
            "status": file.status.name(),
            "reason": match &file.status { xmlcraft_platform::project::Status::Skipped(why) => Some(why.clone()), _ => None },
            "errors": file.errors,
            "warnings": file.warnings,
            "open": file.open,
            "problems": problems,
            "truncated": file.truncated,
        }));
    }
    json_result(json!({
        "folder": real.to_string_lossy(),
        "files_found": report.found,
        "files_checked": report.files.len(),
        "errors": report.errors(),
        "warnings": report.warnings(),
        "counts": {
            "valid": report.count("valid"),
            "well_formed": report.count("well_formed"),
            "invalid": report.count("invalid"),
            "not_well_formed": report.count("not_well_formed"),
            "skipped": report.count("skipped"),
        },
        "unreadable_folders": report.unreadable_folders,
        "truncated": report.truncated || cut,
        "files": files,
    }))
}

/// The other document a problem is in, relative to the folder when it is under it (a URI is as it is).
fn shown_location(root: &Path, location: &str) -> String {
    Path::new(location).strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| location.to_owned())
}

fn project_find_in_schemas(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let name = text_arg(args, "name").ok_or_else(|| ToolError::InvalidArgs("`name` is required".into()))?;
    if name.len() > 4096 {
        return Err(ToolError::InvalidArgs("`name` is longer than 4096 bytes".into()));
    }
    let kind = match args.get("kind").and_then(Value::as_str) {
        None => KindFilter::Any,
        Some(k) => KindFilter::from_name(k).ok_or_else(|| ToolError::InvalidArgs(format!("kind is one of {}", KindFilter::NAMES.join(", "))))?,
    };
    let exact = flag(args, "exact", false)?;
    let max = number(args, "max_hits", 100, 1, 1000)?;
    let real = folder_arg(a, args)?;
    let options = SchemaOptions { open: open_documents(a), ..SchemaOptions::default() };
    let index = index_schemas(&real, &options, &AtomicBool::new(false));
    let found = index.find(&DeclQuery { text: name.to_owned(), kind, exact }, max);
    let hits: Vec<Value> = found
        .hits
        .iter()
        .map(|(_, _, i)| {
            let d = &i.declaration;
            json!({
                "path": i.relative,
                "line": i.line,
                "column": i.column,
                "kind": d.kind.name(),
                "name": d.name,
                "namespace": d.namespace,
                "global": d.global,
                "container": d.container,
                "type": d.type_name,
            })
        })
        .collect();
    json_result(json!({
        "folder": real.to_string_lossy(),
        "files": index.files,
        "skipped": index.skipped,
        "declarations": index.declarations.len(),
        "total": found.total,
        "truncated": index.truncated || found.total > hits.len(),
        "hits": hits,
    }))
}
