//! The XQuery debugger: stops at places in the query, breakpoints inside a declared function with its arguments, stepping into,
//! over and out, the variables in scope, the context item and the result so far, and runaway queries stopped without a hang.

use std::time::{Duration, Instant};

use xmlcraft_query::debug::{Action, DebugState, EventKind, Session, Settings, Status};
use xmlcraft_xquery::debug;
use xmlcraft_xquery::{Limits, Options};

const WAIT: Duration = Duration::from_secs(10);

const QUERY: &str = "declare function local:fact($n) {
  if ($n le 1) then 1 else $n * local:fact($n - 1)
};
for $x at $i in (3, 4)
let $y := $x + 1
where $x > 1
return local:fact($x)";

fn start(query: &str, context: Option<&str>, settings: Settings) -> Session {
    debug(query, context, &Options::default(), settings).expect("compiles")
}

fn at_text(state: &DebugState) -> String {
    state.at.as_ref().map(|a| a.text.clone()).unwrap_or_default()
}

fn variable(state: &DebugState, name: &str) -> Option<String> {
    state.variables.iter().find(|v| v.name == name).map(|v| v.items.iter().map(|i| i.text.clone()).collect::<Vec<_>>().join(", "))
}

/// The offset of the first `text` in the query (after `after`).
fn offset(query: &str, text: &str, after: usize) -> usize {
    query.get(after..).and_then(|q| q.find(text)).map(|i| i + after).expect("in the query")
}

/// Step with `action` until the run ends; every stop on the way.
fn run_through(session: &Session, action: Action) -> (Vec<DebugState>, DebugState) {
    let mut stops = Vec::new();
    let mut state = session.wait(WAIT);
    while state.status == Status::Paused {
        assert!(stops.len() < 5000, "too many stops");
        stops.push(state.clone());
        assert!(session.step(action));
        state = session.wait(WAIT);
    }
    (stops, state)
}

#[test]
fn a_breakpoint_inside_a_function_stops_with_its_arguments_and_call_stack() {
    let at = offset(QUERY, "local:fact($n - 1)", 0);
    let settings = Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() };
    let session = start(QUERY, None, settings);
    let first = session.wait(WAIT);
    assert_eq!(first.status, Status::Paused, "{first:?}");
    assert_eq!(at_text(&first), "local:fact($n - 1)", "the innermost part at the offset: the recursive call");
    assert_eq!(first.at.as_ref().map(|a| a.span.start), Some(at), "a place in the query");
    let names: Vec<&str> = first.call_stack.iter().map(|f| f.function.as_str()).collect();
    assert_eq!(names, ["local:fact#1", "the query"], "the declared function, then the query (no engine helpers)");
    let args: Vec<(String, String)> =
        first.call_stack[0].arguments.iter().map(|a| (a.name.clone(), a.items.iter().map(|i| i.text.clone()).collect())).collect();
    assert_eq!(args, [("$n".to_owned(), "3".to_owned())], "the first call: local:fact(3)");
    assert_eq!(variable(&first, "$n").as_deref(), Some("3"), "the parameter is a variable of the frame");
    assert!(first.call_stack[0].definition.as_ref().is_some_and(|d| d.start == 0), "where the function is declared");
    assert_eq!(first.breakpoints.first().map(|b| b.start), Some(at));
    // Continue: the recursion stops at the same place with the next argument, one frame deeper.
    assert!(session.step(Action::Continue));
    let second = session.wait(WAIT);
    assert_eq!(second.call_stack.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(), ["local:fact#1", "local:fact#1", "the query"]);
    assert_eq!(variable(&second, "$n").as_deref(), Some("2"));
    assert_eq!(second.call_stack[1].arguments[0].items[0].text, "3", "the caller's argument");
    // Step out: the run stops when it leaves the part stopped at's parent, once local:fact(2) has returned to local:fact(3).
    assert!(session.step(Action::Out));
    let out = session.wait(WAIT);
    assert_eq!(out.status, Status::Paused);
    assert_eq!(out.at.as_ref().map(|a| a.kind), Some(EventKind::Exit));
    assert_eq!(out.call_stack.len(), 2, "{:?}", out.call_stack);
    assert_eq!(variable(&out, "$n").as_deref(), Some("3"));
    session.stop();
    let end = session.wait(WAIT);
    assert_eq!(end.status, Status::Stopped);
}

#[test]
fn stepping_shows_the_flwor_variables_in_scope_and_the_result_so_far() {
    let session = start(QUERY, None, Settings::default());
    let (stops, end) = run_through(&session, Action::Into);
    assert_eq!(end.status, Status::Finished);
    let result = end.result.expect("a result").expect("runs");
    assert_eq!(result.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["6", "24"]);
    // In the where clause: $x and its position $i from the for, $y from the let (in scope, not read yet).
    let wheres: Vec<(Option<String>, Option<String>, Option<String>)> =
        stops.iter().filter(|s| at_text(s) == "$x > 1").map(|s| (variable(s, "$x"), variable(s, "$i"), variable(s, "$y"))).collect();
    assert_eq!(
        wheres,
        [(Some("3".into()), Some("1".into()), Some("4".into())), (Some("4".into()), Some("2".into()), Some("5".into()))],
        "the variables in scope at each test of the where"
    );
    // The for takes its items one by one.
    let items = stops.iter().filter(|s| at_text(s) == "for $x at $i in (3, 4)" && s.at.as_ref().is_some_and(|a| a.kind == EventKind::Iterate));
    assert_eq!(items.count(), 2);
    // The result so far: the first item is there when the second return starts.
    let second_return = stops.iter().filter(|s| at_text(s) == "local:fact($x)").nth(1).expect("the second return");
    assert_eq!(second_return.partial.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["6"]);
    assert!(stops.iter().all(|s| s.call_stack.len() <= 6), "never deeper than the recursion");
}

#[test]
fn stepping_over_a_call_skips_the_function_body() {
    let at = offset(QUERY, "local:fact($x)", 0);
    let settings = Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() };
    let session = start(QUERY, None, settings);
    let first = session.wait(WAIT);
    assert_eq!(at_text(&first), "local:fact($x)");
    session.set_breakpoints(Vec::new());
    assert!(session.step(Action::Over));
    let next = session.wait(WAIT);
    // The next stop is not inside local:fact: the for, going on to its next item.
    assert_eq!(next.status, Status::Paused);
    assert_eq!(next.call_stack.len(), 1, "{:?}", next.call_stack);
    assert_eq!(at_text(&next), "for $x at $i in (3, 4)");
    assert_eq!(next.stops, first.stops + 1, "no stop in between");
}

#[test]
fn a_breakpoint_on_a_line_stops_at_its_first_part_and_the_context_is_the_document() {
    let xml = "<shop><item n='1'>a</item><item n='2'>b</item></shop>";
    let q = "let $all := //item\nfor $i in $all\n  where $i/@n > 1\nreturn string($i)";
    // At the start of the line of the where: its condition.
    let line = offset(q, "  where", 0);
    let session = start(q, Some(xml), Settings { breakpoints: vec![line], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(at_text(&first), "where $i/@n > 1", "the where clause");
    assert_eq!(first.variables.iter().find(|v| v.name == "$all").map(|v| v.count), Some(2), "the let's value");
    assert!(first.variables.iter().any(|v| v.name == "$i" && v.items[0].path.as_deref() == Some("/shop[1]/item[1]")), "{:?}", first.variables);
    let context = first.context.as_ref().expect("the body's context is the document");
    assert_eq!(context.item.kind, "document");
    session.stop();
    // In a function's signature: its body.
    let q = "declare function local:twice($a) {\n  $a * 2\n};\nlocal:twice(21)";
    let session = start(q, None, Settings { breakpoints: vec![5], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(at_text(&first), "$a * 2");
    assert!(first.context.is_none(), "a function has no context item");
    session.stop();
}

#[test]
fn the_call_stack_leaves_out_the_engine_helpers() {
    // A try is run by a helper of the prelude that calls the body: the stack lists the body, the function and the query.
    let q = "declare function local:safe($d) {\n  try { 10 div $d } catch * { -1 }\n};\nlocal:safe(0)";
    let at = offset(q, "10 div $d", 0);
    let session = start(q, None, Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(at_text(&first), "10", "the innermost part at the offset");
    let names: Vec<&str> = first.call_stack.iter().map(|f| f.function.as_str()).collect();
    assert_eq!(names.last(), Some(&"the query"));
    assert!(names.contains(&"local:safe#1"), "{names:?}");
    assert!(names.iter().all(|n| !n.contains("xmlcraft")), "no helper of the prelude: {names:?}");
    assert_eq!(names.len(), 3, "the try's body, the function and the query: {names:?}");
    let (stops, end) = run_through(&session, Action::Into);
    assert!(stops.iter().any(|s| at_text(s) == "-1"), "the handler runs");
    assert_eq!(end.result.and_then(|r| r.ok()).map(|r| r.items[0].text.clone()).as_deref(), Some("-1"));
    // A window's condition is called by a helper of the prelude (which has no place in the query): it is left out.
    let q = "for tumbling window $w in (1 to 4) start when true() end at $e when $e mod 2 eq 0\nreturn sum($w)";
    let at = offset(q, "$e mod 2", 0);
    let session = start(q, None, Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(first.status, Status::Paused, "{:?}", first.result);
    let names: Vec<&str> = first.call_stack.iter().map(|f| f.function.as_str()).collect();
    assert_eq!(names.len(), 2, "the condition and the query: {names:?}");
    assert_eq!(names.last(), Some(&"the query"));
    assert!(first.call_stack[0].definition.is_some(), "the condition's place: {:?}", first.call_stack[0]);
}

#[test]
fn runaway_queries_end_without_a_hang() {
    // Endless recursion: the engine's bound on the depth of calls ends it with an error; the call stack is cut.
    let q = "declare function local:loop($n) { local:loop($n + 1) }; local:loop(0)";
    let at = offset(q, "local:loop($n + 1)", 0);
    let session = start(q, None, Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(first.status, Status::Paused);
    session.set_breakpoints(Vec::new());
    assert!(session.step(Action::Continue));
    let started = Instant::now();
    let end = session.wait(Duration::from_secs(60));
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(end.status, Status::Finished, "{:?}", end.result);
    assert!(end.result.as_ref().is_some_and(|r| r.is_err()));
    // A deep stop lists at most the innermost hundred frames.
    let session = start(q, None, Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let mut state = session.wait(WAIT);
    for _ in 0..150 {
        assert!(session.step(Action::Continue));
        state = session.wait(WAIT);
    }
    assert_eq!(state.call_stack.len(), xmlcraft_query::debug::MAX_FRAMES + 1, "the innermost frames and a line for the rest");
    assert!(state.call_stack.last().is_some_and(|f| f.function.contains("more calls")));
    drop(session);
    // An endless loop: the session's limit stops it.
    let limits = Limits { max_instructions: 100_000, max_millis: None };
    let session =
        start("count(for $a in 1 to 1000, $b in 1 to 1000 return $a)", None, Settings { stop_at_start: false, limits, ..Settings::default() });
    let end = session.wait(Duration::from_secs(60));
    assert_eq!(end.status, Status::Stopped);
    assert!(end.result.is_some_and(|r| r.is_err_and(|e| e.message.contains("100000 instructions"))));
}

#[test]
fn a_query_that_does_not_compile_is_an_error_at_once_and_a_bad_document_ends_the_session() {
    assert!(debug("for $x in", None, &Options::default(), Settings::default()).is_err_and(|e| e.code == "XPST0003"));
    let session = start(".", Some("<a>"), Settings::default());
    let end = session.wait(WAIT);
    assert_eq!(end.status, Status::Finished);
    assert!(end.result.is_some_and(|r| r.is_err_and(|e| e.phase == xmlcraft_xquery::Phase::Document)));
}

/// The first stop at `text` (stepping into), with every stop before it.
fn stop_at(query: &str, text: &str) -> DebugState {
    let session = start(query, None, Settings::default());
    let mut state = session.wait(WAIT);
    let mut steps = 0;
    while state.status == Status::Paused && at_text(&state) != text {
        steps += 1;
        assert!(steps < 2000, "no stop at {text:?}");
        assert!(session.step(Action::Into));
        state = session.wait(WAIT);
    }
    assert_eq!(state.status, Status::Paused, "a stop at {text:?}: {state:?}");
    session.stop();
    state
}

#[test]
fn an_outer_let_shadowed_by_an_inner_one_is_shown_again_after_the_inner_scope() {
    // (Values computed, not constants: a constant is no binding of its own in the engine's code.)
    let query = "let $a := 0 + 1\nlet $r := (let $a := 1 + 1 return $a * 10)\nreturn ($r + $a)";
    let inner = stop_at(query, "$a * 10");
    assert_eq!(variable(&inner, "$a").as_deref(), Some("2"), "the inner one, while it is in scope");
    // (Stopped before `$a` is read: the value is the binding's.)
    let after = stop_at(query, "($r + $a)");
    assert_eq!(variable(&after, "$a").as_deref(), Some("1"), "the outer one again: {:?}", after.variables);
}

/// (Loops are forgotten when their values leave the stack, which is at the end of their scope: no check of the text is needed.)
#[test]
fn a_loop_variable_is_shown_only_in_its_scope() {
    let query = "for $a in (1, 2)\nreturn ((for $b in (10, 20) return $b), $a * 100)";
    let inside = stop_at(query, "$b");
    assert_eq!(variable(&inside, "$b").as_deref(), Some("10"));
    let after = stop_at(query, "$a * 100");
    assert_eq!(variable(&after, "$a").as_deref(), Some("1"));
    assert_eq!(variable(&after, "$b"), None, "the inner for's variable is out of scope: {:?}", after.variables);
    // A for whose value is a let's: its value is left where the loop's own values were.
    let query = "let $s := (for $b in (10, 20) return $b * 1)\nreturn count($s)";
    let after = stop_at(query, "count($s)");
    assert_eq!(variable(&after, "$b"), None, "the for's variable is out of scope after it: {:?}", after.variables);
}

#[test]
fn grouping_and_counting_variables_are_shown_before_they_are_read() {
    let grouped = stop_at("for $x in (1, 2, 3, 4)\ngroup by $k := $x mod 2\nreturn count($x)", "count($x)");
    assert_eq!(variable(&grouped, "$k").as_deref(), Some("1"), "the first group's key: {:?}", grouped.variables);
    assert_eq!(variable(&grouped, "$x").as_deref(), Some("1, 3"), "the group's items");
    let counted = stop_at("for $x in (5, 6)\nlet $y := $x * 2\ncount $c\nreturn ($x + $y)", "($x + $y)");
    assert_eq!(variable(&counted, "$c").as_deref(), Some("1"), "{:?}", counted.variables);
    assert_eq!(variable(&counted, "$x").as_deref(), Some("5"), "bound again after the count");
    assert_eq!(variable(&counted, "$y").as_deref(), Some("10"));
    // A typed one is read where it is bound, by its type check: it is shown from there.
    let typed = stop_at("for $x in (1, 2, 3, 4)\ngroup by $k as xs:integer := $x mod 2\nreturn count($x)", "count($x)");
    assert_eq!(variable(&typed, "$k").as_deref(), Some("1"), "{:?}", typed.variables);
    let window = stop_at(
        "for tumbling window $w as xs:integer+ in (1, 2, 3, 4)\nstart when true() end at $e when $e mod 2 eq 0\nreturn count($w)",
        "count($w)",
    );
    assert_eq!(variable(&window, "$w").as_deref(), Some("1, 2"), "{:?}", window.variables);
    let some = stop_at("some $q as xs:integer in (5, 6) satisfies $q gt 5", "$q gt 5");
    assert_eq!(variable(&some, "$q").as_deref(), Some("5"));
    let ordered = stop_at("for $x in (2, 1)\nlet $y := -$x\norder by $x\nreturn ($x, $y)", "($x, $y)");
    assert_eq!((variable(&ordered, "$x").as_deref(), variable(&ordered, "$y").as_deref()), (Some("1"), Some("-1")), "{:?}", ordered.variables);
}
