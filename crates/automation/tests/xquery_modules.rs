//! `import module` in the XQuery tools: library modules read through the session's resolver relative to the query's file (or the
//! document's), through the catalogs, and never from outside the root.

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

const LIB: &str = "module namespace m = 'urn:m';
import module namespace c = 'urn:c' at '../common/c.xqm';
declare function m:greet($who) { c:hello() || ', ' || $who };
declare %private function m:secret() { 42 };";
const COMMON: &str = "module namespace c = 'urn:c'; declare function c:hello() { 'hello' };";

#[test]
fn a_query_file_imports_modules_relative_to_itself_and_theirs_relative_to_them() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(root, "lib/m.xqm", LIB);
    write(root, "common/c.xqm", COMMON);
    let main = write(root, "q/main.xq", "import module namespace m = 'urn:m' at '../lib/m.xqm'; m:greet(/r/@who/string())");
    let doc = write(root, "data/doc.xml", "<r who='world'/>");
    let mut a = Automation::with_root(root).expect("root");
    let r = call(&mut a, "xquery_eval", json!({ "query_path": main, "path": doc, "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "hello, world", "{r}");
    // The same query typed in: its hints are relative to the document's folder.
    let q = "import module namespace m = 'urn:m' at '../lib/m.xqm'; m:greet('doc')";
    let r = call(&mut a, "xquery_eval", json!({ "query": q, "path": doc, "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "hello, doc", "{r}");
    // A private function is not the importer's.
    let e = call(&mut a, "xquery_eval", json!({ "query": "import module namespace m = 'urn:m' at '../lib/m.xqm'; m:secret()", "path": doc }))
        .expect_err("private");
    assert!(e.to_string().contains("XPST0017") && e.to_string().contains("private"), "{e}");
    // An open query document is the query, and its file the base.
    let opened = call(&mut a, "doc_open", json!({ "path": main })).expect("opens");
    let id = opened["id"].as_u64().expect("an id");
    let r = call(&mut a, "xquery_eval", json!({ "query_id": id, "text": "<r who='open'/>", "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "hello, open", "{r}");
    // One query only.
    let e = call(&mut a, "xquery_eval", json!({ "query": "1", "query_path": main })).expect_err("two queries");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
    let e = call(&mut a, "xquery_eval", json!({})).expect_err("no query");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
}

#[test]
fn a_module_outside_the_root_is_not_read() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().join("project");
    write(dir.path(), "secret.xqm", "module namespace s = 'urn:s'; declare function s:f() { 'secret' };");
    // … nor a module inside the root that imports one outside it.
    write(
        &root,
        "lib/hop.xqm",
        "module namespace h = 'urn:h'; import module namespace s = 'urn:s' at '../../secret.xqm'; declare function h:f() { s:f() };",
    );
    let main = write(&root, "main.xq", "import module namespace s = 'urn:s' at '../secret.xqm'; s:f()");
    let hop = write(&root, "hop.xq", "import module namespace h = 'urn:h' at 'lib/hop.xqm'; h:f()");
    let absolute = dir.path().join("secret.xqm");
    let mut a = Automation::with_root(&root).expect("root");
    for args in [
        json!({ "query_path": main }),
        json!({ "query_path": hop }),
        json!({ "query": format!("import module namespace s = 'urn:s' at '{}'; s:f()", absolute.to_str().expect("utf-8")) }),
    ] {
        let e = call(&mut a, "xquery_eval", args.clone()).expect_err("outside the root");
        assert!(e.to_string().contains("XQST0059") && !e.to_string().contains("'secret'"), "{args}: {e}");
    }
    // The query file itself must be inside the root.
    let e = call(&mut a, "xquery_eval", json!({ "query_path": absolute.to_str().expect("utf-8") })).expect_err("outside");
    assert!(e.to_string().contains("outside the root") && !e.to_string().contains("secret'"), "{e}");
}

#[test]
fn the_catalogs_map_a_namespace_or_a_location_to_a_module() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(root, "mods/cat.xqm", "module namespace k = 'urn:cat'; declare function k:f() { 'from the catalog' };");
    write(root, "mods/web.xqm", "module namespace w = 'urn:web'; declare function w:f() { 'rewritten' };");
    let mods = root.join("mods").to_str().expect("utf-8").replace('\\', "/");
    let catalog = write(
        root,
        "catalog.xml",
        &format!(
            r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><uri name="urn:cat" uri="mods/cat.xqm"/><rewriteURI uriStartString="http://example.com/xq/" rewritePrefix="file://{mods}/"/></catalog>"#
        ),
    );
    let mut a = Automation::with_root(root).expect("root");
    a.network().set_user_catalogs(vec![catalog]);
    let r = call(&mut a, "xquery_eval", json!({ "query": "import module namespace k = 'urn:cat'; k:f()", "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "from the catalog", "{r}");
    let q = "import module namespace w = 'urn:web' at 'http://example.com/xq/web.xqm'; w:f()";
    let r = call(&mut a, "xquery_eval", json!({ "query": q, "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "rewritten", "{r}");
    // Without a catalog entry an http location is not downloaded here (the session has no client): not found.
    let e = call(&mut a, "xquery_eval", json!({ "query": "import module namespace n = 'urn:n' at 'http://example.com/other/n.xqm'; 1" }))
        .expect_err("not found");
    assert!(e.to_string().contains("XQST0059"), "{e}");
}

#[test]
fn the_other_xquery_tools_read_modules_too() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(root, "lib/n.xqm", "module namespace n = 'urn:n'; declare function n:name() { 'renamed' }; declare function n:twice($x) { $x * 2 };");
    let update = write(root, "u.xq", "import module namespace n = 'urn:n' at 'lib/n.xqm'; rename node /r/a as n:name()");
    let profile = write(root, "p.xq", "import module namespace n = 'urn:n' at 'lib/n.xqm'; for $i in 1 to 3 return n:twice($i)");
    let mut a = Automation::with_root(root).expect("root");
    let u = call(&mut a, "xquery_update", json!({ "query_path": update, "text": "<r><a/></r>" })).expect("previews");
    assert_eq!(u["text"], "<r><renamed/></r>", "{u}");
    let p = call(&mut a, "xquery_profile", json!({ "query_path": profile })).expect("profiles");
    assert_eq!(p["count"], 3, "{p}");
    let d = call(&mut a, "xquery_debug_start", json!({ "query_path": profile, "stop_at_start": false })).expect("debugs");
    assert!(d["session"].as_u64().is_some(), "{d}");
}

#[test]
fn an_unsaved_query_document_imports_relative_to_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(root, "data/lib/m.xqm", "module namespace m = 'urn:m'; declare function m:f() { 'beside the document' };");
    let doc = write(root, "data/doc.xml", "<r/>");
    let mut a = Automation::with_root(root).expect("root");
    let made = call(&mut a, "doc_new", json!({ "text": "import module namespace m = 'urn:m' at 'lib/m.xqm'; m:f()" })).expect("a new document");
    let id = made["id"].as_u64().expect("an id");
    let r = call(&mut a, "xquery_eval", json!({ "query_id": id, "path": doc, "serialize": "text" })).expect("runs");
    assert_eq!(r["serialized"], "beside the document", "{r}");
}
