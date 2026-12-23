//! `diff_compare`, `diff_hunks`, `diff_folders` and `diff_merge`: two documents compared (as a list of differences, or side by side in
//! rows), two folders compared file by file, and a base with two versions merged.
//!
//! Each document is an open document (`id`), a file (`path`, through the root confinement) or `text`. Nothing is written: the merged
//! text is returned for the caller to open or save.

use serde_json::{Value, json};
use xmlcraft_diff::{
    Choice, Family, HunkKind, LineOptions, Row, Take, TreeOptions, Whitespace, compare_mixed, diff_lines, diff_words, merge_trees, merge3,
    side_by_side,
};
use xmlcraft_engine::compare::{Ignore, Mode};
use xmlcraft_engine::language::Language;
use xmlcraft_platform::folder_compare::{Options as FolderOptions, Status, compare_folders};
use xmlcraft_text::Buffer;

use crate::documents::{fail, json_result, position_json, source};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most differences one answer lists (the rest are counted).
const MAX_LISTED: usize = 1000;

fn document_schema(what: &str) -> Value {
    json!({
        "type": "object",
        "description": what,
        "properties": {
            "id": { "type": "integer", "minimum": 0, "description": "An open document" },
            "path": { "type": "string", "description": "A file to read" },
            "text": { "type": "string", "description": "The text itself" },
        },
        "additionalProperties": false
    })
}

fn option_properties() -> Value {
    json!({
        "format": { "type": "string", "enum": ["xml", "json", "yaml"], "description": "What the documents are written in (default: by the name of an open document or a file, else xml). It decides how a tree is read" },
        "mode": { "type": "string", "enum": ["auto", "lines", "tree"], "description": "lines: line by line, with the words that differ; tree: elements, attributes and text (XML) or objects, arrays and values (JSON, YAML) by their place; auto (default): a tree when both documents can be read as one, else lines" },
        "whitespace": { "type": "string", "enum": ["exact", "ends", "collapse", "all"], "description": "What counts as the same white space (default exact)" },
        "ignore_case": { "type": "boolean" },
        "ignore_blank_lines": { "type": "boolean", "description": "Lines mode: blank lines are not differences" },
        "ignore_comments": { "type": "boolean", "description": "Tree mode, XML" },
        "ignore_processing_instructions": { "type": "boolean", "description": "Tree mode, XML" },
        "ignore_child_order": { "type": "boolean", "description": "Tree mode, XML: the children of an element may be in any order (the members of an object never matter)" },
        "numbers_by_value": { "type": "boolean", "description": "Tree mode, JSON and YAML: 1, 1.0 and 1e0 are the same number" },
        "ignore_prefixes": { "type": "boolean", "description": "Tree mode, XML: names are the same when their namespaces and local names are, whatever the prefixes" },
    })
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut compare = option_properties();
    let mut merge = option_properties();
    let mut hunks = option_properties();
    if let Some(h) = hunks.as_object_mut() {
        h.insert("old".into(), document_schema("The first document (the left side)"));
        h.insert("new".into(), document_schema("The second document (the right side)"));
    }
    if let (Some(c), Some(m)) = (compare.as_object_mut(), merge.as_object_mut()) {
        c.insert("old".into(), document_schema("The first document"));
        c.insert("new".into(), document_schema("The second document"));
        c.insert(
            "context".into(),
            json!({ "type": "integer", "minimum": 0, "maximum": 100, "description": "Lines mode: lines of context in the unified diff (default 3)" }),
        );
        for key in ["base", "ours", "theirs"] {
            m.insert(key.into(), document_schema("One of the three documents"));
        }
        m.insert(
            "conflicts".into(),
            json!({ "type": "string", "enum": ["markers", "ours", "theirs", "both", "base"], "description": "What to write for a conflict (default markers: <<<<<<< ours, ||||||| base, =======, >>>>>>> theirs)" }),
        );
        m.insert(
            "resolve".into(),
            json!({ "type": "array", "maxItems": 10000, "items": { "type": "string", "enum": ["markers", "ours", "theirs", "both", "base"] }, "description": "What to write for each conflict, in order (the first item for the first conflict); conflicts past the list are written as `conflicts` says" }),
        );
        for key in ["ignore_comments", "ignore_processing_instructions", "ignore_child_order", "numbers_by_value", "ignore_prefixes"] {
            m.remove(key);
        }
        m.insert(
            "mode".into(),
            json!({ "type": "string", "enum": ["lines", "tree"], "description": "lines (default): line by line, a conflict marked in the text; tree: node by node (XML elements and attributes, JSON and YAML members and items)" }),
        );
    }
    vec![
        ToolDef {
            name: "diff_folders",
            title: "Compare two folders",
            description: "Compare the files under two folders (inside the root), matched by their place under each: `same` bytes, `equivalent` (other bytes, \
                          but no difference that counts: another encoding or line endings, or what the options ignore), `different` (with how many \
                          differences the documents have), `only_first`, `only_second` or `unread`. XML, HTML, JSON and YAML are compared as trees when both \
                          read as one (`mode` as for diff_compare), other text line by line, the rest byte for byte. Folders that start with a dot, \
                          node_modules and target are skipped and links are not followed. `entries` lists what is not the same (everything with `all`). \
                          Nothing is changed.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "first": { "type": "string", "description": "The first folder" },
                    "second": { "type": "string", "description": "The second folder" },
                    "glob": { "type": "string", "description": "File name patterns separated by `;` (default: every file)" },
                    "mode": { "type": "string", "enum": ["auto", "lines", "tree"], "description": "How two documents are compared (default auto)" },
                    "whitespace": { "type": "string", "enum": ["exact", "collapse"], "description": "What counts as the same white space (default exact)" },
                    "ignore_case": { "type": "boolean" },
                    "ignore_comments": { "type": "boolean", "description": "Tree mode, XML" },
                    "ignore_child_order": { "type": "boolean", "description": "Tree mode, XML" },
                    "numbers_by_value": { "type": "boolean", "description": "Tree mode, JSON and YAML" },
                    "ignore_prefixes": { "type": "boolean", "description": "Tree mode, XML" },
                    "all": { "type": "boolean", "description": "List the files that are the same too" },
                },
                "required": ["first", "second"],
                "additionalProperties": false,
            }),
            read_only: true,
            destructive: false,
            handler: diff_folders,
        },
        ToolDef {
            name: "diff_compare",
            title: "Compare two documents",
            description: "Compare two documents (open, files or text). In lines mode the answer lists the hunks (lines of each document, 1-based, the kind added, \
                          removed or changed, and for a change the words that differ) and a unified diff (line breaks are not compared: \
                          `line_breaks_differ` says that lines which are the same end differently); in tree mode it lists the differences of the trees \
                          (added, removed or changed, with a path - an XPath-like path for XML, a JSON Pointer for JSON and YAML - the line and column in \
                          each document and the values). Options say what counts as the same. Nothing is written.",
            input_schema: json!({ "type": "object", "properties": compare, "required": ["old", "new"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: diff_compare,
        },
        ToolDef {
            name: "diff_hunks",
            title: "Compare two documents side by side",
            description: "Compare two documents (open, files or text) as two texts side by side: `rows` pair the lines (1-based) of the old (left) and the new \
                          (right) document - equal, changed (with the parts of each line that differ, as 1-based columns and text), left_only or right_only - \
                          and `hunks` are the runs of rows that are not equal, with their rows and lines. In tree mode (auto, when both documents can be read \
                          as trees) a hunk is `significant` when a difference of the trees is in it; one that differs only in the text (white space between \
                          elements, a line broken elsewhere) is not, and `count` counts the significant hunks. Options as for diff_compare. Nothing is written.",
            input_schema: json!({ "type": "object", "properties": hunks, "required": ["old", "new"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: diff_hunks,
        },
        ToolDef {
            name: "diff_merge",
            title: "Merge two versions of a document",
            description: "Three-way merge: `base` and the two versions made from it, `ours` and `theirs`, line by line. Changes of only one version are taken; \
                          the same change in both is taken once; different changes to the same lines are conflicts, each written as `resolve` says for it (in \
                          order), else as `conflicts` says. Returns the merged `text`, the number of conflicts, how many are still marked (`unsettled`) and \
                          the lines they start on. With `mode` tree the documents (XML, JSON or YAML, one kind) are merged node by node instead: \
                          theirs' changes are made in ours as small edits, so changes of different nodes on one line do not meet and the result stays \
                          a document; a conflict is a node both changed, taken as `conflicts`/`resolve` say (ours, the default, theirs or base) and \
                          listed with its path and the three texts. `left_out` names what theirs changed that a tree does not hold (comments in JSON \
                          and YAML, the XML declaration and DOCTYPE): ours stays there. Nothing is written: open the text with doc_new or save it \
                          with doc_save.",
            input_schema: json!({ "type": "object", "properties": merge, "required": ["base", "ours", "theirs"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: diff_merge,
        },
    ]
}

fn flag(args: &Value, key: &str) -> Result<bool> {
    match args.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(ToolError::InvalidArgs(format!("{key} is true or false"))),
    }
}

fn whitespace(args: &Value) -> Result<Whitespace> {
    Ok(match args.get("whitespace").and_then(Value::as_str) {
        None | Some("exact") => Whitespace::Exact,
        Some("ends") => Whitespace::Ends,
        Some("collapse") => Whitespace::Collapse,
        Some("all") => Whitespace::All,
        Some(other) => return Err(ToolError::InvalidArgs(format!("whitespace is exact, ends, collapse or all, not {other:?}"))),
    })
}

fn line_options(args: &Value) -> Result<LineOptions> {
    Ok(LineOptions {
        whitespace: whitespace(args)?,
        ignore_case: flag(args, "ignore_case")?,
        ignore_blank_lines: flag(args, "ignore_blank_lines")?,
        ..LineOptions::default()
    })
}

fn tree_options(args: &Value) -> Result<TreeOptions> {
    Ok(TreeOptions {
        whitespace: whitespace(args)?,
        ignore_case: flag(args, "ignore_case")?,
        ignore_comments: flag(args, "ignore_comments")?,
        ignore_processing_instructions: flag(args, "ignore_processing_instructions")?,
        ignore_child_order: flag(args, "ignore_child_order")?,
        numbers_by_value: flag(args, "numbers_by_value")?,
        ignore_prefixes: flag(args, "ignore_prefixes")?,
        ..TreeOptions::default()
    })
}

fn family_of(language: Language) -> Family {
    match language {
        Language::Xml | Language::Html | Language::XQuery | Language::Dtd | Language::RelaxNgCompact => Family::Xml,
        Language::Json(_) | Language::Bson => Family::Json,
        Language::Yaml => Family::Yaml,
    }
}

fn document(a: &Automation, args: &Value, key: &str) -> Result<crate::documents::Source> {
    let item = args.get(key).ok_or_else(|| ToolError::InvalidArgs(format!("`{key}` is required")))?;
    if !item.is_object() {
        return Err(ToolError::InvalidArgs(format!("{key} is an object with an id, a path or text")));
    }
    source(a, item)
}

/// What the two documents are written in: the `format` argument for both, else each by its name (an open document or a file), else
/// that of the other, else XML.
fn formats_of(args: &Value, named: [Option<Family>; 2]) -> Result<(Family, Family)> {
    match args.get("format") {
        Some(Value::String(name)) => {
            let family = Family::parse(name).ok_or_else(|| ToolError::InvalidArgs(format!("format is xml, json or yaml, not {name:?}")))?;
            Ok((family, family))
        }
        Some(_) => Err(ToolError::InvalidArgs("format is xml, json or yaml".into())),
        None => Ok(match named {
            [Some(a), Some(b)] => (a, b),
            [Some(a), None] | [None, Some(a)] => (a, a),
            [None, None] => (Family::Xml, Family::Xml),
        }),
    }
}

fn family_name(family: Family) -> &'static str {
    match family {
        Family::Xml => "xml",
        Family::Json => "json",
        Family::Yaml => "yaml",
    }
}

fn place(buffer: &Buffer, offset: usize) -> Value {
    let (line, column) = position_json(buffer, offset.min(buffer.len()));
    json!({ "line": line, "column": column })
}

fn lines_json(first: usize, end: usize) -> Value {
    // 1-based, inclusive; an empty range (an addition) is null with the line it goes before.
    if end > first { json!({ "first": first + 1, "last": end }) } else { json!({ "first": null, "before": first + 1 }) }
}

/// The most files one `diff_folders` answer lists.
const MAX_ENTRIES: usize = 2000;

fn diff_folders(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let folder = |key: &str| {
        let named = args.get(key).and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs(format!("`{key}` is required")))?;
        crate::files_find::real_folder(a, named)
    };
    let (first, second) = (folder("first")?, folder("second")?);
    let mode = match args.get("mode").and_then(Value::as_str).unwrap_or("auto") {
        "auto" => Mode::Auto,
        "tree" => Mode::Tree,
        "lines" => Mode::Lines,
        other => return Err(ToolError::InvalidArgs(format!("mode is auto, lines or tree, not {other:?}"))),
    };
    let ignore = Ignore {
        whitespace: match args.get("whitespace").and_then(Value::as_str).unwrap_or("exact") {
            "exact" => false,
            "collapse" => true,
            other => return Err(ToolError::InvalidArgs(format!("whitespace is exact or collapse, not {other:?}"))),
        },
        case: flag(args, "ignore_case")?,
        comments: flag(args, "ignore_comments")?,
        child_order: flag(args, "ignore_child_order")?,
        numbers_by_value: flag(args, "numbers_by_value")?,
        prefixes: flag(args, "ignore_prefixes")?,
    };
    let glob = args.get("glob").and_then(Value::as_str).unwrap_or_default().to_owned();
    let all = flag(args, "all")?;
    let found = compare_folders(&first, &second, &FolderOptions { glob, mode, ignore, ..FolderOptions::default() })
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    let listed = || found.entries.iter().filter(|e| all || e.status != Status::Same);
    let entries: Vec<Value> = listed()
        .take(MAX_ENTRIES)
        .map(|e| json!({ "path": e.path, "status": e.status.name(), "differences": e.differences, "note": e.note }))
        .collect();
    let count = |status| found.count(status);
    json_result(json!({
        "same": count(Status::Same),
        "equivalent": count(Status::Equivalent),
        "different": count(Status::Different),
        "only_first": count(Status::OnlyFirst),
        "only_second": count(Status::OnlySecond),
        "unread": count(Status::Unread),
        "truncated": found.truncated || listed().count() > MAX_ENTRIES,
        "unreadable_folders": found.unreadable,
        "entries": entries,
    }))
}

fn diff_compare(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (old, new) = (document(a, args, "old")?, document(a, args, "new")?);
    let by_name = |key: &str, d: &crate::documents::Source| args[key].get("text").is_none().then(|| family_of(d.language));
    let (old_family, new_family) = formats_of(args, [by_name("old", &old), by_name("new", &new)])?;
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("auto");
    if !matches!(mode, "auto" | "lines" | "tree") {
        return Err(ToolError::InvalidArgs(format!("mode is auto, lines or tree, not {mode:?}")));
    }
    let tree_options = tree_options(args)?;
    let line_options = line_options(args)?;
    if mode != "lines" {
        match compare_mixed(&old.text, old_family, &new.text, new_family, &tree_options) {
            Ok(changes) => {
                let (old_buffer, new_buffer) = (Buffer::from_text(&old.text), Buffer::from_text(&new.text));
                let listed: Vec<Value> = changes
                    .iter()
                    .take(MAX_LISTED)
                    .map(|c| {
                        let kind = match c.kind {
                            xmlcraft_diff::ChangeKind::Added => "added",
                            xmlcraft_diff::ChangeKind::Removed => "removed",
                            xmlcraft_diff::ChangeKind::Changed => "changed",
                        };
                        json!({
                            "kind": kind,
                            "path": c.path,
                            "old": c.old.as_ref().map(|r| place(&old_buffer, r.start)),
                            "new": c.new.as_ref().map(|r| place(&new_buffer, r.start)),
                            "old_parent": place(&old_buffer, c.old_parent.start),
                            "new_parent": place(&new_buffer, c.new_parent.start),
                            "old_value": c.old_text,
                            "new_value": c.new_text,
                        })
                    })
                    .collect();
                return json_result(json!({
                    "mode": "tree",
                    "format": { "old": family_name(old_family), "new": family_name(new_family) },
                    "identical": changes.is_empty(),
                    "count": changes.len(),
                    "truncated": changes.len() > MAX_LISTED,
                    "changes": listed,
                }));
            }
            Err(e) if mode == "tree" => return fail(format!("a document cannot be compared as a tree: {e}")),
            Err(_) => {}
        }
    }
    let diff = diff_lines(&old.text, &new.text, &line_options);
    let context = args.get("context").and_then(Value::as_u64).map_or(Ok(3), |n| {
        usize::try_from(n).ok().filter(|n| *n <= 100).ok_or_else(|| ToolError::InvalidArgs("context is a whole number from 0 to 100".into()))
    })?;
    let hunks: Vec<Value> = diff
        .hunks
        .iter()
        .take(MAX_LISTED)
        .map(|h| {
            let kind = match h.kind() {
                HunkKind::Added => "added",
                HunkKind::Removed => "removed",
                HunkKind::Changed => "changed",
            };
            let mut hunk = json!({ "kind": kind, "old": lines_json(h.old.start, h.old.end), "new": lines_json(h.new.start, h.new.end) });
            // A change of one line to one line says which words.
            if h.old.len() == 1 && h.new.len() == 1 {
                let (o, n) = (old.text.get(diff.old_span(h)).unwrap_or_default(), new.text.get(diff.new_span(h)).unwrap_or_default());
                let (ow, nw) = diff_words(o, n);
                hunk["words"] = json!({
                    "old": ow.iter().map(|r| o.get(r.clone()).unwrap_or_default()).collect::<Vec<_>>(),
                    "new": nw.iter().map(|r| n.get(r.clone()).unwrap_or_default()).collect::<Vec<_>>(),
                });
            }
            hunk
        })
        .collect();
    let unified = diff.unified(&old.text, &new.text, "old", "new", context);
    json_result(json!({
        "mode": "lines",
        "identical": diff.is_identical(),
        "line_breaks_differ": diff.breaks_differ(&old.text, &new.text),
        "count": diff.hunks.len(),
        "truncated": diff.hunks.len() > MAX_LISTED,
        "hunks": hunks,
        "unified": unified,
    }))
}

fn diff_merge(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (base, ours, theirs) = (document(a, args, "base")?, document(a, args, "ours")?, document(a, args, "theirs")?);
    let choice_of = |key: &str, value: Option<&str>| -> Result<Choice> {
        Ok(match value {
            None | Some("markers") => Choice::Markers,
            Some("ours") => Choice::Ours,
            Some("theirs") => Choice::Theirs,
            Some("both") => Choice::Both,
            Some("base") => Choice::Base,
            Some(other) => return Err(ToolError::InvalidArgs(format!("{key} is markers, ours, theirs, both or base, not {other:?}"))),
        })
    };
    if args.get("conflicts").is_some_and(|v| !v.is_string()) {
        return Err(ToolError::InvalidArgs("conflicts is markers, ours, theirs, both or base".into()));
    }
    let tree = match args.get("mode") {
        None => false,
        Some(Value::String(m)) if m == "lines" => false,
        Some(Value::String(m)) if m == "tree" => true,
        Some(_) => return Err(ToolError::InvalidArgs("mode is lines or tree".into())),
    };
    let choice = choice_of("conflicts", args.get("conflicts").and_then(Value::as_str))?;
    let resolve: Vec<Choice> = match args.get("resolve") {
        None => Vec::new(),
        Some(Value::Array(items)) if items.len() <= xmlcraft_diff::MAX_MARKED => items
            .iter()
            .map(|item| match item {
                Value::String(s) => choice_of("each item of resolve", Some(s)),
                _ => Err(ToolError::InvalidArgs("each item of resolve is markers, ours, theirs, both or base".into())),
            })
            .collect::<Result<_>>()?,
        Some(_) => return Err(ToolError::InvalidArgs(format!("resolve is a list of at most {} choices", xmlcraft_diff::MAX_MARKED))),
    };
    if tree {
        return tree_merge(args, [&base, &ours, &theirs], choice, &resolve);
    }
    let merged = merge3(&base.text, &ours.text, &theirs.text, &line_options(args)?);
    let text = merged.render_with(&|n| resolve.get(n).copied().unwrap_or(choice));
    // The conflicts still marked in the text, by the line (1-based) they start on.
    let marked = xmlcraft_diff::conflicts_in(&text);
    let mut line = 1usize;
    let mut at = 0usize;
    let lines: Vec<usize> = marked
        .iter()
        .map(|c| {
            line += text.get(at..c.range.start).map_or(0, |t| t.matches('\n').count());
            at = c.range.start;
            line
        })
        .collect();
    let count = merged.conflict_count();
    json_result(json!({ "text": text, "conflicts": count, "clean": count == 0, "unsettled": marked.len(), "marked_lines": lines }))
}

/// `diff_merge` with `mode` tree.
fn tree_merge(args: &Value, documents: [&crate::documents::Source; 3], choice: Choice, resolve: &[Choice]) -> Result<Vec<Content>> {
    let take = |c: Choice| match c {
        Choice::Markers | Choice::Ours => Ok(Take::Ours),
        Choice::Theirs => Ok(Take::Theirs),
        Choice::Base => Ok(Take::Base),
        Choice::Both => Err(ToolError::InvalidArgs("a merge by tree takes ours, theirs or base for a conflict, not both".into())),
    };
    if args.get("whitespace").is_some() || args.get("ignore_case").is_some() || args.get("ignore_blank_lines").is_some() {
        return Err(ToolError::InvalidArgs("a merge by tree has no line options".into()));
    }
    let taken = take(choice)?;
    let resolve = resolve.iter().map(|c| take(*c)).collect::<Result<Vec<_>>>()?;
    let [base, ours, theirs] = documents;
    let by_name = |key: &str, d: &crate::documents::Source| args[key].get("text").is_none().then(|| family_of(d.language));
    let named = [by_name("base", base), by_name("ours", ours), by_name("theirs", theirs)];
    if args.get("format").is_none() && named.iter().flatten().collect::<Vec<_>>().windows(2).any(|w| w[0] != w[1]) {
        return fail("the documents are not of one kind: they are merged by lines".to_owned());
    }
    let (family, _) = formats_of(args, [named[1], named[0].or(named[2])])?;
    let merged = match merge_trees(&base.text, &ours.text, &theirs.text, family, &|n| resolve.get(n).copied().unwrap_or(taken)) {
        Ok(merged) => merged,
        Err(e) => return fail(format!("the documents cannot be merged by tree: {e}")),
    };
    let name = |t: Take| match t {
        Take::Ours => "ours",
        Take::Theirs => "theirs",
        Take::Base => "base",
    };
    let conflicts: Vec<Value> = merged
        .conflicts
        .iter()
        .map(|c| json!({ "path": c.path, "base": c.base, "ours": c.ours, "theirs": c.theirs, "taken": name(c.taken) }))
        .collect();
    json_result(json!({
        "mode": "tree",
        "text": merged.text,
        "conflicts": merged.conflict_count,
        "clean": merged.conflict_count == 0,
        "from_theirs": merged.from_theirs,
        "list": conflicts,
        "left_out": merged.left_out,
    }))
}

/// The most rows one `diff_hunks` answer lists (the hunks are listed up to [`MAX_LISTED`]).
const MAX_ROWS: usize = 5000;

/// The parts of a line that differ, as 1-based columns (characters, as everywhere else) with their text.
fn parts_json(line: &str, parts: &[std::ops::Range<usize>]) -> Value {
    parts
        .iter()
        .filter_map(|p| {
            let text = line.get(p.clone())?;
            let column = line.get(..p.start)?.chars().count() + 1;
            Some(json!({ "column": column, "length": text.chars().count(), "text": text }))
        })
        .collect()
}

fn diff_hunks(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (old, new) = (document(a, args, "old")?, document(a, args, "new")?);
    let by_name = |key: &str, d: &crate::documents::Source| args[key].get("text").is_none().then(|| family_of(d.language));
    let (old_family, new_family) = formats_of(args, [by_name("old", &old), by_name("new", &new)])?;
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("auto");
    if !matches!(mode, "auto" | "lines" | "tree") {
        return Err(ToolError::InvalidArgs(format!("mode is auto, lines or tree, not {mode:?}")));
    }
    let (tree_options, line_options) = (tree_options(args)?, line_options(args)?);
    let mut aligned = side_by_side(&old.text, &new.text, &line_options);
    if aligned.too_large {
        return fail(format!("a document has more than {} lines: too many to put side by side", xmlcraft_diff::MAX_LINES));
    }
    let mut used = "lines";
    if mode != "lines" {
        match compare_mixed(&old.text, old_family, &new.text, new_family, &tree_options) {
            Ok(changes) => {
                let left: Vec<_> = changes.iter().filter_map(|c| c.old.clone()).collect();
                let right: Vec<_> = changes.iter().filter_map(|c| c.new.clone()).collect();
                aligned.mark(&left, &right);
                used = "tree";
            }
            Err(e) if mode == "tree" => return fail(format!("a document cannot be compared as a tree: {e}")),
            Err(_) => {}
        }
    }
    let line = |text: &str, lines: &[std::ops::Range<usize>], i: usize| lines.get(i).and_then(|r| text.get(r.clone())).unwrap_or_default().to_owned();
    let rows: Vec<Value> = aligned
        .rows
        .iter()
        .take(MAX_ROWS)
        .map(|row| match row {
            Row::Equal(l, r) => json!({ "kind": "equal", "left": l + 1, "right": r + 1 }),
            Row::LeftOnly(l) => json!({ "kind": "left_only", "left": l + 1, "text": line(&old.text, &aligned.left_lines, *l) }),
            Row::RightOnly(r) => json!({ "kind": "right_only", "right": r + 1, "text": line(&new.text, &aligned.right_lines, *r) }),
            Row::Changed { left, right, left_parts, right_parts } => {
                let (lt, rt) = (line(&old.text, &aligned.left_lines, *left), line(&new.text, &aligned.right_lines, *right));
                json!({
                    "kind": "changed",
                    "left": left + 1,
                    "right": right + 1,
                    "left_text": lt,
                    "right_text": rt,
                    "left_parts": parts_json(&lt, left_parts),
                    "right_parts": parts_json(&rt, right_parts),
                })
            }
        })
        .collect();
    let hunks: Vec<Value> = aligned
        .hunks
        .iter()
        .take(MAX_LISTED)
        .map(|h| {
            let kind = match (h.left.is_empty(), h.right.is_empty()) {
                (true, _) => "added",
                (_, true) => "removed",
                _ => "changed",
            };
            json!({
                "kind": kind,
                "rows": { "first": h.first_row + 1, "last": h.last_row + 1 },
                "left": lines_json(h.left.start, h.left.end),
                "right": lines_json(h.right.start, h.right.end),
                "significant": h.significant,
            })
        })
        .collect();
    json_result(json!({
        "mode": used,
        "identical": aligned.significant_count() == 0,
        "line_breaks_differ": aligned.breaks_differ,
        "count": aligned.significant_count(),
        "hunk_count": aligned.hunks.len(),
        "row_count": aligned.rows.len(),
        "truncated": aligned.rows.len() > MAX_ROWS || aligned.hunks.len() > MAX_LISTED,
        "words_skipped": aligned.words_skipped,
        "hunks": hunks,
        "rows": rows,
    }))
}
