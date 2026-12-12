//! `files_replace`, through the tool table: a preview changes nothing, `apply` writes the files and changes an open document in its
//! buffer (one undo step, unsaved), and nothing outside the root is written, however it is reached.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, name: &str, args: Value) -> Result<Value, ToolError> {
    a.call(name, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("sub")).expect("dirs");
    std::fs::write(dir.path().join("a.xml"), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n").expect("writes");
    std::fs::write(dir.path().join("sub/c.xml"), "<c id=\"x2\"/>\n").expect("writes");
    dir
}

fn text(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).expect("reads")
}

#[test]
fn a_preview_lists_before_and_after_and_apply_writes_them() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let root = dir.path().to_str().expect("utf-8");
    let args = json!({ "folder": root, "pattern": r#"id="x(\d)""#, "replacement": "id=\"y${1}0\"", "regex": true, "glob": "*.xml" });
    let preview = call(&mut a, "files_replace", args.clone()).expect("runs");
    assert_eq!((preview["applied"].as_bool(), preview["replacements"].as_u64(), preview["files_changed"].as_u64()), (Some(false), Some(2), Some(2)));
    assert_eq!(preview["files"][0]["path"], "a.xml");
    assert_eq!(preview["files"][0]["changes"][0], json!({ "line": 2, "column": 6, "before": "id=\"x1\"", "after": "id=\"y10\"" }));
    assert_eq!(preview["files"][1]["written"], false);
    assert_eq!(text(&dir.path().join("a.xml")), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n", "a preview changes nothing");
    let mut apply = args;
    apply["apply"] = json!(true);
    let done = call(&mut a, "files_replace", apply).expect("runs");
    assert_eq!((done["replacements"].as_u64(), done["files"][1]["written"].as_bool()), (Some(2), Some(true)));
    assert_eq!(text(&dir.path().join("a.xml")), "<a>\r\n  <b id=\"y10\">old</b>\r\n</a>\r\n", "the CRLFs stay");
    assert_eq!(text(&dir.path().join("sub/c.xml")), "<c id=\"y20\"/>\n");
    // The same search now finds nothing.
    let again = call(&mut a, "files_find", json!({ "folder": root, "pattern": r#"id="x\d""#, "regex": true })).expect("runs");
    assert_eq!(again["hits"], 0);
}

#[test]
fn an_open_document_is_changed_in_its_buffer_as_one_undo_step_and_not_saved() {
    let dir = project();
    let path = dir.path().join("a.xml");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let id = call(&mut a, "doc_open", json!({ "path": path })).expect("opens")["id"].as_u64().expect("id");
    // An unsaved edit: the replace works on it, not on the file.
    call(&mut a, "doc_edit", json!({ "id": id, "edits": [{ "line": 2, "column": 14, "end_line": 2, "end_column": 17, "text": "old old" }] }))
        .expect("edits");
    let done = call(&mut a, "files_replace", json!({ "folder": dir.path(), "pattern": "old", "replacement": "new", "apply": true })).expect("runs");
    assert_eq!(
        (done["replacements"].as_u64(), done["files"][0]["open"].as_bool(), done["files"][0]["written"].as_bool()),
        (Some(2), Some(true), Some(false))
    );
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"], "<a>\r\n  <b id=\"x1\">new new</b>\r\n</a>\r\n");
    assert_eq!(text(&path), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n", "the file is not written");
    assert_eq!(call(&mut a, "doc_list", json!({})).expect("list")["documents"][0]["dirty"], true);
    call(&mut a, "doc_undo", json!({ "id": id })).expect("undoes");
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"], "<a>\r\n  <b id=\"x1\">old old</b>\r\n</a>\r\n", "one undo");
}

#[test]
fn nothing_outside_the_root_is_written() {
    let dir = project();
    let outside = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let refused = call(&mut a, "files_replace", json!({ "folder": outside.path(), "pattern": "old", "replacement": "new", "apply": true }));
    assert!(refused.is_err(), "a folder outside the root");
    assert!(
        call(&mut a, "files_replace", json!({ "folder": "../", "pattern": "old", "replacement": "new", "apply": true })).is_err(),
        "climbing out"
    );
    #[cfg(unix)]
    {
        // A link inside the root to a folder outside, and one to a file outside: neither is a way out.
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).expect("links");
        std::os::unix::fs::symlink(outside.path().join("a.xml"), dir.path().join("link.xml")).expect("links");
        let through = call(&mut a, "files_replace", json!({ "folder": "out", "pattern": "old", "replacement": "new", "apply": true }));
        assert!(through.is_err(), "the folder resolves outside the root: {through:?}");
        assert!(call(&mut a, "files_find", json!({ "folder": "out", "pattern": "old" })).is_err(), "files_find: the same");
        let walked = call(&mut a, "files_replace", json!({ "folder": ".", "pattern": "old", "replacement": "new", "apply": true })).expect("runs");
        assert_eq!(walked["replacements"], 1, "only a.xml inside the root: the links are not followed");
    }
    assert_eq!(text(&outside.path().join("a.xml")), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n");
}

#[test]
fn what_cannot_be_replaced_is_refused_or_reported() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let root = dir.path().to_str().expect("utf-8");
    assert!(matches!(call(&mut a, "files_replace", json!({ "folder": root, "pattern": "", "replacement": "x" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        call(&mut a, "files_replace", json!({ "folder": root, "pattern": "(", "regex": true, "replacement": "x" })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(
        matches!(call(&mut a, "files_replace", json!({ "folder": root, "pattern": "x" })), Err(ToolError::InvalidArgs(_))),
        "a replacement is required"
    );
    assert!(matches!(
        call(&mut a, "files_replace", json!({ "folder": root, "pattern": "x", "replacement": "y", "max_files": 0 })),
        Err(ToolError::InvalidArgs(_))
    ));
    // A character the file's encoding cannot hold: that file is reported and left as it was.
    std::fs::write(dir.path().join("latin.xml"), b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>old</a>").expect("writes");
    let done = call(&mut a, "files_replace", json!({ "folder": root, "pattern": "old", "replacement": "\u{8336}", "apply": true })).expect("runs");
    assert_eq!(done["skipped"][0]["path"], "latin.xml", "{done}");
    assert!(done["skipped"][0]["reason"].as_str().is_some_and(|r| r.contains("U+8336")), "{done}");
    assert_eq!(std::fs::read(dir.path().join("latin.xml")).expect("reads"), b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>old</a>");
    assert_eq!(done["replacements"], 1, "a.xml was written all the same");
}

/// However the open document's path and the folder are spelled (relative with `.`, absolute, through `..` or a link), the open document is
/// the file walked: it is changed in its buffer and its file is not written. (The only test here that sets the working folder; the
/// others use absolute or root-relative paths.)
#[cfg(unix)]
#[test]
fn an_open_document_is_known_however_its_path_and_the_folder_are_spelled() {
    let saved = "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n";
    let dir = project();
    let real = std::fs::canonicalize(dir.path()).expect("real");
    let alias = tempfile::tempdir().expect("dir");
    std::os::unix::fs::symlink(&real, alias.path().join("link")).expect("links");
    let link = alias.path().join("link");
    let cwd = std::env::current_dir().expect("cwd");
    std::env::set_current_dir(&real).expect("cd");
    let cases: [(String, String); 4] = [
        ("./a.xml".into(), ".".into()),
        (real.join("a.xml").to_string_lossy().into(), ".".into()),
        (link.join("sub/../a.xml").to_string_lossy().into(), real.to_string_lossy().into()),
        ("a.xml".into(), link.to_string_lossy().into()),
    ];
    let mut failures = Vec::new();
    for (open, folder) in &cases {
        let mut a = Automation::new();
        let id = call(&mut a, "doc_open", json!({ "path": open })).expect("opens")["id"].as_u64().expect("id");
        let done = call(&mut a, "files_replace", json!({ "folder": folder, "pattern": "old", "replacement": "new", "apply": true }));
        let in_buffer = call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"] == "<a>\r\n  <b id=\"x1\">new</b>\r\n</a>\r\n";
        let file_kept = text(&real.join("a.xml")) == saved;
        if !(in_buffer && file_kept) {
            failures.push(format!("open {open}, folder {folder}: buffer changed {in_buffer}, file kept {file_kept}: {done:?}"));
        }
        std::fs::write(real.join("a.xml"), saved).expect("restores");
    }
    std::env::set_current_dir(cwd).expect("cd back");
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A folder must exist as it is spelled: `missing/..` is not the folder `missing` would sit in (lexically it is), so nothing is previewed
/// or replaced there, with or without a root; `sub/..` with `sub` there, and `.`, are folders.
#[test]
fn a_folder_that_does_not_exist_as_spelled_is_refused() {
    let saved = "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n";
    let dir = project();
    let missing = dir.path().join("missing").join("..");
    let through_sub = dir.path().join("sub").join("..");
    let mut free = Automation::new();
    let mut rooted = Automation::with_root(dir.path()).expect("root");
    // On Windows the path layer itself collapses `missing\..` before it looks at the disk, so there that spelling means the folder it
    // started from and is accepted; the rule (the folder is what the spelling means on that system) is the same.
    #[cfg(unix)]
    {
        use std::path::Path;
        for apply in [false, true] {
            let args = |folder: &Path| json!({ "folder": folder, "pattern": "old", "replacement": "new", "apply": apply });
            assert!(call(&mut free, "files_replace", args(&missing)).is_err(), "no root, apply {apply}");
            assert!(call(&mut rooted, "files_replace", args(Path::new("missing/.."))).is_err(), "root, apply {apply}");
            assert_eq!(text(&dir.path().join("a.xml")), saved);
        }
        assert!(call(&mut free, "files_find", json!({ "folder": missing, "pattern": "old" })).is_err(), "files_find too");
        assert!(call(&mut rooted, "files_find", json!({ "folder": "missing/..", "pattern": "old" })).is_err());
    }
    #[cfg(not(unix))]
    let _ = &missing;
    // Folders that are there, however spelled.
    let found = call(&mut free, "files_find", json!({ "folder": through_sub, "pattern": "old" })).expect("sub/.. is the folder");
    assert_eq!(found["hits"], 1);
    assert_eq!(call(&mut rooted, "files_find", json!({ "folder": ".", "pattern": "old" })).expect("the root")["hits"], 1);
    let done = call(&mut rooted, "files_replace", json!({ "folder": "sub/..", "pattern": "old", "replacement": "new", "apply": true }))
        .expect("sub/.. under the root");
    assert_eq!(done["replacements"], 1);
    assert_eq!(text(&dir.path().join("a.xml")), saved.replace("old", "new"));
}

/// `link/..` reaches the folder the link points into, not the one it sits in: refused rather than guessed.
#[cfg(unix)]
#[test]
fn dot_dot_after_a_link_is_refused() {
    let dir = project();
    let elsewhere = project();
    std::os::unix::fs::symlink(elsewhere.path().join("sub"), dir.path().join("link")).expect("links");
    let mut free = Automation::new();
    let folder = dir.path().join("link").join("..");
    let refused = call(&mut free, "files_replace", json!({ "folder": folder, "pattern": "old", "replacement": "new", "apply": true }));
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(text(&dir.path().join("a.xml")), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n");
    assert_eq!(text(&elsewhere.path().join("a.xml")), "<a>\r\n  <b id=\"x1\">old</b>\r\n</a>\r\n");
}
