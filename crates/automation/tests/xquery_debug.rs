//! `xquery_debug_start`, `xquery_debug_step`, `xquery_debug_state` and `xquery_debug_stop`.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

const QUERY: &str =
    "declare function local:fact($n) {\n  if ($n le 1) then 1\n  else $n * local:fact($n - 1)\n};\nfor $x in (3, 4)\nreturn local:fact($x)";

#[test]
fn a_session_stops_at_a_line_inside_a_function_with_its_arguments_steps_and_ends() {
    let mut a = Automation::new();
    let r = call(&mut a, "xquery_debug_start", json!({ "query": QUERY, "lines": [3], "stop_at_start": false })).expect("starts");
    let id = r["session"].as_u64().expect("an id");
    assert_eq!(r["status"], "paused", "{r}");
    assert_eq!((r["at"]["line"].as_u64(), r["at"]["column"].as_u64()), (Some(3), Some(8)), "the first part on line 3: {r}");
    let frame = &r["call_stack"][0];
    assert_eq!(frame["function"], "local:fact#1");
    assert_eq!((frame["arguments"][0]["name"].as_str(), frame["arguments"][0]["items"][0]["text"].as_str()), (Some("$n"), Some("3")));
    assert_eq!(frame["place"]["line"], 1, "the declaration's place");
    assert_eq!(r["call_stack"][1]["function"], "the query");
    assert_eq!(r["breakpoints"][0]["line"], 3);
    assert!(r["variables"].as_array().is_some_and(|v| v.iter().any(|v| v["name"] == "$n")), "{r}");
    let r = call(&mut a, "xquery_debug_step", json!({ "session": id, "action": "continue" })).expect("steps");
    assert_eq!(r["call_stack"][0]["arguments"][0]["items"][0]["text"], "2", "the next call, one deeper: {r}");
    assert_eq!(r["call_stack"].as_array().map(Vec::len), Some(3));
    let r = call(&mut a, "xquery_debug_step", json!({ "session": id, "action": "continue", "breakpoints": [] })).expect("runs to the end");
    assert_eq!(r["status"], "finished", "{r}");
    assert_eq!(r["result"]["items"][1]["text"], "24");
    let s = call(&mut a, "xquery_debug_state", json!({ "session": id })).expect("a state");
    assert_eq!(s["status"], "finished");
    assert_eq!(call(&mut a, "xquery_debug_stop", json!({ "session": id })).expect("stops")["stopped"], true);
    assert!(call(&mut a, "xquery_debug_state", json!({ "session": id })).is_err(), "forgotten");
}

#[test]
fn a_session_on_a_document_has_its_context_and_errors_are_said() {
    let mut a = Automation::new();
    let r =
        call(&mut a, "xquery_debug_start", json!({ "text": "<r><i>1</i><i>2</i></r>", "query": "for $i in //i\nreturn data($i)" })).expect("starts");
    assert_eq!(r["context"]["item"]["kind"], "document", "{r}");
    let id = r["session"].as_u64().expect("an id");
    let mut state = r;
    for _ in 0..40 {
        if state["at"]["text"] == "data($i)" {
            break;
        }
        state = call(&mut a, "xquery_debug_step", json!({ "session": id, "action": "into" })).expect("steps");
    }
    assert_eq!(state["at"]["text"], "data($i)", "stepping reaches the return: {state}");
    let i = state["variables"].as_array().and_then(|v| v.iter().find(|v| v["name"] == "$i").cloned()).expect("$i");
    assert_eq!((i["items"][0]["path"].as_str(), i["items"][0]["line"].as_u64()), (Some("/r[1]/i[1]"), Some(1)), "{i}");
    // More breakpoints and lines together than a session holds are refused, not cut.
    let offsets: Vec<usize> = (0..60).collect();
    let lines: Vec<usize> = (1..=60).collect();
    let query = vec!["1"; 60].join(",\n");
    let e = call(&mut a, "xquery_debug_start", json!({ "query": query, "breakpoints": offsets, "lines": lines })).expect_err("too many");
    assert!(e.to_string().contains("at most 100"), "{e}");
    let e = call(&mut a, "xquery_debug_start", json!({ "query": "for $x in" })).expect_err("does not compile");
    assert!(e.to_string().contains("XPST0003"), "{e}");
    // At most four sessions are held.
    for _ in 0..3 {
        call(&mut a, "xquery_debug_start", json!({ "query": "1 to 3" })).expect("starts");
    }
    let e = call(&mut a, "xquery_debug_start", json!({ "query": "1 to 3" })).expect_err("five");
    assert!(e.to_string().contains("xquery_debug_stop"), "{e}");
}
