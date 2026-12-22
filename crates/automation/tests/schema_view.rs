//! `schema_diagram`, `schema_document` and `info_at`, end to end: a schema and a document that names it, from files under `--root`.

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        _ => Value::Null,
    })
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    std::fs::write(&path, text).expect("writes");
    path.to_str().expect("utf-8").to_owned()
}

const XS: &str = "http://www.w3.org/2001/XMLSchema";

fn order_schema() -> String {
    format!(
        r#"<xs:schema xmlns:xs="{XS}" targetNamespace="urn:o" xmlns="urn:o" elementFormDefault="qualified">
  <xs:include schemaLocation="types.xsd"/>
  <xs:element name="order">
    <xs:annotation><xs:documentation>An &lt;order&gt;.</xs:documentation></xs:annotation>
    <xs:complexType>
      <xs:sequence>
        <xs:element name="item" type="Item" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:attribute name="id" type="xs:ID" use="required"/>
    </xs:complexType>
  </xs:element>
</xs:schema>
"#
    )
}

fn types_schema() -> String {
    format!(
        r#"<xs:schema xmlns:xs="{XS}" targetNamespace="urn:o" xmlns="urn:o" elementFormDefault="qualified">
  <xs:complexType name="Item">
    <xs:choice>
      <xs:element name="book" type="xs:string"/>
      <xs:element name="box">
        <xs:complexType><xs:sequence><xs:element name="item" type="Item" minOccurs="2" maxOccurs="5"/></xs:sequence></xs:complexType>
      </xs:element>
    </xs:choice>
  </xs:complexType>
</xs:schema>
"#
    )
}

const ORDER: &str = r#"<?xml version="1.0"?>
<order xmlns="urn:o" id="a1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="urn:o order.xsd">
  <item><box><item><book>Emma</book></item><item><book>Ulysses</book></item></box></item>
</order>
"#;

fn setup() -> (tempfile::TempDir, Automation) {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "order.xsd", &order_schema());
    write(dir.path(), "types.xsd", &types_schema());
    write(dir.path(), "order.xml", ORDER);
    let a = Automation::with_root(dir.path()).expect("root");
    (dir, a)
}

/// The names of the children of a node of the tree.
fn names(node: &Value) -> Vec<&str> {
    node["children"].as_array().map(|c| c.iter().filter_map(|c| c["name"].as_str()).collect()).unwrap_or_default()
}

#[test]
fn a_schema_is_drawn_from_its_root_element() {
    let (_dir, mut a) = setup();
    let found = call(&mut a, "schema_diagram", json!({ "path": "order.xsd" })).expect("runs");
    assert_eq!(found["component"], json!({ "kind": "element", "name": "order", "namespace": "urn:o" }));
    let tree = &found["tree"];
    assert_eq!(names(tree), ["sequence", "attributes"]);
    assert_eq!(tree["documentation"], "An <order>.");
    let item = &tree["children"][0]["children"][0];
    assert_eq!((&item["name"], &item["type"], &item["occurs"], &item["max"]), (&json!("item"), &json!("Item"), &json!("1..∞"), &Value::Null));
    assert_eq!(item["collapsed"], true, "{item}");
    let attribute = &tree["children"][1]["children"][0];
    assert_eq!((&attribute["name"], &attribute["occurs"]), (&json!("@id"), &json!("required")));
    assert_eq!(found["schema_documents"].as_array().map(Vec::len), Some(2), "{found}");
    assert_eq!(found["problems"], json!([]));
    assert!(found.get("svg").is_none());
}

#[test]
fn deeper_levels_and_the_picture_are_given_when_asked() {
    let (_dir, mut a) = setup();
    let found = call(&mut a, "schema_diagram", json!({ "path": "order.xsd", "depth": 4, "svg": true, "theme": "dark" })).expect("runs");
    let item = &found["tree"]["children"][0]["children"][0];
    let choice = &item["children"][0];
    assert_eq!(names(choice), ["book", "box"]);
    // The declaration of `book` is in the included file.
    assert!(choice["children"][0]["file"].as_str().is_some_and(|f| f.ends_with("types.xsd")), "{choice}");
    assert_eq!(choice["children"][0]["line"], 4);
    // `item` in `box` is of the type it is inside: it is marked and left closed.
    let inner = &choice["children"][1]["children"][0]["children"][0];
    assert_eq!((&inner["name"], &inner["recursive"], &inner["collapsed"]), (&json!("item"), &json!(true), &json!(true)), "{inner}");
    let svg = found["svg"].as_str().expect("svg");
    assert!(svg.starts_with("<svg") && svg.contains(">book</text>") && !svg.contains("<script"), "{svg}");
    let typed = call(&mut a, "schema_diagram", json!({ "path": "order.xsd", "component": "{urn:o}Item", "kind": "complexType" })).expect("runs");
    assert_eq!(typed["component"]["kind"], "complexType");
    let why = call(&mut a, "schema_diagram", json!({ "path": "order.xsd", "component": "nothing" })).expect_err("no such component");
    assert!(why.to_string().contains("nothing"), "{why}");
    assert!(call(&mut a, "schema_diagram", json!({ "path": "order.xsd", "depth": 99 })).is_err());
}

#[test]
fn a_document_uses_the_schema_it_names_and_the_element_at_a_place_is_selected() {
    let (_dir, mut a) = setup();
    let at = ORDER.find("Ulysses").expect("text");
    let found = call(&mut a, "schema_diagram", json!({ "path": "order.xml", "offset": at })).expect("runs");
    assert_eq!(found["component"]["name"], "order", "{found}");
    let selected = found["selected"].as_str().expect("selected");
    let mut stack = vec![&found["tree"]];
    let node = loop {
        let node = stack.pop().expect("the selected node is in the tree");
        if node["key"] == selected {
            break node;
        }
        stack.extend(node["children"].as_array().into_iter().flatten());
    };
    assert_eq!(node["name"], "book", "{node}");
    // The schema given instead of the one the document names, and the schema alone.
    let given = call(&mut a, "schema_diagram", json!({ "path": "order.xml", "schema": "types.xsd" })).expect("runs");
    assert_eq!(given["component"]["kind"], "complexType", "{given}");
    let alone = call(&mut a, "schema_diagram", json!({ "schema": "order.xsd" })).expect("runs");
    assert_eq!(alone["component"]["name"], "order");
    let why = call(&mut a, "schema_diagram", json!({ "text": "<a/>" })).expect_err("no schema");
    assert!(why.to_string().contains("schema"), "{why}");
}

#[test]
fn documentation_is_written_under_the_root_and_never_over_a_file_unasked() {
    let (dir, mut a) = setup();
    let done = call(&mut a, "schema_document", json!({ "path": "order.xsd", "out": "docs.html", "title": "Orders" })).expect("writes");
    assert_eq!((&done["components"], &done["omitted"]), (&json!(2), &json!(0)), "{done}");
    let html = std::fs::read_to_string(dir.path().join("docs.html")).expect("written");
    assert!(html.starts_with("<!DOCTYPE html>") && html.contains("<h1>Orders</h1>") && html.contains("id=\"complexType-Item\""), "{html}");
    assert!(html.contains("An &lt;order&gt;.") && !html.contains("<order>"));
    let why = call(&mut a, "schema_document", json!({ "path": "order.xsd", "out": "docs.html" })).expect_err("exists");
    assert!(why.to_string().contains("overwrite"), "{why}");
    call(&mut a, "schema_document", json!({ "path": "order.xml", "out": "docs.html", "overwrite": true })).expect("from a document");
    let why = call(&mut a, "schema_document", json!({ "path": "order.xsd", "out": "types.xsd", "overwrite": true })).expect_err("its own input");
    assert!(why.to_string().contains("being documented"), "{why}");
    assert_eq!(std::fs::read_to_string(dir.path().join("types.xsd")).expect("kept"), types_schema());
    let outside = tempfile::tempdir().expect("dir");
    let out = outside.path().join("docs.html");
    let why = call(&mut a, "schema_document", json!({ "path": "order.xsd", "out": out.to_str().expect("utf-8") })).expect_err("outside");
    assert!(matches!(why, ToolError::Failed(_) | ToolError::InvalidArgs(_)), "{why}");
    assert!(!out.exists());
}

#[cfg(unix)]
#[test]
fn documentation_is_not_written_through_a_link() {
    let (dir, mut a) = setup();
    write(dir.path(), "kept.txt", "kept");
    std::os::unix::fs::symlink(dir.path().join("kept.txt"), dir.path().join("link.html")).expect("link");
    let why = call(&mut a, "schema_document", json!({ "path": "order.xsd", "out": "link.html", "overwrite": true })).expect_err("a link");
    assert!(why.to_string().contains("symbolic link"), "{why}");
    assert_eq!(std::fs::read_to_string(dir.path().join("kept.txt")).expect("kept"), "kept");
}

#[test]
fn a_schema_outside_the_root_is_not_read() {
    let (dir, mut a) = setup();
    let outside = tempfile::tempdir().expect("dir");
    let secret = write(outside.path(), "secret.xsd", &types_schema().replace("urn:o", "urn:secret"));
    let text = order_schema().replace("types.xsd", &secret);
    write(dir.path(), "reaching.xsd", &text);
    let found = call(&mut a, "schema_diagram", json!({ "path": "reaching.xsd" })).expect("runs");
    assert!(!found.to_string().contains("urn:secret"), "{found}");
    assert_eq!(found["schema_documents"].as_array().map(Vec::len), Some(1), "{found}");
}

#[test]
fn info_at_says_what_the_schema_says_about_the_place() {
    let (_dir, mut a) = setup();
    let at = ORDER.find("Ulysses").expect("text");
    let found = call(&mut a, "info_at", json!({ "path": "order.xml", "offset": at })).expect("runs");
    assert_eq!((&found["found"], &found["kind"], &found["name"]), (&json!(true), &json!("element"), &json!("book")), "{found}");
    assert_eq!((&found["namespace"], &found["type"], &found["occurs"]), (&json!("urn:o"), &json!("xs:string"), &json!("1")));
    assert_eq!(found["within"], "in a choice");
    assert_eq!(found["bases"][0], json!({ "name": "xs:string", "builtin": true, "derivation": "restriction" }));
    // The declaration is in the included file.
    assert!(found["declaration"]["file"].as_str().is_some_and(|f| f.ends_with("types.xsd")), "{found}");
    assert_eq!(found["declaration"]["line"], 4);
    assert_eq!(found["diagram"]["component"], json!({ "kind": "element", "name": "order", "namespace": "urn:o" }));

    // An element with content and attributes, by line and column.
    let found = call(&mut a, "info_at", json!({ "path": "order.xml", "line": 2, "column": 2 })).expect("runs");
    assert_eq!((&found["name"], &found["content"], &found["documentation"]), (&json!("order"), &json!("(item+)"), &json!("An <order>.")), "{found}");
    assert_eq!(found["attributes"][0]["name"], "id");
    assert_eq!((&found["attributes"][0]["type"], &found["attributes"][0]["required"]), (&json!("xs:ID"), &json!(true)));

    // An attribute.
    let at = ORDER.find("id=").expect("the attribute");
    let found = call(&mut a, "info_at", json!({ "path": "order.xml", "offset": at })).expect("runs");
    assert_eq!((&found["kind"], &found["name"], &found["element"]), (&json!("attribute"), &json!("id"), &json!("order")), "{found}");
    assert_eq!((&found["occurs"], &found["type"]), (&json!("required"), &json!("xs:ID")));

    // In the schema itself, and where it says nothing.
    let at = types_schema().find("name=\"Item\"").expect("the type");
    let found = call(&mut a, "info_at", json!({ "path": "types.xsd", "offset": at })).expect("runs");
    assert_eq!((&found["kind"], &found["name"], &found["content"]), (&json!("complexType"), &json!("Item"), &json!("(book | box)")), "{found}");
    let found = call(&mut a, "info_at", json!({ "path": "order.xml", "offset": 0 })).expect("runs");
    assert_eq!((&found["found"], &found["reason"]), (&json!(false), &json!("the place is in no element")), "{found}");

    assert!(call(&mut a, "info_at", json!({ "path": "order.xml" })).is_err(), "a place is needed");
    assert!(call(&mut a, "info_at", json!({ "path": "order.xml", "line": 99, "column": 1 })).is_err());
    assert!(call(&mut a, "info_at", json!({ "path": "/etc/hosts", "offset": 0 })).is_err(), "outside the root");
    assert!(call(&mut a, "info_at", json!({ "path": "order.xml", "offset": 0, "schema": "/etc/hosts" })).is_err(), "outside the root");
}
