//! RELAX NG through the tools: a document that names a schema with `xml-model` or is given one, a schema checked as a schema,
//! Assign Schema, and the root confinement of what is read. The schemas are written for these tests.

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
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

fn problems(result: &Value) -> Vec<(String, u64, String)> {
    result["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            (p["code"].as_str().unwrap_or_default().to_owned(), p["line"].as_u64().unwrap_or(0), p["message"].as_str().unwrap_or_default().to_owned())
        })
        .collect()
}

const LIST_RNC: &str = "start = element list { item+ }\nitem = element item { attribute n { xsd:positiveInteger }, text }\n";

const LIST_RNG: &str = r#"<element name="list" xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://www.w3.org/2001/XMLSchema-datatypes">
  <oneOrMore><element name="item"><attribute name="n"><data type="positiveInteger"/></attribute><text/></element></oneOrMore>
</element>
"#;

#[test]
fn a_document_is_checked_against_the_schema_it_names() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "schemas/list.rnc", LIST_RNC);
    write(dir.path(), "list.rng", LIST_RNG);
    let ok = write(
        dir.path(),
        "ok.xml",
        "<?xml-model href=\"schemas/list.rnc\" type=\"application/relax-ng-compact-syntax\"?>\n<list><item n=\"1\">a</item></list>\n",
    );
    let bad = write(
        dir.path(),
        "bad.xml",
        "<?xml-model href=\"list.rng\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>\n<list>\n  <item n=\"0\">a</item>\n  <other/>\n</list>\n",
    );
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, "xml_validate", json!({ "path": ok })).expect("runs");
    assert_eq!((result["valid"].clone(), result["kind"].clone(), result["errors"].clone()), (json!(true), json!("relaxng"), json!(0)), "{result}");
    assert!(result["schemas"][0].as_str().is_some_and(|s| s.ends_with("list.rnc")), "{result}");
    let result = call(&mut a, "xml_validate", json!({ "path": bad })).expect("runs");
    assert_eq!((result["well_formed"].clone(), result["valid"].clone()), (json!(true), json!(false)), "{result}");
    let found = problems(&result);
    assert_eq!(found.len(), 2, "{result}");
    assert_eq!((found[0].0.as_str(), found[0].1), ("cvc.relaxng", 3));
    assert!(found[0].2.starts_with("the value '0' of the attribute 'n' is not valid; expected a positive whole number"), "{found:?}");
    assert_eq!(found[1], ("cvc.relaxng".to_owned(), 4, "<other> is not allowed here; expected <item>, or <list> to end".to_owned()));
    // A schema given takes the place of the one named.
    let given = call(&mut a, "xml_validate", json!({ "text": "<list/>", "schema": "list.rng" })).expect("runs");
    assert_eq!(given["valid"], json!(false), "{given}");
    assert_eq!(problems(&given)[0].2, "<list> is not complete; expected <item>", "{given}");
}

#[test]
fn a_schema_that_cannot_be_used_is_said_and_the_root_confines_the_files() {
    let dir = tempfile::tempdir().expect("dir");
    let outside = tempfile::tempdir().expect("dir");
    let secret = write(outside.path(), "secret.rnc", "element list { empty }");
    let url = url_of(&secret);
    for href in [secret.as_str(), url.as_str(), "../secret.rnc", "missing.rnc"] {
        let doc = write(dir.path(), "doc.xml", &format!("<?xml-model href=\"{href}\"?>\n<list/>\n"));
        let mut a = Automation::with_root(dir.path()).expect("root");
        let result = call(&mut a, "xml_validate", json!({ "path": doc })).expect("runs");
        assert_eq!(result["valid"], json!(false), "{href}: {result}");
        let found = problems(&result);
        assert_eq!((found[0].0.as_str(), found[0].1), ("relaxng.unavailable", 1), "{href}: {result}");
    }
    // What a schema includes is read under the same confinement.
    write(dir.path(), "main.rnc", &format!("include \"{url}\""));
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, "schema_check", json!({ "path": dir.path().join("main.rnc").to_str() })).expect("runs");
    assert_eq!(result["valid"], json!(false), "{result}");
    assert!(problems(&result)[0].2.contains("cannot be read"), "{result}");
}

fn url_of(path: &str) -> String {
    format!("file://{}{}", if path.starts_with('/') { "" } else { "/" }, path.replace('\\', "/"))
}

#[test]
fn a_schema_is_checked_as_a_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let good = write(dir.path(), "list.rnc", LIST_RNC);
    let wrong = write(dir.path(), "wrong.rnc", "start = element a {\n  b,\n  attribute c { text }\n}\n");
    let includes = write(dir.path(), "main.rng", r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><include href="part.rng"/></grammar>"#);
    write(dir.path(), "part.rng", "<grammar xmlns=\"http://relaxng.org/ns/structure/1.0\">\n<start><ref name=\"gone\"/></start>\n</grammar>");
    let mut a = Automation::with_root(dir.path()).expect("root");
    for tool in ["schema_check", "xml_validate"] {
        let result = call(&mut a, tool, json!({ "path": good })).expect("runs");
        assert_eq!((result["kind"].clone(), result["valid"].clone()), (json!("relaxng"), json!(true)), "{tool}: {result}");
        let result = call(&mut a, tool, json!({ "path": wrong })).expect("runs");
        assert_eq!(result["valid"], json!(false), "{tool}: {result}");
        assert_eq!(problems(&result), [("relaxng.schema".to_owned(), 2, "there is no definition of 'b'".to_owned())], "{tool}");
    }
    let result = call(&mut a, "schema_check", json!({ "path": includes })).expect("runs");
    assert_eq!(problems(&result)[0].2, "there is no definition of 'gone'", "{result}");
    assert!(result["problems"][0]["file"].as_str().is_some_and(|f| f.ends_with("part.rng")), "{result}");
    assert_eq!(result["problems"][0]["line"], json!(2), "{result}");
    // Text that says it is the compact syntax.
    let result = call(&mut a, "schema_check", json!({ "text": "element a { empty }", "language": "rnc" })).expect("runs");
    assert_eq!(result["valid"], json!(true), "{result}");
    // A schema in the XML syntax is a document too: `xml_validate` checks it as one.
    let result = call(&mut a, "xml_validate", json!({ "path": includes })).expect("runs");
    assert_eq!(result["valid"], json!(false), "{result}");
}

#[test]
fn relax_ng_is_assigned_with_an_xml_model_instruction() {
    let mut a = Automation::new();
    let rng = call(&mut a, "xml_assign_schema", json!({ "text": "<?xml version=\"1.0\"?>\r\n<list/>\r\n", "schema": "list.rng" })).expect("runs");
    assert_eq!(
        rng["text"],
        "<?xml version=\"1.0\"?>\r\n<?xml-model href=\"list.rng\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>\r\n<list/>\r\n"
    );
    // Assigning again rewrites the instruction and nothing else.
    let rnc = call(&mut a, "xml_assign_schema", json!({ "text": rng["text"], "schema": "a&b>c.rnc" })).expect("runs");
    assert_eq!(
        rnc["text"],
        "<?xml version=\"1.0\"?>\r\n<?xml-model href=\"a&amp;b&gt;c.rnc\" type=\"application/relax-ng-compact-syntax\"?>\r\n<list/>\r\n"
    );
    assert_eq!(rnc["edits"], json!(2), "the location and what says the syntax");
    let same = call(&mut a, "xml_assign_schema", json!({ "text": rnc["text"], "schema": "a&b>c.rnc" })).expect("runs");
    assert_eq!(same["changed"], json!(false), "{same}");
}

#[test]
fn a_project_check_reads_relax_ng_schemas_and_the_documents_that_name_them() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "list.rnc", LIST_RNC);
    write(dir.path(), "broken.rnc", "element a { b }");
    write(dir.path(), "list.xml", "<?xml-model href=\"list.rnc\"?>\n<list><item n=\"x\"/></list>\n");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let result = call(&mut a, "project_validate", json!({ "folder": "." })).expect("runs");
    let text = result.to_string();
    assert!(text.contains("there is no definition of 'b'"), "{result}");
    assert!(text.contains("the value 'x' of the attribute 'n' is not valid"), "{result}");
}

#[test]
fn entry_helpers_answer_from_a_relax_ng_schema_named_or_shipped() {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), "list.rnc", LIST_RNC);
    let text = "<?xml-model href=\"list.rnc\" type=\"application/relax-ng-compact-syntax\"?>\n<list>\n</list>\n";
    let doc = write(dir.path(), "doc.xml", text);
    let mut a = Automation::with_root(dir.path()).expect("root");
    let found = call(&mut a, "xml_entry_helpers", json!({ "path": doc, "line": 3, "column": 1 })).expect("runs");
    assert_eq!((found["grammar"].clone(), found["kind"].clone()), (json!(true), json!("relaxng")), "{found}");
    assert_eq!(found["elements"][0]["name"], json!("item"), "{found}");
    assert_eq!(found["elements"][0]["required"], json!(true), "{found}");
    assert_eq!(found["elements"][0]["text"], json!("<item n=\"\"></item>"), "{found}");
    // DocBook names no schema: the one that ships is read from the bundle.
    let book = "<article xmlns=\"http://docbook.org/ns/docbook\" version=\"5.1\">\n  <title>T</title>\n  \n</article>\n";
    let found = call(&mut a, "xml_entry_helpers", json!({ "text": book, "line": 3, "column": 3 })).expect("runs");
    assert_eq!(found["kind"], json!("relaxng"), "{found}");
    let names: Vec<&str> = found["elements"].as_array().into_iter().flatten().filter_map(|e| e["name"].as_str()).collect();
    assert!(names.contains(&"para") && names.contains(&"section"), "{names:?}");
    // A start tag: the attributes, with the values the schema lists.
    let found = call(&mut a, "xml_entry_helpers", json!({ "text": book, "line": 1, "column": 10 })).expect("runs");
    let attributes: Vec<&str> = found["attributes"].as_array().into_iter().flatten().filter_map(|e| e["name"].as_str()).collect();
    assert!(attributes.contains(&"xml:id") && attributes.contains(&"role"), "{attributes:?}");
}

/// The fixes of the problem on `line`, and the text after applying the first.
fn first_fix(a: &mut Automation, path: &str, line: u64) -> (Vec<String>, String) {
    let id = call(a, "doc_open", json!({ "path": path })).expect("opens")["id"].clone();
    let listed = call(a, "doc_quick_fix", json!({ "id": id })).expect("runs");
    let titles: Vec<String> = listed["fixes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["line"].as_u64() == Some(line))
        .filter_map(|f| f["title"].as_str().map(str::to_owned))
        .collect();
    let index = listed["fixes"].as_array().into_iter().flatten().position(|f| f["line"].as_u64() == Some(line)).expect("a fix");
    call(a, "doc_quick_fix", json!({ "id": id, "apply": index })).expect("applies");
    let text = call(a, "doc_text", json!({ "id": id })).expect("text")["text"].as_str().unwrap_or_default().to_owned();
    (titles, text)
}

#[test]
fn relax_ng_problems_get_quick_fixes() {
    let dir = tempfile::tempdir().expect("dir");
    write(
        dir.path(),
        "list.rnc",
        "start = element list { item+, element end { empty } }\nitem = element item { attribute n { \"1\" | \"2\" }, text }\n",
    );
    let head = "<?xml-model href=\"list.rnc\" type=\"application/relax-ng-compact-syntax\"?>\n";
    let mut a = Automation::with_root(dir.path()).expect("root");
    let cases: [(&str, &str, &str); 4] = [
        ("name.xml", "<list><itme n=\"1\">a</itme><end/></list>", "<list><item n=\"1\">a</item><end/></list>"),
        ("value.xml", "<list><item n=\"3\">a</item><end/></list>", "<list><item n=\"1\">a</item><end/></list>"),
        ("attribute.xml", "<list><item>a</item><end/></list>", "<list><item n=\"1\">a</item><end/></list>"),
        ("incomplete.xml", "<list><item n=\"1\">a</item></list>", "<list><item n=\"1\">a</item><end/></list>"),
    ];
    for (name, before, after) in cases {
        let path = write(dir.path(), name, &format!("{head}{before}\n"));
        let (titles, text) = first_fix(&mut a, &path, 2);
        assert!(!titles.is_empty(), "{name}");
        assert_eq!(text, format!("{head}{after}\n"), "{name}: {titles:?}");
    }
}
