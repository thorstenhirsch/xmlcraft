//! `xquery_complete`, `xquery_hover` and `xquery_definition` on query files with modules inside the root (and one outside it).

use std::path::Path;

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn write(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    std::fs::write(&path, body).expect("writes");
    path.to_str().expect("utf-8").to_owned()
}

const LIB: &str = "module namespace m = 'urn:m';\ndeclare variable $m:limit := 3;\ndeclare function m:greet($who) { 'hi ' || $who };\ndeclare %private function m:hidden() { 1 };";
const MAIN: &str = "import module namespace g = 'urn:m' at 'lib/m.xqm';\nlet $n := 2\nreturn (g:greet('x'), $g:limit, //item/@n, count(1))";

fn labels(v: &Value) -> Vec<String> {
    v["items"].as_array().map(|a| a.iter().filter_map(|i| i["label"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

#[test]
fn completion_offers_the_public_names_of_imported_modules_and_the_context_document_s_names() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(root, "lib/m.xqm", LIB);
    let main = write(root, "main.xq", MAIN);
    let doc = write(root, "shop.xml", "<shop><item n='1' size='s'/></shop>");
    let mut a = Automation::with_root(root).expect("root");
    let at = |needle: &str| MAIN.find(needle).expect("there") + needle.len();
    let g = call(&mut a, "xquery_complete", json!({ "path": main, "offset": at("(g:") })).expect("completes");
    assert_eq!(labels(&g), ["g:greet"], "{g}");
    assert_eq!(g["items"][0]["detail"], "g:greet($who)");
    assert!(g["modules"][0].as_str().is_some_and(|m| m.ends_with("m.xqm")), "{g}");
    let v = call(&mut a, "xquery_complete", json!({ "path": main, "offset": at(", $") })).expect("completes");
    assert_eq!(labels(&v), ["$n", "$g:limit"], "{v}");
    let attrs = call(&mut a, "xquery_complete", json!({ "path": main, "offset": at("@"), "context_path": doc })).expect("completes");
    assert_eq!(labels(&attrs), ["n", "size"], "{attrs}");
    let c = call(&mut a, "xquery_complete", json!({ "text": "cou", "offset": 3 })).expect("completes");
    let count = c["items"].as_array().and_then(|a| a.iter().find(|i| i["label"] == "count")).expect("count");
    assert_eq!((count["kind"].as_str(), count["detail"].as_str()), (Some("function"), Some("count($arg)")));
    assert!(count["info"].as_str().is_some_and(|i| !i.is_empty()));
    // A place inside a character is refused; a document that is not a query too.
    let e = call(&mut a, "xquery_complete", json!({ "text": "'é'", "offset": 2 })).expect_err("mid-character");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
    let e = call(&mut a, "xquery_complete", json!({ "path": doc, "offset": 0 })).expect_err("not a query");
    assert!(e.to_string().contains("XQuery"), "{e}");
}

#[test]
fn hover_and_definition_reach_into_the_module_file() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    let lib = write(root, "lib/m.xqm", LIB);
    let main = write(root, "main.xq", MAIN);
    let mut a = Automation::with_root(root).expect("root");
    let at = |needle: &str| MAIN.find(needle).expect("there") + 1;
    let h = call(&mut a, "xquery_hover", json!({ "path": main, "offset": at("g:greet") })).expect("hovers");
    assert_eq!((h["found"].as_bool(), h["title"].as_str()), (Some(true), Some("g:greet($who)")), "{h}");
    let h = call(&mut a, "xquery_hover", json!({ "path": main, "offset": at("count") })).expect("hovers");
    assert_eq!(h["title"], "count($arg)");
    let d = call(&mut a, "xquery_definition", json!({ "path": main, "offset": at("g:greet") })).expect("finds");
    assert_eq!((d["found"].as_bool(), d["kind"].as_str(), d["line"].as_u64()), (Some(true), Some("function"), Some(3)), "{d}");
    let canonical = |p: &str| std::fs::canonicalize(p).expect("exists");
    assert!(d["file"].as_str().is_some_and(|f| canonical(f) == canonical(&lib)), "{d}");
    let d = call(&mut a, "xquery_definition", json!({ "path": main, "offset": at("$g:limit") })).expect("finds");
    assert_eq!((d["kind"].as_str(), d["line"].as_u64(), d["column"].as_u64()), (Some("variable"), Some(2), Some(18)), "{d}");
    let n = MAIN.rfind("$n").map_or(0, |n| n + 1);
    let d = call(&mut a, "xquery_definition", json!({ "path": main, "offset": n })).expect("finds");
    assert_eq!((d["file"].is_null(), d["line"].as_u64()), (true, Some(2)), "the let in the query itself: {d}");
}

#[test]
fn a_module_outside_the_root_is_not_read_for_completion_or_definition() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().join("project");
    write(dir.path(), "m.xqm", LIB);
    let text = "import module namespace g = 'urn:m' at '../m.xqm';\ng:greet('x')";
    let main = write(&root, "main.xq", text);
    let mut a = Automation::with_root(&root).expect("root");
    let c = call(&mut a, "xquery_complete", json!({ "path": main, "offset": text.find("g:gr").expect("there") + 4 })).expect("completes");
    assert!(labels(&c).is_empty() && c["modules"].as_array().is_some_and(Vec::is_empty), "{c}");
    let d = call(&mut a, "xquery_definition", json!({ "path": main, "offset": text.find("g:greet").expect("there") + 1 }));
    match d {
        Ok(d) => assert_eq!(d["found"], false, "{d}"),
        Err(e) => assert!(!e.to_string().contains("hi "), "{e}"),
    }
}

#[test]
fn xpath_complete_gives_the_names_at_that_step_of_the_path_and_reads_only_inside_the_root() {
    let root = tempfile::tempdir().expect("root");
    let outside = tempfile::tempdir().expect("outside");
    let doc = root.path().join("d.xml");
    std::fs::write(&doc, "<list><item id='1'><name/></item><other/></list>").expect("writes");
    std::fs::write(outside.path().join("o.xml"), "<secret/>").expect("writes");
    let mut a = Automation::with_root(root.path()).expect("root");
    let labels = |v: &Value| v["items"].as_array().into_iter().flatten().filter_map(|i| i["label"].as_str().map(str::to_owned)).collect::<Vec<_>>();
    let at = call(&mut a, "xpath_complete", json!({ "path": doc, "expression": "/list/" })).expect("completes");
    assert_eq!(labels(&at).get(..2), Some(&["item".to_owned(), "other".to_owned()][..]), "{at}");
    let attributes = call(&mut a, "xpath_complete", json!({ "path": doc, "expression": "//item[@", "offset": 8 })).expect("completes");
    assert_eq!(labels(&attributes), ["id"]);
    let f = call(&mut a, "xpath_complete", json!({ "text": "<a/>", "expression": "string-le" })).expect("completes");
    assert!(f["items"][0]["detail"].as_str().is_some_and(|d| d.starts_with("string-length(")), "{f}");
    let e = call(&mut a, "xpath_complete", json!({ "text": "<a/>", "expression": "é", "offset": 1 })).expect_err("mid-character").to_string();
    assert!(e.contains("offset"), "{e}");
    let e = call(&mut a, "xpath_complete", json!({ "path": outside.path().join("o.xml"), "expression": "/" })).expect_err("outside").to_string();
    assert!(!e.contains("secret"), "{e}");
}
