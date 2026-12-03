//! `xslt_profile`, and `xslt_debug_start`, `xslt_debug_step`, `xslt_debug_state` and `xslt_debug_stop`.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

const SHOP: &str = "<shop>\n<item><price>20</price><name>a</name></item>\n<item><price>5</price><name>b</name></item>\n</shop>";
const SHEET: &str = "<xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"3.0\">\n\
<xsl:param name=\"min\" select=\"10\"/>\n\
<xsl:template match=\"/\"><out><xsl:apply-templates select=\"shop/item[price &gt; $min]\"/></out></xsl:template>\n\
<xsl:template match=\"item\">\n\
  <x><xsl:value-of select=\"name\"/></x>\n\
</xsl:template>\n\
</xsl:stylesheet>";

#[test]
fn a_profile_lists_the_templates_and_parts_with_their_lines() {
    let mut a = Automation::new();
    let r = call(&mut a, "xslt_profile", json!({ "text": SHOP, "stylesheet": { "text": SHEET } })).expect("profiles");
    assert_eq!(r["text"].as_str(), Some("<out><x>a</x></out>"), "{r}");
    let templates = r["templates"].as_array().expect("templates");
    assert_eq!(templates[0]["label"], "match=\"/\"");
    assert_eq!((templates[1]["match"].as_str(), templates[1]["hits"].as_u64()), (Some("item"), Some(1)));
    assert_eq!(templates[1]["place"]["line"], 4);
    let own: u64 = templates.iter().filter_map(|t| t["self_instructions"].as_u64()).sum::<u64>() + r["outside_instructions"].as_u64().unwrap_or(0);
    assert_eq!(Some(own), r["instructions"].as_u64(), "the self counts add up");
    let tree = r["tree"].as_array().expect("parts");
    let name = tree.iter().find(|p| p["text"] == "5: name  (value-of/@select)").expect("the value-of");
    assert_eq!((name["line"].as_u64(), name["hits"].as_u64()), (Some(5), Some(1)));
    let r = call(&mut a, "xslt_profile", json!({ "text": SHOP, "stylesheet": { "text": SHEET }, "params": { "min": 1 } })).expect("profiles");
    assert_eq!(r["text"].as_str(), Some("<out><x>a</x><x>b</x></out>"));
    let r = call(&mut a, "xslt_profile", json!({ "text": SHOP, "stylesheet": { "text": SHEET }, "max_instructions": 50 })).expect("stopped");
    assert_eq!(r["stopped"], true, "{r}");
    assert!(call(&mut a, "xslt_profile", json!({ "text": SHOP, "stylesheet": { "text": "<nope" } })).is_err());
    assert!(matches!(
        call(&mut a, "xslt_profile", json!({ "text": SHOP, "stylesheet": { "text": SHEET }, "max_ms": 0 })),
        Err(ToolError::InvalidArgs(_))
    ));
}

#[test]
fn a_session_stops_at_a_line_steps_and_ends() {
    let mut a = Automation::new();
    let r = call(&mut a, "xslt_debug_start", json!({ "text": SHOP, "stylesheet": { "text": SHEET }, "lines": [5], "stop_at_start": false }))
        .expect("starts");
    let id = r["session"].as_u64().expect("an id");
    assert_eq!(r["status"], "paused", "{r}");
    assert_eq!((r["at"]["text"].as_str(), r["at"]["line"].as_u64()), (Some("name"), Some(5)), "the value-of on line 5");
    assert_eq!(r["templates"][0]["label"], "match=\"item\"");
    assert_eq!(r["templates"][0]["node"]["path"], "/shop[1]/item[1]");
    assert_eq!(r["templates"][0]["node"]["line"], 2, "the node's line in the document");
    assert_eq!(r["breakpoints"][0]["line"], 5);
    assert!(r["variables"].as_array().is_some_and(|v| v.iter().any(|v| v["name"] == "$min")), "{r}");
    let r = call(&mut a, "xslt_debug_step", json!({ "session": id, "action": "continue" })).expect("steps");
    assert_eq!(r["status"], "finished", "{r}");
    assert!(call(&mut a, "xslt_debug_step", json!({ "session": id, "action": "into" })).is_err(), "ended");
    let s = call(&mut a, "xslt_debug_state", json!({ "session": id })).expect("state");
    assert_eq!(s["result"]["count"], 1);
    call(&mut a, "xslt_debug_stop", json!({ "session": id })).expect("stops");
    assert!(call(&mut a, "xslt_debug_state", json!({ "session": id })).is_err(), "a stopped session is forgotten");
}

#[test]
fn at_most_four_sessions_are_held_and_bad_input_is_refused() {
    let mut a = Automation::new();
    let mut ids = Vec::new();
    for _ in 0..4 {
        let r = call(&mut a, "xslt_debug_start", json!({ "text": SHOP, "stylesheet": { "text": SHEET } })).expect("starts");
        assert_eq!(r["status"], "paused");
        assert_eq!(r["at"]["text"], "template match=\"/\"");
        ids.push(r["session"].as_u64().expect("an id"));
    }
    let e = call(&mut a, "xslt_debug_start", json!({ "text": SHOP, "stylesheet": { "text": SHEET } })).expect_err("capped");
    assert!(e.to_string().contains("xslt_debug_stop"), "{e}");
    // The XPath debugger has its own four.
    call(&mut a, "xpath_debug_start", json!({ "text": SHOP, "expression": "1" })).expect("an XPath session");
    let r = call(&mut a, "xslt_debug_step", json!({ "session": ids[0], "action": "over" })).expect("steps");
    assert_eq!(r["status"], "finished", "over the first rule is the end: {r}");
    for id in ids {
        call(&mut a, "xslt_debug_stop", json!({ "session": id })).expect("stops");
    }
    let e = call(&mut a, "xslt_debug_start", json!({ "text": SHOP, "stylesheet": { "text": "<x/>" } })).expect_err("not a stylesheet");
    assert!(e.to_string().contains("compile"), "{e}");
    assert!(matches!(
        call(&mut a, "xslt_debug_start", json!({ "text": SHOP, "stylesheet": { "text": SHEET }, "lines": [0] })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(call(&mut a, "xslt_debug_step", json!({ "session": 1, "action": "sideways" })), Err(ToolError::InvalidArgs(_))));
}
