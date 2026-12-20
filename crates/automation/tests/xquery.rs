//! `xquery_eval`: queries with and without a document, variables, documents, serialization and errors.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn run(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("xquery_eval", &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

#[test]
fn a_query_over_a_document_lists_its_nodes_with_places_and_built_nodes_serialized() {
    let mut a = Automation::new();
    let doc = "<r>\n  <i n=\"1\">a</i>\n  <i n=\"2\">b</i>\n</r>";
    let q = "for $i in //i where $i/@n > 1 return ($i, <found n='{$i/@n}'/>)";
    let r = run(&mut a, json!({ "text": doc, "query": q, "serialize": "xml" })).expect("runs");
    assert_eq!((r["count"].as_u64(), r["engine"].as_str()), (Some(2), Some("XQuery 3.1")), "{r}");
    let i = &r["items"][0];
    assert_eq!((i["path"].as_str(), i["line"].as_u64(), i["column"].as_u64()), (Some("/r[1]/i[2]"), Some(3), Some(3)));
    let made = &r["items"][1];
    assert_eq!((made["kind"].as_str(), made.get("path"), made["text"].as_str()), (Some("element"), None, Some("<found n=\"2\"/>")));
    assert_eq!(r["serialized"], "<i n=\"2\">b</i><found n=\"2\"/>");
}

#[test]
fn a_query_runs_without_a_document_with_variables_and_documents() {
    let mut a = Automation::new();
    let q = "declare variable $n external; declare variable $who external; (for $i in 1 to $n return $i * 2, $who, count(doc('urn:d')//x))";
    let r =
        run(&mut a, json!({ "query": q, "variables": { "n": 3, "who": "me" }, "documents": { "urn:d": "<d><x/><x/></d>" }, "serialize": "text" }))
            .expect("runs");
    assert_eq!(r["serialized"], "2 4 6 me 2", "{r}");
    let j = run(&mut a, json!({ "query": "map { 'a': [1, true()] }", "serialize": "json" })).expect("runs");
    assert_eq!(j["serialized"], "{\"a\":[1,true]}");
}

#[test]
fn errors_have_their_codes_phases_and_places() {
    let mut a = Automation::new();
    let e = run(&mut a, json!({ "query": "for $x in 1 to 3 retrun $x" })).expect_err("syntax");
    assert!(e.to_string().contains("compile error") && e.to_string().contains("XPST0003") && e.to_string().contains("of the query"), "{e}");
    let e = run(&mut a, json!({ "query": "<a>{attribute b {1}, attribute b {2}}</a>" })).expect_err("run");
    assert!(e.to_string().contains("run error") && e.to_string().contains("XQDY0025"), "{e}");
    let e = run(&mut a, json!({ "query": "count(1 to 100000000)", "max_steps": 10 })).expect_err("budget");
    assert!(e.to_string().contains("XMLC0001"), "{e}");
    let e = run(&mut a, json!({ "query": "1", "serialize": "html" })).expect_err("args");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
    let e = run(&mut a, json!({ "query": "1", "variables": { "x": [1] } })).expect_err("args");
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
}

const FACT: &str =
    "declare function local:fact($n) {\n  if ($n le 1) then 1 else $n * local:fact($n - 1)\n};\nfor $x in (3, 4)\nreturn local:fact($x)";

#[test]
fn a_profile_lists_functions_clauses_and_parts_with_their_places() {
    let mut a = Automation::new();
    let r = a.call("xquery_profile", &json!({ "query": FACT })).map(|c| match c.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    });
    let r = r.expect("profiles");
    assert_eq!(r["count"], 2, "{r}");
    assert_eq!(r["items"][0]["text"], "6");
    let f = &r["functions"][0];
    assert_eq!((f["name"].as_str(), f["calls"].as_u64(), f["place"]["line"].as_u64()), (Some("local:fact#1"), Some(7), Some(1)), "{f}");
    let own = f["self_instructions"].as_u64().unwrap_or(0) + r["outside_instructions"].as_u64().unwrap_or(0);
    assert_eq!(Some(own), r["instructions"].as_u64(), "the self counts add up");
    let clauses = r["clauses"].as_array().expect("clauses");
    assert_eq!((clauses[0]["kind"].as_str(), clauses[0]["hits"].as_u64(), clauses[0]["place"]["line"].as_u64()), (Some("for"), Some(2), Some(4)));
    assert_eq!((clauses[1]["kind"].as_str(), clauses[1]["label"].as_str()), (Some("return"), Some("return local:fact($x)")));
    let call = r["tree"].as_array().and_then(|t| t.iter().find(|p| p["text"] == "local:fact($n - 1)").cloned()).expect("the recursive call");
    assert_eq!((call["hits"].as_u64(), call["line"].as_u64(), call["column"].as_u64()), (Some(5), Some(2), Some(33)));
    assert!(r["hot"].as_array().is_some_and(|h| !h.is_empty()));
    assert_eq!((r["truncated"].as_bool(), r["clauses_truncated"].as_bool(), r["tree_truncated"].as_bool()), (Some(false), Some(false), Some(false)));
}

#[test]
fn a_profile_says_when_it_lists_only_some_items_clauses_or_parts() {
    let mut a = Automation::new();
    let mut call = |args: Value| {
        a.call("xquery_profile", &args).map(|c| match c.into_iter().next() {
            Some(Content::Json(v)) => v,
            None => Value::Null,
        })
    };
    let r = call(json!({ "query": "1 to 250", "max_items": 10 })).expect("profiles");
    assert_eq!((r["count"].as_u64(), r["items"].as_array().map(Vec::len), r["truncated"].as_bool()), (Some(250), Some(10), Some(true)), "{r}");
    // 300 FLWORs of three clauses each: more clauses and parts than are listed.
    let group = vec!["for $x in 1 let $y := $x return $y"; 60].join(", ");
    let query = vec![format!("({group})"); 5].join(", ");
    let r = call(json!({ "query": query })).expect("profiles");
    assert_eq!(r["count"], 300, "{r}");
    assert_eq!(r["clauses"].as_array().map(Vec::len), Some(500), "{}", r["clause_count"]);
    assert_eq!((r["clause_count"].as_u64(), r["clauses_truncated"].as_bool()), (Some(900), Some(true)));
    assert!(r["parts"].as_u64().is_some_and(|n| n > 500));
    assert_eq!((r["tree"].as_array().map(Vec::len), r["tree_truncated"].as_bool()), (Some(500), Some(true)));
}

#[test]
fn a_profile_on_a_document_stops_at_its_limits_and_says_why_it_failed() {
    let mut a = Automation::new();
    let mut call = |args: Value| {
        a.call("xquery_profile", &args).map(|c| match c.into_iter().next() {
            Some(Content::Json(v)) => v,
            None => Value::Null,
        })
    };
    let r = call(json!({ "text": "<r><i>1</i><i>2</i></r>", "query": "for $i in //i return $i" })).expect("profiles");
    assert_eq!(r["items"][1]["path"], "/r[1]/i[2]", "{r}");
    let r = call(json!({ "query": "for $a in 1 to 1000, $b in 1 to 1000 return $a", "max_instructions": 1000 })).expect("stopped");
    assert_eq!(r["stopped"], true, "{r}");
    assert!(r["error"].as_str().is_some_and(|e| e.contains("1000 instructions")), "{r}");
    let r = call(json!({ "query": "declare function local:f($n) { local:f($n + 1) }; local:f(1)" })).expect("an error with counts");
    assert!(r["error"].is_string() && r["functions"][0]["calls"].as_u64().is_some_and(|c| c > 100), "{r}");
    let e = call(json!({ "query": "for $x in" })).expect_err("does not compile");
    assert!(e.to_string().contains("XPST0003"), "{e}");
    assert!(matches!(call(json!({ "query": "1", "max_ms": 0 })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn a_query_reads_text_files_within_the_root_and_nothing_outside_it() {
    let inside = tempfile::tempdir().expect("a folder");
    let outside = tempfile::tempdir().expect("another folder");
    std::fs::write(inside.path().join("a.txt"), "within").expect("writes");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "s3cret").expect("writes");
    let mut a = Automation::with_root(inside.path()).expect("root");
    let found = run(&mut a, json!({ "query": "unparsed-text('a.txt')", "serialize": "text" })).expect("runs");
    assert_eq!(found["serialized"].as_str(), Some("within"), "{found}");
    let secret = secret.to_string_lossy().replace('\\', "/");
    let refused = run(&mut a, json!({ "query": format!("unparsed-text-available('{secret}')"), "serialize": "text" })).expect("runs");
    assert_eq!(refused["serialized"].as_str(), Some("false"), "{refused}");
}
