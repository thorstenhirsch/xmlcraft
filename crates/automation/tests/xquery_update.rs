//! `xquery_update`: an updating query previewed (a dry run, the default) and applied to an open document as one undo step, its
//! errors, and `xquery_eval` refusing an updating query.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

const DOC: &str = "<?xml version=\"1.0\"?>\r\n<list>\r\n  <item n=\"1\">tea</item>\r\n  <item n=\"2\">milk</item>\r\n</list>\r\n";
const QUERY: &str = "for $i in //item return replace value of node $i/@n with $i/@n * 10, \
                     insert node <item n=\"30\">honey</item> after //item[last()], rename node //item[1] as 'first'";

#[test]
fn a_dry_run_lists_the_changes_and_the_text_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::with_root(dir.path()).expect("root");
    std::fs::write(dir.path().join("d.xml"), DOC).expect("writes");
    let id = call(&mut a, "doc_open", json!({ "path": "d.xml" })).expect("opens")["id"].as_u64().expect("id");
    let r = call(&mut a, "xquery_update", json!({ "id": id, "query": QUERY })).expect("runs");
    assert_eq!((r["applied"].as_bool(), r["changed"].as_bool(), r["change_count"].as_u64()), (Some(false), Some(false), Some(4)), "{r}");
    let expected = "<?xml version=\"1.0\"?>\r\n<list>\r\n  <first n=\"10\">tea</first>\r\n  <item n=\"20\">milk</item>\r\n  \
                    <item n=\"30\">honey</item>\r\n</list>\r\n";
    assert_eq!(r["text"].as_str(), Some(expected));
    let first = &r["changes"][0];
    assert_eq!(
        (first["kind"].as_str(), first["path"].as_str(), first["line"].as_u64(), first["column"].as_u64()),
        (Some("replaceValue"), Some("/list[1]/item[1]/@n"), Some(3), Some(9)),
        "{r}"
    );
    assert_eq!((first["before"].as_str(), first["after"].as_str()), (Some("1"), Some("10")));
    assert!(r["changes"].as_array().is_some_and(|c| c.iter().any(|c| c["kind"] == "rename" && c["after"] == "first n=\"1\">tea</first")), "{r}");
    // (an excerpt shows the change's own edits: the rename, not the new value)
    // the document is as it was, and a text works the same way
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"].as_str(), Some(DOC));
    let t = call(&mut a, "xquery_update", json!({ "text": DOC, "query": QUERY })).expect("runs");
    assert_eq!(t["text"].as_str(), Some(expected));
}

#[test]
fn applying_changes_the_open_document_in_one_undo_step() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::with_root(dir.path()).expect("root");
    std::fs::write(dir.path().join("d.xml"), DOC).expect("writes");
    let id = call(&mut a, "doc_open", json!({ "path": "d.xml" })).expect("opens")["id"].as_u64().expect("id");
    let r = call(&mut a, "xquery_update", json!({ "id": id, "query": "delete node //item[1]", "apply": true })).expect("applies");
    assert_eq!((r["applied"].as_bool(), r["changed"].as_bool(), r["edits"].as_u64()), (Some(true), Some(true), Some(1)), "{r}");
    let after = "<?xml version=\"1.0\"?>\r\n<list>\r\n  <item n=\"2\">milk</item>\r\n</list>\r\n";
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"].as_str(), Some(after));
    call(&mut a, "doc_undo", json!({ "id": id })).expect("undo");
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"].as_str(), Some(DOC), "one undo takes it all back");
    // the file is not written
    assert_eq!(std::fs::read_to_string(dir.path().join("d.xml")).expect("reads"), DOC);
}

#[test]
fn errors_are_said_and_nothing_changes() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::with_root(dir.path()).expect("root");
    std::fs::write(dir.path().join("d.xml"), DOC).expect("writes");
    let id = call(&mut a, "doc_open", json!({ "path": "d.xml" })).expect("opens")["id"].as_u64().expect("id");
    let e = call(&mut a, "xquery_update", json!({ "id": id, "query": "rename node //item[1] as 'a', rename node //item[1] as 'b'", "apply": true }))
        .expect_err("XUDY0015");
    assert!(e.to_string().contains("XUDY0015") && e.to_string().contains("run error"), "{e}");
    assert_eq!(call(&mut a, "doc_text", json!({ "id": id })).expect("text")["text"].as_str(), Some(DOC));
    let e = call(&mut a, "xquery_update", json!({ "text": DOC, "query": "delete node //item", "apply": true })).expect_err("no id");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
    let e = call(&mut a, "xquery_update", json!({ "text": DOC, "query": "count(//item)" })).expect_err("not updating");
    assert!(e.to_string().contains("XMLC0008"), "{e}");
    let e = call(&mut a, "xquery_eval", json!({ "text": DOC, "query": "delete node //item" })).expect_err("updating");
    assert!(e.to_string().contains("XMLC0007"), "{e}");
    let e = call(&mut a, "xquery_update", json!({ "text": DOC, "query": "declare revalidation strict; delete node //item" })).expect_err("strict");
    assert!(e.to_string().contains("XUST0026"), "{e}");
    // a file outside the root stays out of reach
    let e = call(&mut a, "xquery_update", json!({ "path": "../outside.xml", "query": "delete node //item" })).expect_err("confined");
    assert!(!e.to_string().is_empty());
}

#[test]
fn copy_modify_runs_with_xquery_eval_and_changes_no_document() {
    let mut a = Automation::new();
    let r = call(&mut a, "xquery_eval", json!({ "text": DOC, "query": "copy $l := /list modify delete node $l/item[2] return count($l/item)" }))
        .expect("runs");
    assert_eq!(r["items"][0]["text"].as_str(), Some("1"), "{r}");
}
