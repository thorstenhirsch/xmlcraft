//! The project tools, through the tool table: a folder inside the root is listed, validated and searched for declarations; nothing
//! outside the root is read, and bad arguments are refused.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

const XS: &str = "http://www.w3.org/2001/XMLSchema";
const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(path, text).expect("writes");
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(
        root,
        "schema/order.xsd",
        &format!(
            "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"urn:o\" xmlns:o=\"urn:o\">\n  <xs:element name=\"order\" type=\"o:Order\"/>\n  <xs:complexType name=\"Order\">\n    <xs:sequence><xs:element name=\"id\" type=\"xs:int\"/></xs:sequence>\n  </xs:complexType>\n</xs:schema>\n"
        ),
    );
    write(root, "good.xml", &format!("<o:order xmlns:o=\"urn:o\" {XSI} xsi:schemaLocation=\"urn:o schema/order.xsd\"><id>1</id></o:order>"));
    write(
        root,
        "orders/bad.xml",
        &format!("<o:order xmlns:o=\"urn:o\" {XSI} xsi:schemaLocation=\"urn:o ../schema/order.xsd\"><id>one</id></o:order>"),
    );
    write(root, "orders/broken.xml", "<a>\n<b></a>");
    write(root, "orders/plain.xml", "<a/>");
    write(root, "dtd/note.dtd", "<!ELEMENT note (#PCDATA)>\n<!ATTLIST note id ID #IMPLIED>");
    write(root, "readme.md", "# not checked");
    write(root, ".git/x.xml", "<hidden");
    dir
}

fn statuses(result: &Value) -> Vec<String> {
    result["files"]
        .as_array()
        .map(|files| files.iter().map(|f| format!("{} {}", f["path"].as_str().unwrap_or(""), f["status"].as_str().unwrap_or(""))).collect())
        .unwrap_or_default()
}

#[test]
fn the_files_of_a_folder_are_listed_folder_by_folder() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let root = dir.path().to_str().expect("utf-8");
    let r = call(&mut a, "project_files", json!({ "folder": root })).expect("runs");
    let paths: Vec<&str> = r["entries"].as_array().expect("entries").iter().filter_map(|e| e["path"].as_str()).collect();
    assert_eq!(
        paths,
        [
            "dtd",
            "orders",
            "schema",
            "good.xml",
            "readme.md",
            "dtd/note.dtd",
            "orders/bad.xml",
            "orders/broken.xml",
            "orders/plain.xml",
            "schema/order.xsd"
        ]
    );
    assert_eq!((r["truncated"].as_bool(), r["entries"][0]["kind"].as_str()), (Some(false), Some("folder")));
    let readme = r["entries"].as_array().expect("entries").iter().find(|e| e["path"] == "readme.md").expect("listed");
    assert_eq!(readme["checked"], false);
    let r = call(&mut a, "project_files", json!({ "folder": "orders", "depth": 1, "max_entries": 2 })).expect("relative to the root");
    assert_eq!((r["entries"].as_array().map(Vec::len), r["truncated"].as_bool()), (Some(2), Some(true)));
}

#[test]
fn a_folder_is_validated_and_the_files_with_problems_are_listed_with_their_places() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let r = call(&mut a, "project_validate", json!({ "folder": "." })).expect("runs");
    assert_eq!(statuses(&r), ["orders/bad.xml invalid", "orders/broken.xml not_well_formed"], "{r}");
    assert_eq!(r["files_found"], 6, "the markdown and the hidden file are not checked");
    assert_eq!(r["counts"], json!({ "valid": 3, "well_formed": 1, "invalid": 1, "not_well_formed": 1, "skipped": 0 }), "{r}");
    let bad = &r["files"][0]["problems"][0];
    assert_eq!((bad["line"].as_u64(), bad["severity"].as_str()), (Some(1), Some("error")), "{bad}");
    assert!(bad["message"].as_str().is_some_and(|m| m.contains("one")), "{bad}");
    assert_eq!(r["files"][1]["problems"][0]["line"], 2);
    let r = call(&mut a, "project_validate", json!({ "folder": ".", "all": true })).expect("runs");
    assert_eq!(r["files"].as_array().map(Vec::len), Some(6));
    let r = call(&mut a, "project_validate", json!({ "folder": ".", "max_files": 2, "max_problems_per_file": 0 })).expect("runs");
    assert_eq!((r["files_checked"].as_u64(), r["truncated"].as_bool()), (Some(2), Some(true)), "{r}");
}

#[test]
fn an_open_document_is_validated_as_it_is_in_the_session() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let opened = call(&mut a, "doc_open", json!({ "path": "good.xml" })).expect("opens");
    let id = opened["id"].as_u64().expect("id");
    let text = fs::read_to_string(dir.path().join("good.xml")).expect("reads").replace("<id>1</id>", "<id>two</id>");
    call(&mut a, "doc_set_text", json!({ "id": id, "text": text })).expect("edits");
    let r = call(&mut a, "project_validate", json!({ "folder": "." })).expect("runs");
    let good = r["files"].as_array().expect("files").iter().find(|f| f["path"] == "good.xml").expect("now a problem");
    assert_eq!((good["status"].as_str(), good["open"].as_bool()), (Some("invalid"), Some(true)), "{r}");
}

#[test]
fn declarations_are_found_across_the_schemas_of_a_folder() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "order" })).expect("runs");
    let hits: Vec<String> = r["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|h| {
            format!("{} {} {}:{}", h["kind"].as_str().unwrap_or(""), h["name"].as_str().unwrap_or(""), h["path"].as_str().unwrap_or(""), h["line"])
        })
        .collect();
    assert_eq!(hits, ["element order schema/order.xsd:2", "complex_type Order schema/order.xsd:3"], "{r}");
    assert_eq!((r["files"].as_u64(), r["total"].as_u64(), r["truncated"].as_bool()), (Some(2), Some(2), Some(false)));
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "id", "kind": "element" })).expect("runs");
    assert_eq!((r["hits"][0]["container"].as_str(), r["hits"][0]["type"].as_str()), (Some("complexType Order"), Some("xs:int")), "{r}");
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "note", "kind": "element" })).expect("runs");
    assert_eq!(r["hits"][0]["path"], "dtd/note.dtd", "{r}");
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "", "max_hits": 2 })).expect("everything");
    assert_eq!((r["hits"].as_array().map(Vec::len), r["truncated"].as_bool()), (Some(2), Some(true)), "{r}");
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "Order", "exact": true, "kind": "element" })).expect("runs");
    assert_eq!(r["total"], 0);
}

#[test]
fn what_is_outside_the_root_is_neither_listed_nor_read() {
    let dir = project();
    let outside = project();
    write(outside.path(), "secret.xsd", &format!("<xs:schema xmlns:xs=\"{XS}\"><xs:element name=\"secret\"/></xs:schema>"));
    write(outside.path(), "secret.xml", "<secret");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), dir.path().join("door")).expect("link");
        std::os::unix::fs::symlink(outside.path().join("secret.xsd"), dir.path().join("door.xsd")).expect("link");
        std::os::unix::fs::symlink(dir.path(), dir.path().join("orders/loop")).expect("loop");
    }
    // A document that names a schema outside the root: it is not read.
    let secret = outside.path().join("secret.xsd");
    write(dir.path(), "peek.xml", &format!("<secret {XSI} xsi:noNamespaceSchemaLocation=\"{}\"/>", secret.display()));
    let mut a = Automation::with_root(dir.path()).expect("root");
    for tool in ["project_files", "project_validate", "project_find_in_schemas"] {
        let outside_folder = outside.path().to_str().expect("utf-8");
        for folder in [outside_folder, "..", "orders/../..", "missing"] {
            let args = if tool == "project_find_in_schemas" { json!({ "folder": folder, "name": "x" }) } else { json!({ "folder": folder }) };
            assert!(call(&mut a, tool, args).is_err(), "{tool} {folder}");
        }
        #[cfg(unix)]
        {
            let args = if tool == "project_find_in_schemas" { json!({ "folder": "door", "name": "x" }) } else { json!({ "folder": "door" }) };
            assert!(call(&mut a, tool, args).is_err(), "{tool} through a link");
        }
    }
    let r = call(&mut a, "project_files", json!({ "folder": "." })).expect("runs");
    assert!(!r.to_string().contains("secret") && !r.to_string().contains("door"), "{r}");
    #[cfg(unix)]
    assert_eq!(r["links_skipped"], 3);
    let r = call(&mut a, "project_find_in_schemas", json!({ "folder": ".", "name": "secret" })).expect("runs");
    assert_eq!(r["total"], 0, "{r}");
    let r = call(&mut a, "project_validate", json!({ "folder": "." })).expect("runs");
    let peek = r["files"].as_array().expect("files").iter().find(|f| f["path"] == "peek.xml").expect("its schema is missing");
    assert_eq!(peek["status"], "invalid");
    assert!(peek.to_string().contains("outside the root"), "{peek}");
}

#[test]
fn arguments_out_of_range_are_refused() {
    let dir = project();
    let mut a = Automation::with_root(dir.path()).expect("root");
    for (tool, args) in [
        ("project_files", json!({})),
        ("project_files", json!({ "folder": ".", "depth": 0 })),
        ("project_files", json!({ "folder": ".", "max_entries": 0 })),
        ("project_validate", json!({ "folder": ".", "max_files": 100000 })),
        ("project_validate", json!({ "folder": ".", "all": "yes" })),
        ("project_find_in_schemas", json!({ "folder": "." })),
        ("project_find_in_schemas", json!({ "folder": ".", "name": "x", "kind": "nothing" })),
        ("project_find_in_schemas", json!({ "folder": ".", "name": "x", "max_hits": 0 })),
        ("project_validate", json!({ "folder": "good.xml" })),
    ] {
        assert!(call(&mut a, tool, args.clone()).is_err(), "{tool} {args}");
    }
}
