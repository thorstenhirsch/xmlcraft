//! The `about` tool: the facts of the About window through the tool table.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("about", &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

#[test]
fn the_tool_says_what_xmlcraft_is_and_under_which_licences_it_carries_what() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let about = call(&mut a, json!({})).expect("about");
    assert_eq!(about["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(about["license"], "MIT OR Apache-2.0");
    assert!(about["repository"].as_str().is_some_and(|r| r.starts_with("https://")));
    assert!(about["contributors"].as_array().is_some_and(|c| !c.is_empty()));
    assert!(about["notice"].as_str().is_some_and(|n| n.contains("Third-party material")));
    let sets = about["schemas"].as_array().expect("schemas");
    let w3c = sets.iter().find(|s| s["name"] == "w3c").expect("w3c");
    assert_eq!(w3c["licence"], "W3C-20150513");
    assert!(w3c["files"].as_u64().is_some_and(|n| n > 10));
    assert!(w3c.get("file_list").is_none(), "the files are listed only when asked for");

    let listed = call(&mut a, json!({ "files": true })).expect("about");
    let files: Vec<&Value> =
        listed["schemas"].as_array().into_iter().flatten().flat_map(|s| s["file_list"].as_array().into_iter().flatten()).collect();
    assert!(files.iter().any(|f| f["path"] == "w3c/xmlschema/XMLSchema.xsd" && f["url"] == "https://www.w3.org/2001/XMLSchema.xsd"));
    assert!(call(&mut a, json!({ "files": "yes" })).is_err());
}
