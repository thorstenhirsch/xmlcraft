//! `json_sort_keys`: sorting the keys of an open document (one undoable edit), a file or a text; YAML quick fixes through `doc_quick_fix`.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match call(a, tool, args) {
        Ok(v) => v,
        Err(e) => panic!("{tool}: {e}"),
    }
}

#[test]
fn an_open_document_is_sorted_as_one_undoable_edit_and_saves_its_line_endings() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("c.yaml");
    std::fs::write(&path, "z: 1\r\n# about b\r\nb:\r\n  d: 1\r\n  c: 2\r\na: 3").expect("writes");
    let mut a = Automation::new();
    let id = ok(&mut a, "doc_open", json!({ "path": path.to_str().expect("utf-8") }))["id"].clone();
    let sorted = ok(&mut a, "json_sort_keys", json!({ "id": id, "recursive": true }));
    assert_eq!(sorted["changed"], true, "{sorted}");
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "a: 3\r\n# about b\r\nb:\r\n  c: 2\r\n  d: 1\r\nz: 1");
    assert_eq!(ok(&mut a, "doc_undo", json!({ "id": id }))["done"], true);
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "z: 1\r\n# about b\r\nb:\r\n  d: 1\r\n  c: 2\r\na: 3");
    // At a place: only that mapping.
    let inner = ok(&mut a, "json_sort_keys", json!({ "id": id, "line": 4, "column": 3 }));
    assert_eq!(inner["changed"], true);
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "z: 1\r\n# about b\r\nb:\r\n  c: 2\r\n  d: 1\r\na: 3");
    // Sorted already: nothing changes.
    assert_eq!(ok(&mut a, "json_sort_keys", json!({ "id": id, "line": 4, "column": 3 }))["changed"], false);
}

#[test]
fn a_text_is_returned_sorted_and_refusals_say_why() {
    let mut a = Automation::new();
    let r = ok(&mut a, "json_sort_keys", json!({ "text": "{\n \"b\": 1, // b\n \"a\": 2\n}", "language": "jsonc" }));
    assert_eq!(r["text"], "{\n \"a\": 2,\n \"b\": 1 // b\n}", "{r}");
    // A line comment that would end up before the closing bracket on its line: refused.
    let comment = call(&mut a, "json_sort_keys", json!({ "text": "{\"b\": 1, // b\n \"a\": 2}", "language": "jsonc" }));
    assert!(matches!(&comment, Err(ToolError::Failed(m)) if m.contains("line comment")), "{comment:?}");
    let alias = call(&mut a, "json_sort_keys", json!({ "text": "z: &x 1\na: *x\n", "language": "yaml" }));
    assert!(matches!(&alias, Err(ToolError::Failed(m)) if m.contains("alias")), "{alias:?}");
    let broken = call(&mut a, "json_sort_keys", json!({ "text": "{\"b\": 1,,}", "language": "json" }));
    assert!(matches!(&broken, Err(ToolError::Failed(m)) if m.contains("line 1")), "{broken:?}");
    let xml = call(&mut a, "json_sort_keys", json!({ "text": "<a/>" }));
    assert!(matches!(xml, Err(ToolError::Failed(_))));
    let half = call(&mut a, "json_sort_keys", json!({ "text": "{}", "language": "json", "line": 1 }));
    assert!(matches!(half, Err(ToolError::InvalidArgs(_))));
}

#[test]
fn yaml_problems_get_their_quick_fixes() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("p.yaml");
    std::fs::write(&path, "path: \"C:\\path\\q\"\n").expect("writes");
    let mut a = Automation::new();
    let id = ok(&mut a, "doc_open", json!({ "path": path.to_str().expect("utf-8") }))["id"].clone();
    let listed = ok(&mut a, "doc_quick_fix", json!({ "id": id }));
    assert_eq!(listed["count"], 1, "{listed}");
    ok(&mut a, "doc_quick_fix", json!({ "id": id, "apply": 0 }));
    assert_eq!(ok(&mut a, "doc_text", json!({ "id": id }))["text"], "path: \"C:\\\\path\\\\q\"\n");
}

#[test]
fn keys_are_sorted_in_the_order_asked_for() {
    let mut a = Automation::new();
    let text = "{\"item10\": 1, \"Item3\": 2, \"item2\": 3}";
    let sorted =
        |a: &mut Automation, order: Value| ok(a, "json_sort_keys", json!({ "text": text, "language": "json", "order": order }))["text"].clone();
    let default = ok(&mut a, "json_sort_keys", json!({ "text": text, "language": "json" }))["text"].clone();
    assert_eq!(default, "{\"Item3\": 2, \"item10\": 1, \"item2\": 3}");
    assert_eq!(sorted(&mut a, json!("code_point")), "{\"Item3\": 2, \"item10\": 1, \"item2\": 3}");
    assert_eq!(sorted(&mut a, json!("natural")), "{\"Item3\": 2, \"item2\": 3, \"item10\": 1}");
    assert_eq!(sorted(&mut a, json!("ignore_case")), "{\"item10\": 1, \"item2\": 3, \"Item3\": 2}");
    for wrong in [json!("Natural"), json!(1)] {
        assert!(matches!(
            call(&mut a, "json_sort_keys", json!({ "text": text, "language": "json", "order": wrong })),
            Err(ToolError::InvalidArgs(_))
        ));
    }
}
