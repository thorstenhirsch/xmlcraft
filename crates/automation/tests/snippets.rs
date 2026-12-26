//! `snippet_list` and `snippet_insert`, with the Tab of `doc_key` and `doc_type` moving between the stops.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    call(a, tool, args).unwrap_or_else(|e| panic!("{tool} failed: {e}"))
}

fn titles(listed: &Value) -> Vec<&str> {
    listed["snippets"].as_array().expect("snippets").iter().filter_map(|s| s["title"].as_str()).collect()
}

#[test]
fn the_list_fits_the_document_and_a_snippet_is_filled_in_stop_by_stop() {
    let mut a = Automation::new();
    let sheet = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\">\n  \n</xsl:stylesheet>\n";
    let listed = ok(&mut a, "snippet_list", json!({ "text": sheet }));
    assert_eq!(listed["scope"], "xslt", "{listed}");
    assert!(titles(&listed).contains(&"Template for a match") && titles(&listed).contains(&"Comment"), "{listed}");
    assert_eq!(ok(&mut a, "snippet_list", json!({ "text": "{}", "language": "json" }))["scope"], "json");

    let id = ok(&mut a, "doc_new", json!({ "text": sheet }))["id"].clone();
    let done = ok(&mut a, "snippet_insert", json!({ "id": id, "title": "Template for a match", "line": 2, "column": 3 }));
    assert_eq!(done["in_snippet"], true, "{done}");
    ok(&mut a, "doc_type", json!({ "id": id, "text": "item\tdone" }));
    let text = ok(&mut a, "doc_text", json!({ "id": id }))["text"].as_str().expect("text").to_owned();
    assert!(text.contains("\n  <xsl:template match=\"item\">\n    done\n  </xsl:template>\n"), "{text}");
    // The snippet is done with: Tab indents again.
    ok(&mut a, "doc_key", json!({ "id": id, "key": "Tab" }));
    let after = ok(&mut a, "doc_text", json!({ "id": id }))["text"].as_str().expect("text").to_owned();
    assert!(after.len() > text.len(), "{after}");
}

#[test]
fn a_name_typed_once_is_in_both_tags() {
    // (doc_type renames tags together as the window does: the two places of the stop must not be typed into twice.)
    let mut a = Automation::new();
    let id = ok(&mut a, "doc_new", json!({ "text": "<a>x</a>" }))["id"].clone();
    ok(&mut a, "doc_select", json!({ "id": id, "line": 1, "column": 4, "end_line": 1, "end_column": 5 }));
    ok(&mut a, "snippet_insert", json!({ "id": id, "title": "Element" }));
    ok(&mut a, "doc_type", json!({ "id": id, "text": "item" }));
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "<a><item>x</item></a>");
    ok(&mut a, "doc_key", json!({ "id": id, "key": "Tab" }));
    ok(&mut a, "doc_type", json!({ "id": id, "text": "!" }));
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "<a><item>x!</item></a>");
}

#[test]
fn the_users_own_snippets_are_read_within_the_root() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(
        dir.path().join("snippets.jsonc"),
        "// mine\n{\"snippets\": [{\"title\": \"Stamp\", \"for\": [\"xml\"], \"body\": \"<stamp at=\\\"${1:now}\\\"/>$0\"}, {\"title\": \"broken\"}]}\n",
    )
    .expect("write");
    let outside = tempfile::tempdir().expect("dir");
    std::fs::write(outside.path().join("other.jsonc"), "[]").expect("write");
    let mut a = Automation::with_root(dir.path()).expect("root");

    let listed = ok(&mut a, "snippet_list", json!({ "text": "<a/>", "own": "snippets.jsonc" }));
    assert_eq!((titles(&listed)[0], listed["snippets"][0]["own"].clone()), ("Stamp", json!(true)), "{listed}");
    assert_eq!(listed["problems"].as_array().expect("problems").len(), 1, "{listed}");

    let id = ok(&mut a, "doc_new", json!({ "text": "<a></a>" }))["id"].clone();
    ok(&mut a, "snippet_insert", json!({ "id": id, "title": "Stamp", "own": "snippets.jsonc", "line": 1, "column": 4 }));
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "<a><stamp at=\"now\"/></a>");
    let err = call(&mut a, "snippet_insert", json!({ "id": id, "title": "Stamp" })).expect_err("not without its file");
    assert!(err.to_string().contains("snippet_list"), "{err}");

    let away = outside.path().join("other.jsonc");
    let refused = call(&mut a, "snippet_list", json!({ "text": "<a/>", "own": away })).expect_err("outside the root");
    assert!(refused.to_string().contains("other.jsonc"), "{refused}");
}
