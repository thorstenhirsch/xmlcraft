//! `xquery_debug_start`, `xquery_debug_step`, `xquery_debug_state` and `xquery_debug_stop`: the XQuery debugger
//! (`xmlcraft_xquery::debug`) driven by tools, as the `xpath_debug_*` tools drive the XPath one. The places (the event stopped at, the
//! breakpoints, the frames of the call stack) are byte offsets in the query with their `line` and `column`; the nodes are the
//! document's. At most four sessions are held (apart from the XPath and XSLT ones); they end with `xquery_debug_stop` or with the
//! automation session. Nothing is changed.

use serde_json::{Value, json};
use xmlcraft_query::debug::{DebugState, Settings};
use xmlcraft_text::Buffer;

use crate::documents::json_result;
use crate::tools::ToolDef;
use crate::xpath::error_text;
use crate::xpath_debug::{Sessions, action_arg, breakpoints_arg, session_arg, state_json, wait_arg, wait_property};
use crate::xquery::{context_text, query_arg, query_options, query_properties};
use crate::xslt_debug::{MAX_BREAKPOINTS, line_offsets, lines_arg, place_json};
use crate::{Automation, Content, Result, ToolError};

/// The XQuery debugging sessions, with the text of each one's query.
#[derive(Default)]
pub(crate) struct XquerySessions {
    sessions: Sessions,
    queries: Vec<(u64, String)>,
}

impl XquerySessions {
    fn query(&self, id: u64) -> &str {
        self.queries.iter().find(|(i, _)| *i == id).map_or("", |(_, q)| q.as_str())
    }
}

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut start = query_properties();
    if let Some(map) = start.as_object_mut() {
        map.insert(
            "breakpoints".into(),
            json!({ "type": "array", "items": { "type": "integer", "minimum": 0 }, "maxItems": MAX_BREAKPOINTS, "description": "Places in the query (byte offsets) to stop at: the innermost part there; in a function's signature, the first part of its body" }),
        );
        map.insert(
            "lines".into(),
            json!({ "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_BREAKPOINTS, "description": "Lines of the query (1-based) to stop at: the first part written on the line" }),
        );
        map.insert(
            "stop_at_start".into(),
            json!({ "type": "boolean", "description": "Stop at the first event (default true); false runs to the first breakpoint" }),
        );
        map.insert("wait_ms".into(), wait_property());
    }
    let session = json!({ "type": "integer", "minimum": 1, "description": "The session (from xquery_debug_start)" });
    vec![
        ToolDef {
            name: "xquery_debug_start",
            title: "Start debugging an XQuery",
            description: "Start an XQuery 3.1 query (arguments as xquery_eval) in the debugger, on its own thread, and wait (at most `wait_ms`) until it stops: at \
                          its first event, or at a breakpoint when `stop_at_start` is false. The events are the parts of the query (FLWOR clauses, \
                          expressions, calls) as xpath_debug_start has them. Returns the `session` id and the state (see xquery_debug_state). At most 4 \
                          sessions are held; end one with xquery_debug_stop.",
            input_schema: json!({ "type": "object", "properties": start, "required": ["query"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_debug_start,
        },
        ToolDef {
            name: "xquery_debug_step",
            title: "Step the XQuery debugger",
            description: "Go on from a stop and wait (at most `wait_ms`) for the next: `into` stops at the next part gone into or item taken, `over` at the next \
                          one not inside the one stopped at (over a call: past the function's body), `out` at the next event outside it, `continue` at \
                          the next breakpoint, `pause` stops a running session at its next event. `breakpoints` (query byte offsets) replaces the \
                          breakpoints. Returns the state.",
            input_schema: json!({ "type": "object", "properties": {
                "session": session,
                "action": { "type": "string", "enum": ["into", "over", "out", "continue", "pause"] },
                "breakpoints": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "maxItems": MAX_BREAKPOINTS, "description": "New breakpoints (query byte offsets), from the next stop" },
                "wait_ms": wait_property(),
            }, "required": ["session", "action"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_debug_step,
        },
        ToolDef {
            name: "xquery_debug_state",
            title: "What the XQuery debugger shows",
            description: "The state of a session, as xpath_debug_state gives it, with the places in the query (`at`, `breakpoints`) given a `line` and \
                          `column` too. `call_stack`: the query and the declared functions running (innermost first, at most 100), a function with its \
                          `arguments` and its `place` (declaration). `variables`: the parameters of the innermost function, the for/let/some/every \
                          variables in scope and the variables read. `context`: the document (in the query's body) or a path's item. `partial`: the \
                          result so far.",
            input_schema: json!({ "type": "object", "properties": { "session": session }, "required": ["session"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_debug_state,
        },
        ToolDef {
            name: "xquery_debug_stop",
            title: "Stop the XQuery debugger",
            description: "End a session: the run is stopped and the session forgotten.",
            input_schema: json!({ "type": "object", "properties": { "session": session }, "required": ["session"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xquery_debug_stop,
        },
    ]
}

/// The state as the XPath tools give it, with the places in the query.
fn xquery_state_json(id: u64, state: &DebugState, xml: &str, query: &str) -> Value {
    let mut v = state_json(id, state, xml);
    let buffer = Buffer::from_text(query);
    if let Some(at) = &state.at
        && let Some(place) = v.get_mut("at")
    {
        let p = place_json(&at.span, &buffer);
        place["line"] = p["line"].clone();
        place["column"] = p["column"].clone();
    }
    v["breakpoints"] = json!(state.breakpoints.iter().map(|s| place_json(s, &buffer)).collect::<Vec<_>>());
    if let Some(frames) = v.get_mut("call_stack").and_then(Value::as_array_mut) {
        for (frame, f) in frames.iter_mut().zip(&state.call_stack) {
            if let Some(d) = &f.definition {
                frame["place"] = place_json(d, &buffer);
            }
        }
    }
    v
}

fn xquery_debug_start(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let query = query_arg(args)?.to_owned();
    let text = context_text(a, args, "xquery_debug_start")?;
    let options = query_options(args)?;
    let wait = wait_arg(args)?;
    let stop_at_start = match args.get("stop_at_start") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("stop_at_start is true or false".into())),
    };
    let mut breakpoints = breakpoints_arg(args)?.unwrap_or_default();
    breakpoints.extend(line_offsets(&query, &lines_arg(args)?));
    breakpoints.truncate(MAX_BREAKPOINTS);
    a.xquery_debug.sessions.make_room("xquery_debug_stop")?;
    let settings = Settings { breakpoints, stop_at_start, ..Settings::default() };
    let session = xmlcraft_xquery::debug(&query, text.as_deref(), &options, settings)
        .map_err(|e| ToolError::Failed(error_text(&e).replace("of the expression", "of the query")))?;
    let state = session.wait(wait);
    let xml = text.unwrap_or_default();
    let held = &mut a.xquery_debug;
    held.sessions.next = held.sessions.next.saturating_add(1);
    let id = held.sessions.next;
    let answer = xquery_state_json(id, &state, &xml, &query);
    held.sessions.held.push((id, session, xml));
    held.queries.retain(|(i, _)| held.sessions.held.iter().any(|(h, _, _)| h == i));
    held.queries.push((id, query));
    json_result(answer)
}

fn xquery_debug_step(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    let wait = wait_arg(args)?;
    let breakpoints = breakpoints_arg(args)?;
    let action = action_arg(args)?;
    let held = &a.xquery_debug;
    let (state, xml) = held.sessions.step(id, action, breakpoints, wait)?;
    json_result(xquery_state_json(id, &state, xml, held.query(id)))
}

fn xquery_debug_state(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    let held = &a.xquery_debug;
    let (_, session, xml) = held.sessions.get(id)?;
    json_result(xquery_state_json(id, &session.state(), xml, held.query(id)))
}

fn xquery_debug_stop(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    a.xquery_debug.sessions.stop(id)?;
    a.xquery_debug.queries.retain(|(i, _)| *i != id);
    json_result(json!({ "session": id, "stopped": true }))
}
