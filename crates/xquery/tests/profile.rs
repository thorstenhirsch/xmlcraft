//! The XQuery profiler: the parts, clauses and declared functions of a query with their counts and places, the counts adding up,
//! and runaway queries stopped.

use xmlcraft_xquery::{ClauseKind, Limits, Options, XqueryProfile, profile};

const QUERY: &str = "declare function local:fact($n as xs:integer) as xs:integer {
  if ($n le 1) then 1 else $n * local:fact($n - 1)
};
for $x at $i in (1, 2, 3)
let $y := $x * 2
where $y > 2
order by $y descending
return local:fact($y)";

fn run(query: &str, context: Option<&str>) -> XqueryProfile {
    profile(query, context, &Options::default(), &Limits::default())
}

fn clause(p: &XqueryProfile, kind: ClauseKind) -> &xmlcraft_xquery::ClauseProfile {
    p.clauses.iter().find(|c| c.kind == kind).unwrap_or_else(|| panic!("a {kind:?} clause in {:?}", p.clauses))
}

#[test]
fn each_clause_and_function_has_its_hits_and_its_place() {
    let p = run(QUERY, None);
    let done = p.profile.result.as_ref().expect("runs");
    let values: Vec<&str> = done.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(values, ["720", "24"]);
    let kinds: Vec<ClauseKind> = p.clauses.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [ClauseKind::For, ClauseKind::Let, ClauseKind::Where, ClauseKind::OrderBy, ClauseKind::Return], "in the order of the text");
    let for_ = clause(&p, ClauseKind::For);
    assert_eq!(for_.label, "for $x at $i in (1, 2, 3)");
    assert_eq!(QUERY.get(for_.span.clone()), Some("$x at $i in (1, 2, 3)"), "the clause's place in the query");
    assert_eq!(for_.line, 4);
    assert_eq!(for_.hits, 3, "the items bound");
    assert_eq!(clause(&p, ClauseKind::Let).hits, 3, "the let is evaluated for each item");
    assert_eq!(clause(&p, ClauseKind::Where).hits, 3, "the condition is tested for each tuple");
    assert_eq!(clause(&p, ClauseKind::OrderBy).hits, 2, "two tuples pass the where and are sorted");
    let ret = clause(&p, ClauseKind::Return);
    assert_eq!(ret.label, "return local:fact($y)");
    assert_eq!(ret.hits, 2);
    for c in &p.clauses {
        assert!(c.total_instructions >= c.self_instructions, "{c:?}");
    }
    assert!(clause(&p, ClauseKind::Return).total_instructions > 0);
    // local:fact(6) and local:fact(4): 6 + 4 calls, the recursion included.
    assert_eq!(p.functions.len(), 1);
    let fact = &p.functions[0];
    assert_eq!(fact.name, "local:fact#1");
    assert!(fact.placed);
    assert_eq!(fact.line, 1);
    assert!(QUERY.get(fact.declaration.clone()).is_some_and(|d| d.starts_with("declare function local:fact")));
    assert_eq!(fact.cost.calls, 10);
    assert!(fact.cost.self_instructions > 0 && fact.cost.total_instructions >= fact.cost.self_instructions);
    // The parts are places in the query: the recursive call is one, evaluated for each call that recurses.
    let call = p.profile.nodes.iter().find(|n| QUERY.get(n.span.clone()) == Some("local:fact($n - 1)")).expect("the recursive call is a part");
    assert_eq!(call.hits, 8, "6 - 1 and 4 - 1 calls recurse");
    let condition = p.profile.nodes.iter().find(|n| n.text == "$n le 1").expect("the condition is a part");
    assert_eq!(condition.hits, 10);
}

#[test]
fn the_counts_add_up_to_the_run() {
    let p = run(QUERY, None);
    assert!(!p.profile.stopped);
    // Every instruction is charged to a declared function or to what is outside them.
    let functions: u64 = p.functions.iter().map(|f| f.cost.self_instructions).sum();
    assert_eq!(functions + p.outside.self_instructions, p.profile.instructions);
    // The parts' own instructions are each a share of the run, their totals include their parts.
    let parts: u64 = p.profile.nodes.iter().map(|n| n.self_instructions).sum();
    assert!(parts <= p.profile.instructions);
    for (i, n) in p.profile.nodes.iter().enumerate() {
        let inner: u64 = p.profile.nodes.iter().filter(|m| m.parent == Some(i)).map(|m| m.total_instructions).sum();
        assert_eq!(n.total_instructions, n.self_instructions + inner, "{n:?}");
    }
    // A recursive function's total is counted once: no more than the run.
    assert!(p.functions[0].cost.total_instructions <= p.profile.instructions);
}

#[test]
fn a_query_on_a_document_lists_its_paths_and_constructors() {
    let xml = "<shop><item n='1'><price>20</price></item><item n='2'><price>5</price></item><item n='3'><price>30</price></item></shop>";
    let q = "for $i in //item[price > 10] return <cheap n=\"{$i/@n}\">{ data($i/price) }</cheap>";
    let p = run(q, Some(xml));
    let done = p.profile.result.as_ref().expect("runs");
    assert_eq!(done.count, 2);
    let predicate = p.profile.nodes.iter().find(|n| n.text == "price > 10").expect("the predicate is a part");
    assert_eq!(predicate.hits, 3, "tested on each item");
    assert_eq!(clause(&p, ClauseKind::For).hits, 2);
    assert_eq!(clause(&p, ClauseKind::Return).hits, 2);
    assert!(p.functions.is_empty());
    assert_eq!(p.outside.self_instructions, p.profile.instructions);
}

#[test]
fn runaway_queries_are_stopped_and_never_hang() {
    // An endless loop: the instruction limit stops it, with the counts until then.
    let limits = Limits { max_instructions: 200_000, max_millis: None };
    let p = profile("for $a in 1 to 1000, $b in 1 to 1000, $c in 1 to 1000 return $c * 2", None, &Options::default(), &limits);
    assert!(p.profile.stopped);
    assert!(p.profile.result.as_ref().is_err_and(|e| e.message.contains("200000 instructions")), "{:?}", p.profile.result);
    assert!(p.clauses.iter().filter(|c| c.kind == ClauseKind::For).map(|c| c.hits).sum::<u64>() > 1000);
    // Runaway recursion: the engine's bound on the depth of calls stops it with an error.
    let p = run("declare function local:loop($n) { local:loop($n + 1) }; local:loop(0)", None);
    let e = p.profile.result.as_ref().expect_err("stopped");
    assert!(!p.profile.stopped, "an error of the engine, not the limit");
    assert_eq!(e.code, "StackOverflow", "the engine's bound on the depth of calls: {e:?}");
    assert!(p.functions[0].cost.calls >= 1000, "the calls until then are counted: {:?}", p.functions[0]);
    // The time limit (natively).
    let limits = Limits { max_instructions: u64::MAX, max_millis: Some(50) };
    let started = std::time::Instant::now();
    let p = profile("count(for $a in 1 to 1000, $b in 1 to 1000, $c in 1 to 1000 return $a)", None, &Options::default(), &limits);
    assert!(p.profile.stopped, "{:?} {}", p.profile.result, p.profile.instructions);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}

#[test]
fn queries_that_do_not_run_say_why() {
    let p = run("for $x in", None);
    let e = p.profile.result.as_ref().expect_err("does not compile");
    assert_eq!(e.code, "XPST0003");
    assert!(p.profile.nodes.is_empty() && p.clauses.is_empty());
    let p = run(".", Some("<a>"));
    assert_eq!(p.profile.result.as_ref().map_err(|e| e.phase), Err(xmlcraft_xquery::Phase::Document));
    let p = run("1 div 0", None);
    assert_eq!(p.profile.result.as_ref().map_err(|e| e.code.as_str()), Err("FOAR0001"));
    assert!(p.profile.instructions > 0);
}

#[test]
fn try_catch_window_group_and_constructors_profile() {
    let q = "declare variable $limit := 5;
for tumbling window $w in (1 to 6) start at $s when true() end at $e when $e - $s eq 1
let $sum := sum($w)
group by $big := $sum > $limit
order by $big
return <g big=\"{$big}\">{ try { $sum div 0 } catch * { count($sum) } }</g>";
    let p = run(q, None);
    let done = p.profile.result.as_ref().expect("runs");
    assert_eq!(done.count, 2, "{done:?}");
    assert_eq!(clause(&p, ClauseKind::Window).hits, 3, "three windows");
    assert_eq!(clause(&p, ClauseKind::Let).hits, 3);
    assert_eq!(clause(&p, ClauseKind::GroupBy).hits, 2, "two groups");
    assert_eq!(clause(&p, ClauseKind::Return).hits, 2);
    let catch = p.profile.nodes.iter().find(|n| n.text == "count($sum)").expect("the catch is a part");
    assert_eq!(catch.hits, 2);
    // A variable is read once where the query reads it: a global one (fetched before the operands around it), and one in an
    // attribute's value (atomized after it is read).
    let limit = p.profile.nodes.iter().find(|n| n.text == "$limit").expect("the global variable's read");
    assert_eq!(limit.hits, 3, "one comparison for each window");
    let at = q.find("{$big}").expect("in the query") + 1;
    let big = p.profile.nodes.iter().find(|n| n.span.start == at).expect("the read in the attribute");
    assert_eq!(big.hits, 2, "one for each group");
    let try_ = p.profile.nodes.iter().find(|n| n.text.starts_with("try")).expect("the try is a part");
    assert_eq!(try_.entries, 2, "the body and the handler, each a function of their own, do not enter it again");
}

#[test]
fn a_global_variable_is_read_where_the_query_reads_it() {
    let q = "declare variable $l := 5; for $i in 1 to 3 return $i > $l";
    let p = run(q, None);
    let l = p.profile.nodes.iter().find(|n| n.text == "$l").expect("the read");
    assert_eq!((l.hits, l.entries), (3, 3));
    let i = p.profile.nodes.iter().find(|n| n.text == "$i").expect("the read");
    assert_eq!(i.hits, 3);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig { cases: 64, ..Default::default() })]
    /// Whatever the query is cut to, the profiler answers (no panic) and its counts add up.
    #[test]
    fn a_cut_query_never_panics_and_its_counts_add_up(cut in 0usize..QUERY.len(), end in 0usize..QUERY.len()) {
        let (a, b) = (cut.min(end), cut.max(end));
        let (mut a, mut b) = (a, b);
        while !QUERY.is_char_boundary(a) { a -= 1; }
        while !QUERY.is_char_boundary(b) { b -= 1; }
        let q = format!("{}{}", &QUERY[..a], &QUERY[b..]);
        let p = run(&q, None);
        let functions: u64 = p.functions.iter().map(|f| f.cost.self_instructions).sum();
        if !p.profile.stopped && p.profile.instructions > 0 {
            proptest::prop_assert_eq!(functions + p.outside.self_instructions, p.profile.instructions);
        }
    }
}
