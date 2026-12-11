//! `files_replace`: Replace in Files. The matches of a search across the files under a folder (inside the root) replaced, with the same
//! implementation as the Search tool window (`xmlcraft_platform::replace`). Without `apply` it only says what would change. A document open
//! in this session is changed in its buffer (one undoable step, left unsaved), never on disk; every other file is written only if the
//! root confinement allows writing it.

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_editor::find::Query;
use xmlcraft_platform::replace::{MAX_REPLACEMENTS, Request, Scope, replace_in_files};
use xmlcraft_platform::search::{OpenText, Options, is_under, real_path};

use crate::documents::{json_result, text_arg};
use crate::files_find::flag;
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most changes listed (the counts are always complete).
const LISTED: usize = 500;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "files_replace",
        title: "Replace in Files",
        description: "Replace `pattern` (text, or a regular expression with `regex`) by `replacement` in the text files under a folder (inside the root), \
                      optionally only files whose names fit `glob` (`*.xml;*.xsd`); the files are those `files_find` searches. Without `apply` (the default) \
                      nothing is changed: the files are listed with each change (`before` and `after`) and the counts. With `apply: true` the files are \
                      written (atomically, in their own encoding, byte-order mark and line endings, every byte outside the matches kept), except a \
                      document open in this session, which is changed in its buffer as one undoable step and left unsaved. The replacement is literal, \
                      except in a regular-expression search: `$1` or `${1}` is a group (write `${1}x` when a letter or digit follows: `$1x` names a group \
                      `1x`), `${name}` a named group, `$0` the whole match, `$$` a dollar sign; a group that does not exist is empty, and `\\n` is not a \
                      line break. A file is skipped, untouched, and listed with the reason when it changed on disk while it was being replaced in, a \
                      character cannot be written in its encoding, it has more than 10000 matches or too much replacement text, or it may not be written \
                      (outside the root); the others go on (a preview reports the same, short of a change on disk). At most 100000 replacements in all. \
                      Not promised: a program that writes a file in the moment between the last check (identity, size, times and bytes) and the \
                      rename can still have its write replaced.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "folder": { "type": "string", "description": "The folder whose files are changed" },
                "pattern": { "type": "string", "description": "The text or regular expression to find" },
                "replacement": { "type": "string", "description": "What each match becomes (see the description for `$1`, `${name}`, `$0` and `$$`)" },
                "regex": { "type": "boolean", "description": "The pattern is a regular expression (default false)" },
                "case_sensitive": { "type": "boolean", "description": "Default true" },
                "whole_word": { "type": "boolean", "description": "A match must start and end at a word boundary (default false)" },
                "glob": { "type": "string", "description": "File name patterns separated by `;` (default: every file)" },
                "apply": { "type": "boolean", "description": "Change the files and documents (default false: only list what would change)" },
                "max_files": { "type": "integer", "minimum": 1, "maximum": 5000, "description": "The most files looked at (default 5000)" },
            },
            "required": ["folder", "pattern", "replacement"],
            "additionalProperties": false,
        }),
        read_only: false,
        destructive: true,
        handler: files_replace,
    }]
}

fn files_replace(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let folder = text_arg(args, "folder").ok_or_else(|| ToolError::InvalidArgs("`folder` is required".into()))?;
    let pattern = text_arg(args, "pattern").ok_or_else(|| ToolError::InvalidArgs("`pattern` is required".into()))?;
    let replacement = text_arg(args, "replacement").ok_or_else(|| ToolError::InvalidArgs("`replacement` is required".into()))?;
    let max_files = match args.get("max_files") {
        None => 5_000,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=5_000).contains(n))
            .ok_or_else(|| ToolError::InvalidArgs("max_files is a whole number from 1 to 5000".into()))?,
    };
    let query = Query {
        pattern: pattern.to_owned(),
        regex: flag(args, "regex", false)?,
        case_sensitive: flag(args, "case_sensitive", true)?,
        whole_word: flag(args, "whole_word", false)?,
    };
    let apply = flag(args, "apply", false)?;
    let given = a.confinement.resolve_read(folder)?;
    // `.` is resolved to nothing lexically: it is the working folder.
    let given = if given.as_os_str().is_empty() { std::path::PathBuf::from(".") } else { given };
    if !given.is_dir() {
        return Err(ToolError::Failed(format!("{folder}: not a folder")));
    }
    // By its real path, so that the files walked and the open documents are compared however they were spelled.
    let real = real_path(&given);
    let mut options = Options::new(query);
    options.max_files = max_files;
    options.max_hits = LISTED;
    if let Some(glob) = text_arg(args, "glob") {
        options.glob = glob.to_owned();
    }
    // The documents of this session under the folder, by their real paths (a document opened as `./a.xml` is the file `a.xml` walked
    // in the folder `.`): their text is what is replaced in, and they are not written.
    options.open = a
        .session
        .documents()
        .iter()
        .filter_map(|doc| {
            let path = doc.path().filter(|p| is_under(p, &real))?;
            Some(OpenText::new(path.to_path_buf(), doc.editor().text(), doc.editor().settings().eol, doc.editor().state_id()))
        })
        .collect();
    let request = Request { folder: real.clone(), options, replacement: replacement.to_owned(), scope: Scope::All, apply };
    // Every file is written only where the root allows writing: also a file reached by walking (the confinement looks at where it really is).
    let confinement = &a.confinement;
    let may_write = |path: &Path| -> std::result::Result<(), String> {
        // Without a root every path may be written, whatever its bytes (a Unix name need not be UTF-8).
        if confinement.root().is_none() {
            return Ok(());
        }
        let spelled = path.to_str().ok_or("the path is not UTF-8, so the root cannot be checked")?;
        confinement.resolve_write(spelled).map(|_| ()).map_err(|e| e.to_string())
    };
    let mut done = replace_in_files(&request, &may_write).map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
    // The edits of the open documents, each as one step of its own undo history.
    let mut skipped_open = Vec::new();
    for file in &mut done.files {
        let Some(edits) = file.open.as_ref().filter(|_| apply) else { continue };
        let file_real = real_path(&file.path);
        let index = a.session.documents().iter().position(|d| d.path().is_some_and(|p| p == file.path || real_path(p) == file_real));
        let Some(doc) = index.and_then(|i| a.session.document_mut(i)) else {
            skipped_open.push(file.path.clone());
            continue;
        };
        if doc.editor().state_id() != edits.version || !doc.editor_mut().apply_edits(&edits.edits) {
            skipped_open.push(file.path.clone());
        }
    }
    let shown = |p: &Path| p.strip_prefix(&real).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let mut count = done.count;
    let files: Vec<Value> = done
        .files
        .iter()
        .filter(|f| !skipped_open.contains(&f.path))
        .map(|f| {
            json!({
                "path": shown(&f.path),
                "count": f.count,
                "open": f.is_open(),
                "written": f.written,
                "changes": f.changes.iter().map(|c| json!({ "line": c.line, "column": c.column, "before": c.before, "after": c.after })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut skipped: Vec<Value> = done.skipped.iter().map(|s| json!({ "path": shown(&s.path), "reason": s.why.to_string() })).collect();
    for path in &skipped_open {
        count = count.saturating_sub(done.files.iter().find(|f| &f.path == path).map_or(0, |f| f.count));
        skipped.push(json!({ "path": shown(path), "reason": "the open document changed while it was being replaced in" }));
    }
    json_result(json!({
        "folder": real.to_string_lossy(),
        "applied": apply,
        "replacements": count,
        "files_changed": files.len(),
        "files": files,
        "skipped": skipped,
        "searched": done.searched,
        "unsearched": done.unsearched,
        "truncated": done.truncated,
        "max_replacements": MAX_REPLACEMENTS,
    }))
}
