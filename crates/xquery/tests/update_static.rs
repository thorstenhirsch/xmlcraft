//! The XQuery Update Facility 3.0 in the parser and the static rules: every construct of its grammar (written from the
//! specification's prose), the categories of expressions (§2.2, §7) and the static errors with their codes.

use proptest::prelude::*;
use xmlcraft_xquery::ast::{Decl, Expr, InsertPosition};
use xmlcraft_xquery::parse::parse;
use xmlcraft_xquery::{Options, is_updating};
use xot::xmlname::NameStrInfo;

fn body(q: &str) -> Expr {
    match parse(q, &[]) {
        Ok(m) => match &m.body {
            Some(b) => b.value.clone(),
            None => panic!("{q:?} has no body"),
        },
        Err(e) => panic!("{q:?} should parse: {} {} at {:?}", e.code, e.message, e.span),
    }
}

fn updating(q: &str) -> bool {
    match is_updating(q, &Options::default()) {
        Ok(u) => u,
        Err(e) => panic!("{q:?} should pass the static rules: {} {}", e.code, e.message),
    }
}

fn static_error(q: &str) -> String {
    match is_updating(q, &Options::default()) {
        Ok(u) => panic!("{q:?} should be a static error (it is {})", if u { "updating" } else { "simple" }),
        Err(e) => e.code,
    }
}

#[test]
fn every_insert_position_is_read() {
    for (q, p) in [
        ("insert node <a/> into /r", InsertPosition::Into),
        ("insert nodes (<a/>, <b/>) as first into /r", InsertPosition::First),
        ("insert node <a/> as last into /r", InsertPosition::Last),
        ("insert node <a/> before /r/x", InsertPosition::Before),
        ("insert nodes <a/> after /r/x", InsertPosition::After),
    ] {
        match body(q) {
            Expr::Insert { ref position, .. } => assert_eq!(*position, p, "{q}"),
            other => panic!("{q}: {other:?}"),
        }
    }
}

#[test]
fn delete_replace_rename_copy_transform_and_invoke_are_read() {
    assert!(matches!(body("delete node /r/a"), Expr::Delete(_)));
    assert!(matches!(body("delete nodes //a"), Expr::Delete(_)));
    assert!(matches!(body("replace node /r/a with <b/>"), Expr::Replace { value_of: false, .. }));
    assert!(matches!(body("replace value of node /r/a with 'x'"), Expr::Replace { value_of: true, .. }));
    assert!(matches!(body("rename node /r/a as 'b'"), Expr::Rename { .. }));
    match body("copy $a := /r, $b := $a/x modify delete node $b return ($a, $b)") {
        Expr::CopyModify { ref copies, .. } => assert_eq!(copies.len(), 2),
        other => panic!("{other:?}"),
    }
    assert!(matches!(body("/r transform with { delete node a }"), Expr::TransformWith { body: Some(_), .. }));
    assert!(matches!(body("/r transform with {}"), Expr::TransformWith { body: None, .. }));
    assert!(matches!(body("$f => f() transform with { () }"), Expr::TransformWith { .. }));
    assert!(matches!(body("invoke updating $f(1, 2)"), Expr::UpdatingCall { .. }));
    assert!(matches!(body("invoke updating local:f#0()"), Expr::UpdatingCall { .. }));
}

#[test]
fn the_words_of_update_are_still_names_elsewhere() {
    // `insert`, `delete`, `copy`, … stay element names and function names where no update expression starts.
    assert!(matches!(body("insert"), Expr::AxisStep { .. }));
    assert!(matches!(body("delete/node"), Expr::Path { .. }));
    assert!(matches!(body("copy, rename, replace, transform"), Expr::Sequence(_)));
    assert!(matches!(body("replace('a', 'a', 'b')"), Expr::FunctionCall { .. }));
    assert!(!updating("replace('a', 'a', 'b')"));
}

#[test]
fn the_prolog_reads_updating_functions_and_revalidation() {
    let m = parse("declare revalidation skip; declare updating function local:f() { () }; declare %updating function local:g() { () }; 1", &[])
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(matches!(m.prolog.first().map(|d| &d.value), Some(Decl::Revalidation(mode)) if mode == "skip"));
    let annotated =
        m.prolog.iter().filter(|d| matches!(&d.value, Decl::Function(f) if f.annotations.iter().any(|a| a.name.local_name() == "updating"))).count();
    assert_eq!(annotated, 2, "the bare `updating` is read as %updating");
    assert!(parse("declare revalidation sometimes; 1", &[]).is_err());
}

#[test]
fn categories_follow_the_specification() {
    // §5: basic updating expressions
    for q in [
        "insert node <a/> into /r",
        "delete node /r",
        "replace node /r/a with <b/>",
        "replace value of node /r/a with 1",
        "rename node /r/a as 'b'",
        "invoke updating $f()",
    ] {
        assert!(updating(q), "{q}");
    }
    // §7: the categories pass through
    assert!(updating("(delete node /a, insert node <b/> into /r)"));
    assert!(updating("(1, delete node /a)"), "§7.6: XUF 3.0 allows a value next to updates");
    assert!(updating("for $x in /r/a return delete node $x"));
    assert!(updating("if (1) then delete node /a else ()"));
    assert!(updating("if (1) then () else delete node /a"));
    assert!(updating("switch (1) case 1 return delete node /a default return ()"));
    assert!(updating("typeswitch (1) case xs:integer return delete node /a default return ()"));
    assert!(updating("try { delete node /a } catch * { () }"));
    assert!(updating("declare updating function local:f() { delete node /a }; local:f()"));
    assert!(updating("copy $c := /r modify () return delete node /a"));
    // simple ones
    assert!(!updating("copy $c := /r modify delete node $c/a return $c"));
    assert!(!updating("/r transform with { delete node a }"));
    assert!(!updating("for $x in 1 to 3 return $x"));
    assert!(!updating("declare updating function local:f() { delete node /a }; 1"));
}

#[test]
fn updating_expressions_where_the_rules_forbid_them_are_xust0001() {
    for q in [
        "for $x in delete node /a return 1",
        "let $x := delete node /a return 1",
        "for $x in /a where delete node $x return 1",
        "for $x in /a order by delete node $x return 1",
        "if (delete node /a) then 1 else 2",
        "switch (delete node /a) case 1 return 1 default return 2",
        "switch (1) case delete node /a return 1 default return 2",
        "typeswitch (delete node /a) case xs:integer return 1 default return 2",
        "(delete node /a) + 1",
        "/r[delete node a]",
        "/r/(delete node a)",
        "-(delete node /a)",
        "some $x in delete node /a satisfies true()",
        "map { 1: delete node /a }",
        "[delete node /a]",
        "declare variable $v := delete node /a; 1",
        "declare function local:f() { delete node /a }; 1",
        "%simple function() { delete node /a }",
        "declare updating function local:f() { () }; local:f() + 1",
    ] {
        assert_eq!(static_error(q), "XUST0001", "{q}");
    }
}

#[test]
fn the_other_static_errors_have_their_codes() {
    assert_eq!(static_error("declare revalidation skip; declare revalidation skip; 1"), "XUST0003");
    assert_eq!(static_error("declare revalidation strict; 1"), "XUST0026");
    assert_eq!(static_error("declare revalidation lax; 1"), "XUST0026");
    assert_eq!(static_error("declare %updating variable $v := 1; 1"), "XUST0032");
    assert_eq!(static_error("declare %simple variable $v := 1; 1"), "XUST0032");
    assert_eq!(static_error("declare %updating %simple function local:f() { () }; 1"), "XUST0033");
    assert_eq!(static_error("declare updating %updating function local:f() { () }; 1"), "XUST0033");
    assert_eq!(static_error("%updating %simple function() { () }"), "XUST0033");
    assert_eq!(static_error("1 instance of %updating %simple function(*)"), "XUST0034");
    assert!(!updating("1 instance of %updating function(*)"));
}

#[test]
fn updating_function_assertions_in_types_are_read() {
    use xmlcraft_xquery::{Serialization, evaluate};
    let run = |q: &str| {
        let o = Options { serialize: Some(Serialization::Text), ..Options::default() };
        evaluate(q, None, &o).map(|r| r.serialized.unwrap_or_default()).unwrap_or_else(|e| panic!("{q}: {e:?}"))
    };
    // No function item this engine makes is updating: %simple and %updating (allowed) match them all.
    assert_eq!(run("(function() { 1 }) instance of %simple function(*)"), "true");
    assert_eq!(run("(function() { 1 }) instance of %updating function(*)"), "true");
    assert_eq!(run("(function() { 1 }) instance of %updating('allowed') function() as item()*"), "true");
    assert_eq!(static_error("1 instance of %updating('required') function(*)"), "XMLC0005");
    // only a function test is annotated
    assert_eq!(static_error("1 instance of %updating xs:integer"), "XPST0003");
    assert_eq!(static_error("1 instance of %simple element()"), "XPST0003");
    assert_eq!(static_error("1 instance of %updating (function(*))"), "XPST0003");
    assert_eq!(static_error("declare function local:f($x as %simple item()) { $x }; local:f(1)"), "XPST0003");
    assert_eq!(run("(function() { 1 }) instance of (%simple function(*))"), "true");
}

#[test]
fn what_xmlcraft_does_not_support_is_refused_with_its_own_code() {
    for q in [
        "fn:put(<a/>, 'x.xml')",
        "put#2",
        "%updating function() { delete node /a }",
        "function() { delete node /a }",
        "declare updating function local:f($x) { delete node $x }; local:f#1",
        "declare updating function local:f($x) { delete node $x }; local:f(?)",
        "declare updating function local:f($x) { delete node $x }; /a => local:f()",
        "declare updating function local:f() external; 1",
        "insert node (delete node /a) into /r",
        "element e { delete node /a }",
        "<e>{ delete node /a }</e>",
        "copy $c := (delete node /a) modify () return 1",
        "(delete node /a) transform with {}",
        "string(delete node /a, 1)",
        "count(delete node /a) = 1",
    ] {
        assert_eq!(static_error(q), "XMLC0005", "{q}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, .. ProptestConfig::default() })]
    /// No mutation of an updating query panics the parser or the static rules.
    #[test]
    fn no_mutated_update_query_panics(cut in 0usize..200, insert in "[ -~]{0,6}") {
        let base = "declare updating function local:f($x) { (rename node $x as 'y', replace value of node $x/@a with 1) }; \
                    for $i in /r/i return (insert node <n/> as first into $i, delete node $i/x, local:f($i)), \
                    copy $c := /r modify replace node $c/a with <b/> return $c";
        let at = base.char_indices().map(|(i, _)| i).nth(cut % base.chars().count()).unwrap_or(0);
        let mutated = format!("{}{}{}", &base[..at], insert, &base[at..]);
        let _ = is_updating(&mutated, &Options::default());
    }
}
