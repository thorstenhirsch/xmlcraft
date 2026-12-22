//! `xslt_debug_start`, `xslt_debug_step`, `xslt_debug_state` and `xslt_debug_stop`: the XSLT debugger (`xmlcraft_query::debug`,
//! `Debugger::start_xslt`) driven by tools, as the `xpath_debug_*` tools drive the XPath one. The places (the event stopped at, the
//! breakpoints, the template rules) are byte offsets in the stylesheet with their `line` and `column`; the nodes are the document's.
//! At most four sessions are held (apart from the XPath ones); they end with `xslt_debug_stop` or with the automation session.
//! Nothing is changed.

use serde_json::{Value, json};
use xmlcraft_query::debug::{DebugState, Debugger, Settings};
use xmlcraft_text::Buffer;

use crate::documents::{fail, json_result, position_json, source};
use crate::tools::ToolDef;
use crate::xpath::{error_text, item_json};
use crate::xpath_debug::{Sessions, action_arg, breakpoints_arg, session_arg, state_json, wait_arg, wait_property};
use crate::xslt::{params_arg, stylesheet_text, xslt_properties};
use crate::{Automation, Content, Result, ToolError};

/// The XSLT debugging sessions, with the text of each one's stylesheet.
#[derive(Default)]
pub(crate) struct XsltSessions {
    sessions: Sessions,
    sheets: Vec<(u64, String)>,
}

/// The most line breakpoints.
pub(crate) const MAX_BREAKPOINTS: usize = 100;

pub(crate) fn tools() -> Vec<ToolDef> {
    let mut start = xslt_properties();
    if let Some(map) = start.as_object_mut() {
        map.insert(
            "breakpoints".into(),
            json!({ "type": "array", "items": { "type": "integer", "minimum": 0 }, "maxItems": MAX_BREAKPOINTS, "description": "Places in the stylesheet (byte offsets) to stop at: in an expression its part there; at or in an instruction (xsl:for-each, xsl:if, a literal result element, …) outside its expressions the instruction's start; elsewhere in a template the template's start" }),
        );
        map.insert(
            "lines".into(),
            json!({ "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_BREAKPOINTS, "description": "Lines of the stylesheet (1-based) to stop at: the first thing written on the line, as a breakpoint there" }),
        );
        map.insert(
            "stop_at_start".into(),
            json!({ "type": "boolean", "description": "Stop at the first event (default true); false runs to the first breakpoint" }),
        );
        map.insert("wait_ms".into(), wait_property());
    }
    let session = json!({ "type": "integer", "minimum": 1, "description": "The session (from xslt_debug_start)" });
    vec![
        ToolDef {
            name: "xslt_debug_start",
            title: "Start debugging an XSLT transformation",
            description: "Start applying an XSLT stylesheet to a document in the debugger, on its own thread, and wait (at most `wait_ms`) until it stops: at its first \
                          event, or at a breakpoint when `stop_at_start` is false. The events are a template rule being applied (`enter`, at its start tag), an XSLT instruction (xsl:for-each, xsl:value-of, xsl:if, xsl:choose/when/otherwise, xsl:variable, xsl:apply-templates, a literal result element, …) starting and ending (`enter` and `exit` at its start tag, `text` its label such as `xsl:for-each select=\"item\"`, `depth` its level in its template, so that `over` skips its body and `out` stops where it ends; an `exit` has the `items` of its value), and the \
                          parts of the stylesheet's expressions (select, test, match, …) as xpath_debug_start has them. Returns the `session` id and the state (see \
                          xslt_debug_state). At most 4 sessions are held; end one with xslt_debug_stop.",
            input_schema: json!({ "type": "object", "properties": start, "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_debug_start,
        },
        ToolDef {
            name: "xslt_debug_step",
            title: "Step the XSLT debugger",
            description: "Go on from a stop and wait (at most `wait_ms`) for the next: `into` stops at the next rule or part gone into or item taken, `over` at the next \
                          one not inside the one stopped at (over a template rule: past its body and the rules it applies), `out` at the next event outside it, \
                          `continue` at the next breakpoint, `pause` stops a running session at its next event. `breakpoints` (stylesheet byte offsets) replaces \
                          the breakpoints. Returns the state.",
            input_schema: json!({ "type": "object", "properties": {
                "session": session,
                "action": { "type": "string", "enum": ["into", "over", "out", "continue", "pause"] },
                "breakpoints": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "maxItems": MAX_BREAKPOINTS, "description": "New breakpoints (stylesheet byte offsets), from the next stop" },
                "wait_ms": wait_property(),
            }, "required": ["session", "action"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_debug_step,
        },
        ToolDef {
            name: "xslt_debug_state",
            title: "What the XSLT debugger shows",
            description: "The state of a session, as xpath_debug_state gives it, with the places in the stylesheet (`at`, `breakpoints`) given a `line` and `column` \
                          too, and `templates`: the template rules being applied, the innermost first, each with its `label` (match=\"…\"), its `place` in the \
                          stylesheet and the `node` it was applied to (with its place in the document), its `position` and `last`. `variables` start with the \
                          global parameters and the values they run with, then the `xsl:variable`s in scope where the run is; `partial` is the nodes the run has built and holds.",
            input_schema: json!({ "type": "object", "properties": { "session": session }, "required": ["session"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_debug_state,
        },
        ToolDef {
            name: "xslt_debug_stop",
            title: "Stop the XSLT debugger",
            description: "End a session: the run is stopped and the session forgotten.",
            input_schema: json!({ "type": "object", "properties": { "session": session }, "required": ["session"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: xslt_debug_stop,
        },
    ]
}

pub(crate) fn place_json(span: &std::ops::Range<usize>, sheet: &Buffer) -> Value {
    let (line, column) = position_json(sheet, span.start.min(sheet.len()));
    json!({ "span": [span.start, span.end], "line": line, "column": column })
}

/// The state as the XPath tools give it, with the places in the stylesheet and the template rules.
fn xslt_state_json(id: u64, state: &DebugState, xml: &str, sheet: &str) -> Value {
    let mut v = state_json(id, state, xml);
    let buffer = Buffer::from_text(sheet);
    let document = Buffer::from_text(xml);
    if let Some(at) = &state.at
        && let Some(place) = v.get_mut("at")
    {
        let p = place_json(&at.span, &buffer);
        place["line"] = p["line"].clone();
        place["column"] = p["column"].clone();
    }
    v["breakpoints"] = json!(state.breakpoints.iter().map(|s| place_json(s, &buffer)).collect::<Vec<_>>());
    v["templates"] = json!(
        state
            .templates
            .iter()
            .map(|t| json!({
                "label": t.label,
                "place": t.span.as_ref().map_or(Value::Null, |s| place_json(s, &buffer)),
                "node": t.node.as_ref().map_or(Value::Null, |n| item_json(n, &document)),
                "position": t.position,
                "last": t.last,
            }))
            .collect::<Vec<_>>()
    );
    v
}

/// The `lines` argument: line numbers (1-based).
pub(crate) fn lines_arg(args: &Value) -> Result<Vec<usize>> {
    match args.get("lines") {
        None => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| {
                v.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| ToolError::InvalidArgs("a line is a whole number from 1".into()))
            })
            .collect(),
        Some(_) => Err(ToolError::InvalidArgs("lines is a list of line numbers".into())),
    }
}

/// The breakpoints a session starts with: the offsets of `breakpoints` and those of `lines` of `text`; more than
/// [`MAX_BREAKPOINTS`] together is refused (none is left out).
pub(crate) fn start_breakpoints(args: &Value, text: &str) -> Result<Vec<usize>> {
    let mut breakpoints = breakpoints_arg(args)?.unwrap_or_default();
    breakpoints.extend(line_offsets(text, &lines_arg(args)?));
    if breakpoints.len() > MAX_BREAKPOINTS {
        return Err(ToolError::InvalidArgs(format!("at most {MAX_BREAKPOINTS} breakpoints and lines together")));
    }
    Ok(breakpoints)
}

/// The offset of the first thing written on each of `lines` (1-based) of `text`.
pub(crate) fn line_offsets(text: &str, lines: &[usize]) -> Vec<usize> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i.saturating_add(1))).collect();
    lines
        .iter()
        .filter_map(|&line| {
            let start = *starts.get(line.checked_sub(1)?)?;
            let rest = text.get(start..)?;
            let line_text = rest.split('\n').next().unwrap_or_default();
            let skip = line_text.len() - line_text.trim_start().len();
            Some(start.saturating_add(skip))
        })
        .collect()
}

fn xslt_debug_start(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let document = source(a, args)?;
    if !document.language.is_xml() {
        return fail("xslt_debug_start reads XML documents");
    }
    let (sheet, sheet_path) = stylesheet_text(a, args, &document.text, document.path.as_deref())?;
    let sources = xmlcraft_engine::xslt::sources(crate::validate::schema_resolver(a), sheet_path.as_deref(), document.path.as_deref());
    let params = params_arg(args)?;
    let wait = wait_arg(args)?;
    let stop_at_start = match args.get("stop_at_start") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("stop_at_start is true or false".into())),
    };
    let breakpoints = start_breakpoints(args, &sheet)?;
    a.xslt_debug.sessions.make_room("xslt_debug_stop")?;
    let settings = Settings { breakpoints, stop_at_start, ..Settings::default() };
    let session = Debugger::start_xslt_from(&document.text, &sheet, &params, &sources, settings).map_err(|e| ToolError::Failed(error_text(&e)))?;
    let state = session.wait(wait);
    let held = &mut a.xslt_debug;
    held.sessions.next = held.sessions.next.saturating_add(1);
    let id = held.sessions.next;
    let answer = xslt_state_json(id, &state, &document.text, &sheet);
    held.sessions.held.push((id, session, document.text));
    held.sheets.retain(|(i, _)| held.sessions.held.iter().any(|(h, _, _)| h == i));
    held.sheets.push((id, sheet));
    json_result(answer)
}

impl XsltSessions {
    fn sheet(&self, id: u64) -> &str {
        self.sheets.iter().find(|(i, _)| *i == id).map_or("", |(_, s)| s.as_str())
    }
}

fn xslt_debug_step(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    let wait = wait_arg(args)?;
    let breakpoints = breakpoints_arg(args)?;
    let action = action_arg(args)?;
    let held = &a.xslt_debug;
    let (state, xml) = held.sessions.step(id, action, breakpoints, wait)?;
    json_result(xslt_state_json(id, &state, xml, held.sheet(id)))
}

fn xslt_debug_state(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    let held = &a.xslt_debug;
    let (_, session, xml) = held.sessions.get(id)?;
    json_result(xslt_state_json(id, &session.state(), xml, held.sheet(id)))
}

fn xslt_debug_stop(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let id = session_arg(args)?;
    a.xslt_debug.sessions.stop(id)?;
    a.xslt_debug.sheets.retain(|(i, _)| *i != id);
    json_result(json!({ "session": id, "stopped": true }))
}

#[cfg(test)]
mod tests {
    use super::line_offsets;

    #[test]
    fn a_line_is_the_first_thing_written_on_it() {
        let text = "<a>\n  <b/>\n\n  é<c/>";
        assert_eq!(line_offsets(text, &[1, 2, 3, 4, 9]), [0, 6, 11, 14]);
    }
}
