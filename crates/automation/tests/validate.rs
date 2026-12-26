//! `xml_validate`: a document against its DTD, the external parts read from files through the root confinement.

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("xml_validate", &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    std::fs::write(&path, text).expect("writes");
    path.to_str().expect("utf-8").to_owned()
}

fn codes(result: &Value) -> Vec<String> {
    result["problems"].as_array().into_iter().flatten().filter_map(|p| p["code"].as_str().map(str::to_owned)).collect()
}

#[test]
fn a_document_is_checked_against_its_internal_subset() {
    let mut a = Automation::new();
    let valid = call(&mut a, json!({ "text": "<!DOCTYPE r [<!ELEMENT r (a+)><!ELEMENT a EMPTY>]><r><a/><a/></r>" })).expect("runs");
    assert_eq!((valid["well_formed"].clone(), valid["valid"].clone(), valid["errors"].clone()), (json!(true), json!(true), json!(0)), "{valid}");
    let text = "<!DOCTYPE r [<!ELEMENT r (a+)><!ELEMENT a EMPTY>]>\n<r>\n  <b/>\n</r>";
    let invalid = call(&mut a, json!({ "text": text })).expect("runs");
    assert_eq!((invalid["well_formed"].clone(), invalid["valid"].clone()), (json!(true), json!(false)), "{invalid}");
    assert!(codes(&invalid).contains(&"vc.element-not-declared".to_owned()), "{invalid}");
    let problem = invalid["problems"].as_array().and_then(|p| p.iter().find(|p| p["code"] == "vc.element-not-declared")).expect("a problem");
    assert_eq!(
        (problem["kind"].clone(), problem["line"].clone(), problem["column"].clone(), problem["file"].clone()),
        (json!("validity"), json!(3), json!(4), Value::Null)
    );
}

#[test]
fn a_document_that_is_not_well_formed_is_not_validated() {
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "text": "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r><x></r>" })).expect("runs");
    assert_eq!(
        (result["well_formed"].clone(), result["valid"].clone(), result["validated"].clone()),
        (json!(false), json!(false), json!(false)),
        "{result}"
    );
    assert!(result["problems"].as_array().into_iter().flatten().all(|p| p["kind"] == "well-formedness"), "{result}");
}

#[test]
fn a_document_with_no_doctype_has_nothing_to_be_valid_against() {
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "text": "<r/>" })).expect("runs");
    assert_eq!((result["well_formed"].clone(), result["valid"].clone()), (json!(true), json!(false)), "{result}");
    assert_eq!(codes(&result), ["vc.no-dtd"]);
}

#[test]
fn the_external_subset_is_a_file_next_to_the_document_and_problems_in_it_name_the_file() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "sub/r.dtd", "<!ELEMENT r (a)>\n<!ELEMENT a EMPTY>\n<!ATTLIST a x ID #FIXED 'v'>\n");
    let doc = write(dir.path(), "sub/doc.xml", "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a/></r>");
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "path": doc })).expect("runs");
    // The declaration in the DTD breaks a constraint, and the problem is in the DTD's file at its line.
    let problem = result["problems"].as_array().and_then(|p| p.iter().find(|p| p["code"] == "vc.id-attribute-default")).expect("a problem");
    assert!(problem["file"].as_str().is_some_and(|f| f.ends_with("sub/r.dtd") || f.ends_with("sub\\r.dtd")), "{result}");
    assert_eq!(problem["line"], json!(3), "{result}");
    // The document itself is fine against the elements the DTD declares.
    write(dir.path(), "sub/good.dtd", "<!ELEMENT r (a)><!ELEMENT a EMPTY>");
    let doc2 = write(dir.path(), "sub/doc2.xml", "<!DOCTYPE r SYSTEM \"good.dtd\"><r><a/></r>");
    let ok = call(&mut a, json!({ "path": doc2 })).expect("runs");
    assert_eq!(ok["valid"], json!(true), "{ok}");
    let bad = write(dir.path(), "sub/doc3.xml", "<!DOCTYPE r SYSTEM \"good.dtd\"><r><a/><a/></r>");
    assert_eq!(call(&mut a, json!({ "path": bad })).expect("runs")["valid"], json!(false));
}

#[test]
fn an_open_document_is_checked_from_where_it_is_saved() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "r.dtd", "<!ELEMENT r EMPTY>");
    let doc = write(dir.path(), "doc.xml", "<!DOCTYPE r SYSTEM \"r.dtd\"><r>text</r>");
    let mut a = Automation::new();
    let opened = a.call("doc_open", &json!({ "path": doc })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("json") };
    let result = call(&mut a, json!({ "id": opened["id"] })).expect("runs");
    assert_eq!(codes(&result), ["vc.empty-element-has-content"], "{result}");
}

#[test]
fn nothing_outside_the_root_is_read_and_nothing_is_downloaded() {
    let outside = tempfile::tempdir().expect("outside");
    let root = tempfile::tempdir().expect("root");
    write(outside.path(), "r.dtd", "<!ELEMENT r EMPTY>");
    let outside_dtd = outside.path().join("r.dtd");
    // The DTD is outside the root: not read, so the document cannot be called invalid for what is in it.
    let doc = write(root.path(), "doc.xml", &format!("<!DOCTYPE r SYSTEM \"{}\"><r>text</r>", outside_dtd.display()));
    let mut confined = Automation::with_root(root.path()).expect("a root");
    let result = call(&mut confined, json!({ "path": doc })).expect("runs");
    assert_eq!((result["valid"].clone(), result["errors"].clone()), (json!(true), json!(0)), "{result}");
    assert!(codes(&result).contains(&"dtd.external-not-read".to_owned()), "{result}");
    // Without the root it is read, which shows the test is about the root.
    let mut free = Automation::new();
    let result = call(&mut free, json!({ "path": doc })).expect("runs");
    assert_eq!(codes(&result), ["vc.empty-element-has-content"], "{result}");
    // A URL is never fetched.
    let url = write(root.path(), "url.xml", "<!DOCTYPE r SYSTEM \"http://example.invalid/r.dtd\"><r>text</r>");
    let result = call(&mut confined, json!({ "path": url })).expect("runs");
    assert!(codes(&result).contains(&"dtd.external-not-read".to_owned()) && result["valid"] == json!(true), "{result}");
    // Not even when a file by that name is there (on a system that allows a colon in a name).
    #[cfg(unix)]
    {
        write(root.path(), "http:/example.invalid/r.dtd", "<!ELEMENT r EMPTY>");
        let result = call(&mut confined, json!({ "path": url })).expect("runs");
        assert!(codes(&result).contains(&"dtd.external-not-read".to_owned()) && result["valid"] == json!(true), "{result}");
    }
    // Text has no folder: a relative identifier is not found.
    let result = call(&mut free, json!({ "text": "<!DOCTYPE r SYSTEM \"r.dtd\"><r/>" })).expect("runs");
    assert!(codes(&result).contains(&"dtd.external-not-read".to_owned()), "{result}");
}

#[test]
fn the_arguments_are_checked() {
    let mut a = Automation::new();
    assert!(call(&mut a, json!({})).is_err());
    assert!(call(&mut a, json!({ "text": "<r/>", "path": "x" })).is_err());
    assert!(call(&mut a, json!({ "path": "/definitely/not/there.xml" })).is_err());
}

#[test]
fn an_external_text_that_is_too_big_or_not_text_is_not_read() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::new();
    // Not valid in its encoding.
    std::fs::write(dir.path().join("bad.dtd"), b"<!ELEMENT r EMPTY> \xFF\xFE\xFD").expect("writes");
    let doc = write(dir.path(), "bad.xml", "<!DOCTYPE r SYSTEM \"bad.dtd\"><r>text</r>");
    let result = call(&mut a, json!({ "path": doc })).expect("runs");
    assert!(codes(&result).contains(&"dtd.external-not-read".to_owned()) && result["valid"] == json!(true), "{result}");
    // Over the limit: a sparse file, so nothing is written.
    #[cfg(unix)]
    {
        let big = std::fs::File::create(dir.path().join("big.dtd")).expect("creates");
        big.set_len(20 * 1024 * 1024).expect("sets the length");
        let doc = write(dir.path(), "big.xml", "<!DOCTYPE r SYSTEM \"big.dtd\"><r>text</r>");
        let result = call(&mut a, json!({ "path": doc })).expect("runs");
        let note = result["problems"].as_array().and_then(|p| p.iter().find(|p| p["code"] == "dtd.external-not-read")).expect("a note");
        assert!(note["message"].as_str().is_some_and(|m| m.contains("over")), "{result}");
    }
}

const XS: &str = "http://www.w3.org/2001/XMLSchema";

fn schema_of(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XS}\">{body}</xs:schema>")
}

const ORDER: &str =
    "<xs:element name=\"order\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:int\"/></xs:sequence></xs:complexType></xs:element>";

#[test]
fn a_document_is_validated_against_a_schema_that_is_given() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "s/order.xsd", &schema_of(ORDER));
    let ok = write(dir.path(), "s/ok.xml", "<order><id>7</id></order>");
    let bad = write(dir.path(), "s/bad.xml", "<order>\n  <id>seven</id>\n</order>");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, json!({ "path": ok, "schema": "order.xsd" })).expect("runs");
    assert_eq!((result["kind"].clone(), result["valid"].clone(), result["errors"].clone()), (json!("xsd"), json!(true), json!(0)), "{result}");
    assert_eq!(result["schemas"].as_array().map(Vec::len), Some(1), "{result}");
    let result = call(&mut a, json!({ "path": bad, "schema": "order.xsd" })).expect("runs");
    assert_eq!((result["valid"].clone(), result["errors"].clone()), (json!(false), json!(1)), "{result}");
    let problem = &result["problems"][0];
    assert_eq!(
        (problem["code"].clone(), problem["kind"].clone(), problem["line"].clone()),
        (json!("cvc.invalid-value"), json!("validity"), json!(2)),
        "{result}"
    );
    assert!(problem["message"].as_str().is_some_and(|m| m.contains("cvc-datatype-valid")), "{result}");
    assert_eq!((problem["column"].clone(), problem["end_column"].clone()), (json!(4), json!(6)), "the name of the element: {result}");
}

#[test]
fn a_document_that_names_its_schema_is_validated_against_it() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "order.xsd", &schema_of(ORDER));
    let doc = write(
        dir.path(),
        "doc.xml",
        "<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\"><x/></order>",
    );
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, json!({ "path": doc })).expect("runs");
    assert_eq!((result["kind"].clone(), result["valid"].clone()), (json!("xsd"), json!(false)), "{result}");
    assert!(codes(&result).contains(&"cvc.child-not-allowed".to_owned()), "{result}");
}

#[test]
fn the_problems_of_a_schema_name_its_file_and_line() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "inc.xsd", &schema_of("\n<xs:simpleType name=\"s\"><xs:restriction base=\"nothing\"/></xs:simpleType>"));
    write(dir.path(), "main.xsd", &schema_of(&format!("<xs:include schemaLocation=\"inc.xsd\"/>{ORDER}")));
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result =
        call(&mut a, json!({ "text": "<order><id>1</id></order>", "schema": dir.path().join("main.xsd").to_str().expect("utf-8") })).expect("runs");
    assert_eq!((result["valid"].clone(), result["schema_errors"].clone()), (json!(true), json!(1)), "{result}");
    let problem = result["problems"].as_array().and_then(|p| p.iter().find(|p| p["kind"] == "schema")).expect("a schema problem");
    assert_eq!(problem["code"], "xsd.unresolved-reference");
    assert!(problem["file"].as_str().is_some_and(|f| f.ends_with("inc.xsd")), "{problem}");
    assert_eq!(problem["line"], 2);
    assert_eq!(result["schemas"].as_array().map(Vec::len), Some(2), "{result}");
}

#[test]
fn a_schema_outside_the_root_is_not_read() {
    let outside = tempfile::tempdir().expect("dir");
    let inside = tempfile::tempdir().expect("dir");
    let secret = write(outside.path(), "secret.xsd", &schema_of(ORDER));
    let mut a = Automation::with_root(inside.path()).expect("root");
    let result = call(&mut a, json!({ "text": "<order><id>1</id></order>", "schema": secret })).expect("runs");
    assert_eq!((result["validated"].clone(), result["valid"].clone()), (json!(false), json!(false)), "{result}");
    assert!(result["note"].as_str().is_some_and(|n| n.contains("could not be loaded")), "{result}");
    // Nor through an include.
    write(inside.path(), "main.xsd", &schema_of(&format!("<xs:include schemaLocation=\"{}\"/>", secret.replace('\\', "/"))));
    let result = call(&mut a, json!({ "text": "<order><id>1</id></order>", "schema": "main.xsd" })).expect("runs");
    assert_eq!(result["schema_errors"], 1, "{result}");
    assert!(codes(&result).contains(&"xsd.document-not-loaded".to_owned()), "{result}");
}

#[test]
fn without_a_schema_or_a_doctype_it_is_still_the_dtd_that_has_nothing() {
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "text": "<r/>" })).expect("runs");
    assert_eq!(codes(&result), ["vc.no-dtd"]);
    // A DOCTYPE wins over the hints of the root, unless a schema is asked for.
    let text =
        "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"x.xsd\"/>";
    let result = call(&mut a, json!({ "text": text })).expect("runs");
    assert_eq!(result.get("kind"), None, "{result}");
}

#[test]
fn a_schema_that_is_open_is_used_as_it_is_not_as_it_was_saved() {
    let dir = tempfile::tempdir().expect("dir");
    let saved = write(dir.path(), "order.xsd", &schema_of(ORDER));
    let mut a = Automation::with_root(dir.path()).expect("root");
    let text = "<order><id>seven</id></order>";
    let result = call(&mut a, json!({ "text": text, "schema": saved })).expect("runs");
    assert_eq!(result["valid"], json!(false), "the saved schema wants an integer: {result}");
    let opened = a.call("doc_open", &json!({ "path": saved })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("json") };
    a.call("doc_set_text", &json!({ "id": opened["id"], "text": schema_of(&ORDER.replace("xs:int", "xs:string")) })).expect("edits");
    let result = call(&mut a, json!({ "text": text, "schema": saved })).expect("runs");
    assert_eq!(result["valid"], json!(true), "the unsaved text of the schema is what counts: {result}");
}

#[test]
fn a_document_that_is_not_well_formed_is_not_checked_against_the_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let schema = write(dir.path(), "order.xsd", &schema_of(ORDER));
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "text": "<order><id>1</order>", "schema": schema })).expect("runs");
    assert_eq!(
        (result["well_formed"].clone(), result["valid"].clone(), result["validated"].clone(), result["kind"].clone()),
        (json!(false), json!(false), json!(false), json!("xsd")),
        "{result}"
    );
    assert!(result["errors"].as_u64().is_some_and(|n| n > 0), "{result}");
    assert!(result["problems"].as_array().is_some_and(|p| !p.is_empty() && p.iter().all(|p| p["kind"] == "well-formedness")), "{result}");
}

#[test]
fn a_warning_about_the_document_is_counted_and_listed() {
    let dir = tempfile::tempdir().expect("dir");
    let schema = write(dir.path(), "order.xsd", &schema_of(ORDER));
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "text": "<?xml version=\"1.1\"?><order><id>1</id></order>", "schema": schema })).expect("runs");
    assert_eq!((result["valid"].clone(), result["errors"].clone(), result["warnings"].clone()), (json!(true), json!(0), json!(1)), "{result}");
    let problem = &result["problems"][0];
    assert_eq!((problem["kind"].clone(), problem["severity"].clone()), (json!("well-formedness"), json!("warning")), "{result}");
}

#[test]
fn only_so_many_problems_are_listed_and_it_says_so() {
    let dir = tempfile::tempdir().expect("dir");
    let schema = write(
        dir.path(),
        "list.xsd",
        &schema_of(
            "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"n\" type=\"xs:int\" maxOccurs=\"unbounded\"/></xs:sequence></xs:complexType></xs:element>",
        ),
    );
    let mut a = Automation::new();
    let many = format!("<r>{}</r>", "<n>x</n>".repeat(600));
    let result = call(&mut a, json!({ "text": many, "schema": schema })).expect("runs");
    assert_eq!(result["errors"], json!(600), "{}", result["errors"]);
    assert_eq!((result["problems"].as_array().map(Vec::len), result["truncated"].clone()), (Some(500), json!(true)));
    let few = format!("<r>{}</r>", "<n>x</n>".repeat(3));
    let result = call(&mut a, json!({ "text": few, "schema": schema })).expect("runs");
    assert_eq!((result["problems"].as_array().map(Vec::len), result["truncated"].clone()), (Some(3), json!(false)));
}

#[test]
fn a_schema_document_that_is_included_under_two_names_is_one_document() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "Order.xsd", &schema_of(ORDER));
    // The same file by another name: a link where there are links, else the other case where the file system folds it.
    let other = if cfg!(unix) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("Order.xsd"), dir.path().join("alias.xsd")).expect("a link");
        "alias.xsd"
    } else {
        "order.xsd"
    };
    let one_file = dir.path().join(other).exists();
    write(dir.path(), "main.xsd", &schema_of(&format!("<xs:include schemaLocation=\"Order.xsd\"/><xs:include schemaLocation=\"{other}\"/>")));
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result =
        call(&mut a, json!({ "text": "<order><id>1</id></order>", "schema": dir.path().join("main.xsd").to_str().expect("utf-8") })).expect("runs");
    if one_file {
        // One file: its elements are not declared twice.
        assert_eq!((result["valid"].clone(), result["schema_errors"].clone()), (json!(true), json!(0)), "{result}");
        assert_eq!(result["schemas"].as_array().map(Vec::len), Some(2), "main.xsd and the file once: {result}");
    } else {
        // Two files that are the same text: two documents.
        assert_eq!(result["schemas"].as_array().map(Vec::len), Some(2), "{result}");
    }
}

const XHTML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n\
    <html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\" lang=\"en\"><head><title>T</title></head><body><p>Text.</p></body></html>\n";

#[test]
fn a_document_that_names_a_dtd_by_its_public_identifier_is_validated_against_the_one_that_ships_with_the_app() {
    let mut a = Automation::new();
    let ok = call(&mut a, json!({ "text": XHTML })).expect("runs");
    assert_eq!((ok["well_formed"].clone(), ok["valid"].clone(), ok["errors"].clone()), (json!(true), json!(true), json!(0)), "{ok}");
    assert_eq!(ok["problems"], json!([]), "not even a note that the DTD was not read: {ok}");
    // The DTD is the one that was read: the body of XHTML Strict takes block elements, not text.
    let found = call(&mut a, json!({ "text": XHTML.replace("<p>Text.</p>", "Text.") })).expect("runs");
    assert_eq!(found["valid"], false, "{found}");
    assert!(codes(&found).iter().any(|c| c.starts_with("vc.")), "{found}");
    // A DTD that no one knows is still only a note (nothing is downloaded), as it was.
    let unknown =
        call(&mut a, json!({ "text": "<!DOCTYPE r PUBLIC \"-//Nobody//DTD None//EN\" \"http://example.invalid/none.dtd\"><r/>" })).expect("runs");
    assert!(codes(&unknown).contains(&"dtd.external-not-read".to_owned()) && unknown["valid"] == json!(true), "{unknown}");
}

#[test]
fn an_open_dtd_is_what_a_document_is_validated_against_as_it_is_being_edited() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "r.dtd", "<!ELEMENT r EMPTY>");
    let doc = write(dir.path(), "doc.xml", "<!DOCTYPE r SYSTEM \"r.dtd\"><r/>");
    let mut a = Automation::with_root(dir.path()).expect("root");
    assert_eq!(call(&mut a, json!({ "path": doc })).expect("runs")["valid"], true);
    // The DTD is opened and changed in the editor, not saved: `r` now needs a child it does not have.
    let opened = a.call("doc_open", &json!({ "path": dir.path().join("r.dtd").to_str().expect("utf-8") })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("no id") };
    a.call("doc_set_text", &json!({ "id": opened["id"], "text": "<!ELEMENT r (a)><!ELEMENT a EMPTY>" })).expect("edits");
    let found = call(&mut a, json!({ "path": doc })).expect("runs");
    assert_eq!(found["valid"], false, "the unsaved DTD is the one used: {found}");
    assert_eq!(std::fs::read_to_string(dir.path().join("r.dtd")).expect("reads"), "<!ELEMENT r EMPTY>", "and the file is as it was");
}

const XHTML_11: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">\n\
    <html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\"><head><title>T</title></head><body><p>Text with an <em>emphasis</em> and a <a href=\"x.html\">link</a>&#160;&nbsp;.</p>\
    <ul><li>One</li></ul><table><tr><td>Cell</td></tr></table><form action=\"f\"><fieldset><input type=\"text\" name=\"n\"/></fieldset></form></body></html>\n";

#[test]
fn an_xhtml_1_1_document_is_validated_without_downloading_against_the_modular_dtd_that_ships_with_the_app() {
    let mut a = Automation::new();
    let ok = call(&mut a, json!({ "text": XHTML_11 })).expect("runs");
    assert_eq!((ok["well_formed"].clone(), ok["valid"].clone(), ok["errors"].clone()), (json!(true), json!(true), json!(0)), "{ok}");
    assert_eq!(ok["problems"], json!([]), "the whole DTD was read, every module of it: {ok}");
    // The grammar is the real one: XHTML 1.1 has no `<font>` and the body takes blocks, not text.
    for broken in [XHTML_11.replace("<em>emphasis</em>", "<font>emphasis</font>"), XHTML_11.replace("<p>Text", "Text<p>Text")] {
        let found = call(&mut a, json!({ "text": broken })).expect("runs");
        assert_eq!(found["valid"], false, "{found}");
        assert!(codes(&found).iter().any(|c| c.starts_with("vc.")), "{found}");
    }
}

const SVG_11: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n\
    <svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" version=\"1.1\" width=\"100\" height=\"100\" viewBox=\"0 0 100 100\">\
    <title>T</title><defs><linearGradient id=\"g\"><stop offset=\"0\" stop-color=\"red\"/><stop offset=\"1\" stop-color=\"blue\"/></linearGradient></defs>\
    <g fill=\"url(#g)\"><rect x=\"10\" y=\"10\" width=\"80\" height=\"80\" rx=\"5\"/><circle cx=\"50\" cy=\"50\" r=\"20\"/>\
    <path d=\"M10 10 L90 90\" stroke=\"black\"/><text x=\"5\" y=\"95\">Hi</text><a xlink:href=\"x.svg\"><use xlink:href=\"#g\"/></a></g></svg>\n";

#[test]
fn an_svg_1_1_document_is_validated_without_downloading_against_the_dtd_that_ships_with_the_app() {
    let mut a = Automation::new();
    let ok = call(&mut a, json!({ "text": SVG_11 })).expect("runs");
    assert_eq!((ok["well_formed"].clone(), ok["valid"].clone(), ok["errors"].clone()), (json!(true), json!(true), json!(0)), "{ok}");
    assert_eq!(ok["problems"], json!([]), "the whole DTD was read, every module of it: {ok}");
    for broken in [SVG_11.replace("<circle cx=\"50\"", "<circle shape=\"x\" cx=\"50\""), SVG_11.replace("<rect ", "<square ")] {
        let found = call(&mut a, json!({ "text": broken })).expect("runs");
        assert_eq!(found["valid"], false, "{found}");
        assert!(codes(&found).iter().any(|c| c.starts_with("vc.")), "{found}");
    }
}

#[test]
fn documents_of_the_namespaces_that_ship_with_the_app_are_validated_against_those_schemas() {
    let mut a = Automation::new();
    let soap = "<env:Envelope xmlns:env=\"http://www.w3.org/2003/05/soap-envelope\"><env:Header/><env:Body><m:Ping xmlns:m=\"urn:example\">x</m:Ping></env:Body></env:Envelope>";
    let wsdl = "<description xmlns=\"http://www.w3.org/ns/wsdl\" targetNamespace=\"urn:example\"><types/><interface name=\"I\"><operation name=\"op\" pattern=\"http://www.w3.org/ns/wsdl/in-out\"/></interface></description>";
    let mathml = "<math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow></math>";
    for (text, namespace, broken) in [
        (soap, "http://www.w3.org/2003/05/soap-envelope", soap.replace("<env:Header/>", "<env:Header/><env:Header/>")),
        (wsdl, "http://www.w3.org/ns/wsdl", wsdl.replace("<interface name=\"I\">", "<interface>")),
        (mathml, "http://www.w3.org/1998/Math/MathML", mathml.replace("<mi>x</mi>", "<mi><mrow/></mi>")),
    ] {
        let ok = call(&mut a, json!({ "text": text, "schema": namespace })).expect("runs");
        assert_eq!(
            (ok["validated"].clone(), ok["valid"].clone(), ok["schema_errors"].clone()),
            (json!(true), json!(true), json!(0)),
            "{namespace}: {ok}"
        );
        let found = call(&mut a, json!({ "text": broken, "schema": namespace })).expect("runs");
        assert_eq!((found["validated"].clone(), found["valid"].clone()), (json!(true), json!(false)), "{namespace}: {found}");
    }
}

#[test]
fn patterns_and_dates_of_a_schema_are_checked_through_the_tool() {
    let dir = tempfile::tempdir().expect("dir");
    let body = "<xs:element name=\"order\"><xs:complexType><xs:sequence>\
                <xs:element name=\"code\"><xs:simpleType><xs:restriction base=\"xs:string\"><xs:pattern value=\"[A-Z]{2}\\d{3}\"/></xs:restriction></xs:simpleType></xs:element>\
                <xs:element name=\"due\" type=\"xs:date\"/>\
                </xs:sequence></xs:complexType></xs:element>";
    write(dir.path(), "order.xsd", &schema_of(body));
    let mut a = Automation::with_root(dir.path()).expect("root");
    for (code, due, valid) in
        [("AB123", "2026-02-28", true), ("ab123", "2026-02-28", false), ("AB123", "2026-02-30", false), ("AB123", "2024-02-29", true)]
    {
        let doc = write(dir.path(), "o.xml", &format!("<order><code>{code}</code><due>{due}</due></order>"));
        let result = call(&mut a, json!({ "path": doc, "schema": "order.xsd" })).expect("runs");
        assert_eq!(result["valid"], json!(valid), "{code} {due}: {result}");
    }
}

#[test]
fn an_ambiguous_content_model_is_a_problem_of_the_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let body = "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\" minOccurs=\"0\"/><xs:element name=\"a\"/></xs:sequence></xs:complexType></xs:element>";
    write(dir.path(), "r.xsd", &schema_of(body));
    let doc = write(dir.path(), "r.xml", "<r><a/></r>");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, json!({ "path": doc, "schema": "r.xsd" })).expect("runs");
    assert!(result["schema_errors"].as_u64().is_some_and(|n| n > 0), "{result}");
    assert!(codes(&result).iter().any(|c| c.contains("unique-particle-attribution")), "{result}");
}

/// The order schema with an assertion (XSD 1.1); `vc` is what its `schema` element says of the version.
fn asserted(vc: &str) -> String {
    format!(
        "<xs:schema xmlns:xs=\"{XS}\" xmlns:vc=\"http://www.w3.org/2007/XMLSchema-versioning\" {vc}><xs:element name=\"order\"><xs:complexType>\
         <xs:sequence><xs:element name=\"id\" type=\"xs:int\"/></xs:sequence><xs:assert test=\"id gt 0\"/></xs:complexType></xs:element></xs:schema>"
    )
}

#[test]
fn the_xsd_version_is_the_one_the_schema_asks_for_or_the_one_given() {
    let dir = tempfile::tempdir().expect("dir");
    let plain = write(dir.path(), "plain.xsd", &asserted(""));
    let asks = write(dir.path(), "asks.xsd", &asserted("vc:minVersion=\"1.1\""));
    let mut a = Automation::with_root(dir.path()).expect("root");
    let doc = "<order><id>1</id></order>";
    // A plain schema is read as 1.0 unless asked: `xs:assert` is then a mistake of the schema.
    for args in [json!({ "text": doc, "schema": plain }), json!({ "text": doc, "schema": plain, "xsd_version": "auto" })] {
        let result = call(&mut a, args).expect("runs");
        assert_eq!(result["xsd_version"], "1.0", "{result}");
        assert!(codes(&result).contains(&"xsd.unexpected-element".to_owned()), "{result}");
    }
    // Read as 1.1 (asked for by the schema, or by the call), the assertion is checked.
    for args in [json!({ "text": doc, "schema": asks }), json!({ "text": doc, "schema": plain, "xsd_version": "1.1" })] {
        let result = call(&mut a, args).expect("runs");
        assert_eq!(
            (result["xsd_version"].clone(), result["valid"].clone(), result["schema_errors"].clone()),
            (json!("1.1"), json!(true), json!(0)),
            "{result}"
        );
        assert!(codes(&result).is_empty(), "{result}");
    }
    let result = call(&mut a, json!({ "text": "<order><id>0</id></order>", "schema": asks })).expect("runs");
    assert_eq!((result["valid"].clone(), codes(&result)), (json!(false), vec!["cvc.assertion".to_owned()]), "{result}");
    // A schema that asks for 1.1 can still be read as 1.0 when that is asked for.
    let result = call(&mut a, json!({ "text": doc, "schema": asks, "xsd_version": "1.0" })).expect("runs");
    assert_eq!(result["xsd_version"], "1.0", "{result}");
    // Anything else is refused, saying what is allowed.
    for bad in [json!("1.2"), json!("")] {
        let error = call(&mut a, json!({ "text": doc, "schema": plain, "xsd_version": bad })).expect_err("refused");
        assert!(error.to_string().contains("1.1"), "{error}");
    }
    assert!(call(&mut a, json!({ "text": doc, "schema": plain, "xsd_version": 1.1 })).is_err(), "a number is not a version name");
}

/// The `declaration` of each problem, as (code, file name, line, column); a problem with none has `("", 0, 0)`.
fn declarations(result: &Value) -> Vec<(String, String, u64, u64)> {
    result["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let at = &p["declaration"];
            let file = at["file"].as_str().and_then(|f| Path::new(f).file_name()).map(|n| n.to_string_lossy().into_owned());
            let code = p["code"].as_str().unwrap_or_default().to_owned();
            (code, file.unwrap_or_default(), at["line"].as_u64().unwrap_or(0), at["column"].as_u64().unwrap_or(0))
        })
        .collect()
}

#[test]
fn a_problem_says_where_in_the_schema_its_rule_is_declared() {
    let dir = tempfile::tempdir().expect("dir");
    write(
        dir.path(),
        "types.xsd",
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n <xs:simpleType name=\"Qty\">\n  <xs:restriction base=\"xs:int\">\n   <xs:maxInclusive value=\"9\"/>\n  </xs:restriction>\n </xs:simpleType>\n</xs:schema>\n",
    );
    write(
        dir.path(),
        "order.xsd",
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n <xs:include schemaLocation=\"types.xsd\"/>\n <xs:element name=\"order\">\n  <xs:complexType>\n   <xs:sequence>\n    <xs:element name=\"qty\" type=\"Qty\"/>\n   </xs:sequence>\n  </xs:complexType>\n </xs:element>\n</xs:schema>\n",
    );
    let doc = write(dir.path(), "order.xml", "<order><qty>10</qty><other/></order>");
    let mut a = Automation::new();
    let result = call(&mut a, json!({ "path": doc, "schema": "order.xsd" })).expect("runs");
    assert_eq!(
        declarations(&result),
        [("cvc.invalid-value".to_owned(), "types.xsd".to_owned(), 4, 4), ("cvc.child-not-allowed".to_owned(), "order.xsd".to_owned(), 4, 3),],
        "{result}"
    );
    // A problem that no declaration says has none.
    let none = call(&mut a, json!({ "text": "<other/>", "schema": dir.path().join("order.xsd").to_str().expect("utf-8") })).expect("runs");
    assert_eq!(declarations(&none), [("cvc.element-not-declared".to_owned(), String::new(), 0, 0)], "{none}");
}

#[test]
fn a_dtd_problem_says_where_it_is_declared_in_the_document_or_the_dtd_file() {
    let mut a = Automation::new();
    let internal = "<!DOCTYPE r [\n <!ELEMENT r EMPTY>\n]>\n<r>x</r>";
    let result = call(&mut a, json!({ "text": internal })).expect("runs");
    assert_eq!(declarations(&result), [("vc.empty-element-has-content".to_owned(), String::new(), 2, 2)], "{result}");
    assert_eq!(result["problems"][0]["declaration"]["file"], Value::Null, "the document itself");
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "r.dtd", "<!ELEMENT r (a)>\n<!ELEMENT a EMPTY>\n");
    let doc = write(dir.path(), "doc.xml", "<!DOCTYPE r SYSTEM \"r.dtd\"><r><a>x</a></r>");
    let result = call(&mut a, json!({ "path": doc })).expect("runs");
    assert_eq!(declarations(&result), [("vc.empty-element-has-content".to_owned(), "r.dtd".to_owned(), 2, 1)], "{result}");
}

/// More than the size a tree is built for (32 MiB), in lines of 15 bytes.
const LARGE_ITEMS: usize = (33 << 20) / 15;

fn large_document(last: &str) -> String {
    format!(
        "<r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"r.xsd\">\n{}{last}\n</r>\n",
        "<item>1</item>\n".repeat(LARGE_ITEMS)
    )
}

#[test]
fn a_large_file_is_validated_as_it_is_read() {
    let dir = tempfile::tempdir().expect("dir");
    write(
        dir.path(),
        "r.xsd",
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n<xs:element name=\"r\"><xs:complexType><xs:sequence>\n\
         <xs:element name=\"item\" type=\"xs:int\" maxOccurs=\"unbounded\"/>\n</xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let text = large_document("<item>\u{e9}</item>");
    let bad = write(dir.path(), "bad.xml", &text);
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, json!({ "path": bad })).expect("runs");
    let pick = |keys: &[&str]| keys.iter().map(|k| result[*k].clone()).collect::<Vec<_>>();
    assert_eq!(
        pick(&["streamed", "kind", "well_formed", "validated", "valid", "errors", "truncated", "lossy"]),
        [json!(true), json!("xsd"), json!(true), json!(true), json!(false), json!(1), json!(false), json!(false)],
        "{result}"
    );
    let problem = &result["problems"][0];
    let line = LARGE_ITEMS + 2;
    assert_eq!(
        (problem["kind"].clone(), problem["code"].clone(), problem["line"].clone(), problem["column"].clone()),
        (json!("validity"), json!("cvc.invalid-value"), json!(line), json!(2)),
        "{result}"
    );
    assert_eq!(problem["declaration"]["line"], json!(3), "{result}");
    // The same text given in the call is read the same way.
    let given = call(&mut a, json!({ "text": text, "schema": dir.path().join("r.xsd") })).expect("runs");
    assert_eq!((given["streamed"].clone(), given["problems"][0]["line"].clone()), (json!(true), json!(line)), "{given}");

    let good = write(dir.path(), "good.xml", &large_document("<item>2</item>"));
    let result = call(&mut a, json!({ "path": good })).expect("runs");
    assert_eq!((result["valid"].clone(), result["errors"].clone(), result["problems"].clone()), (json!(true), json!(0), json!([])), "{result}");

    let broken = write(dir.path(), "broken.xml", &large_document("<item>2</oops>"));
    let result = call(&mut a, json!({ "path": broken })).expect("runs");
    assert_eq!(
        (result["well_formed"].clone(), result["validated"].clone(), result["valid"].clone()),
        (json!(false), json!(false), json!(false)),
        "{result}"
    );
    assert_eq!(result["problems"][0]["line"], json!(line), "{result}");

    // A large file outside the root is refused like any other.
    let inside = dir.path().join("inside");
    std::fs::create_dir(&inside).expect("folder");
    let mut a = Automation::with_root(&inside).expect("root");
    assert!(call(&mut a, json!({ "path": good })).is_err());
}

#[test]
fn substitution_groups_and_abstract_heads_hold_through_the_tool() {
    let dir = tempfile::tempdir().expect("temp dir");
    let schema = write(
        dir.path(),
        "zoo.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="animal" type="xs:string" abstract="true"/>
  <xs:element name="cat" substitutionGroup="animal"/>
  <xs:element name="dog" substitutionGroup="animal"/>
  <xs:element name="zoo"><xs:complexType><xs:sequence><xs:element ref="animal" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
    );
    let mut a = Automation::new();
    let members = call(&mut a, json!({ "text": "<zoo><cat>a</cat><dog>b</dog></zoo>", "schema": schema })).expect("runs");
    assert_eq!((members["valid"].clone(), members["errors"].clone()), (json!(true), json!(0)), "{members}");
    let head = call(&mut a, json!({ "text": "<zoo><animal>a</animal></zoo>", "schema": schema })).expect("runs");
    assert_eq!(head["valid"], json!(false), "an abstract head cannot stand for itself: {head}");
    let stranger = call(&mut a, json!({ "text": "<zoo><cow/></zoo>", "schema": schema })).expect("runs");
    assert_eq!(stranger["valid"], json!(false), "{stranger}");
}
