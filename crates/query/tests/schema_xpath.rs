//! The XPath engine for the expressions of an XSD 1.1 schema: what it evaluates, the typed values it sees, and the fences around a run
//! (no files, network or environment; bounded steps, recursion and sizes; never valid when stopped).

use std::time::{Duration, Instant};

use xmlcraft_query::{SchemaXPath, SchemaXPathLimits};
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::xdm::{AssertionHost, Tree, TreeAttribute, TreeNode, Truth, Typed, TypedAtomic, XPathExpression, XPathHost, XPathKind};

fn expr(kind: XPathKind, test: &str) -> XPathExpression {
    XPathExpression {
        kind,
        test: test.to_owned(),
        namespaces: vec![("p".to_owned(), "urn:p".to_owned())],
        default_element_namespace: None,
        default_is_target_namespace: false,
        document: 0,
        span: 0..0,
    }
}

fn name(local: &str) -> QName {
    QName { namespace: None, local: local.to_owned() }
}

fn typed(type_name: &'static str, lexical: &str) -> TypedAtomic {
    TypedAtomic { type_name, lexical: lexical.to_owned(), namespace: None }
}

/// `<r min="10" max="9"><a>1</a><a>2</a></r>`, with the attributes typed as `xs:integer` when `typed_attributes`.
fn tree(typed_attributes: bool) -> Tree {
    let attr = |n: &str, v: &str| TreeAttribute {
        name: name(n),
        prefix: None,
        value: v.to_owned(),
        typed: if typed_attributes { Typed::Atomics(vec![typed("integer", v)]) } else { Typed::Untyped },
    };
    let leaf = |v: &str, child: usize| TreeNode::Element {
        name: name("a"),
        prefix: None,
        attributes: Vec::new(),
        namespaces: Vec::new(),
        typed: Typed::Atomics(vec![typed("integer", v)]),
        children: vec![child],
    };
    Tree {
        nodes: vec![
            TreeNode::Element {
                name: name("r"),
                prefix: None,
                attributes: vec![attr("min", "10"), attr("max", "9")],
                namespaces: vec![(Some("p".to_owned()), "urn:p".to_owned())],
                typed: Typed::Absent,
                children: vec![1, 3],
            },
            leaf("1", 2),
            TreeNode::Text("1".to_owned()),
            leaf("2", 4),
            TreeNode::Text("2".to_owned()),
        ],
    }
}

fn assert_on(test: &str) -> Truth {
    SchemaXPath::default().evaluate(&expr(XPathKind::Assert, test), &tree(true), &[])
}

fn not_checked(t: &Truth) -> bool {
    matches!(t, Truth::NotChecked(_))
}

#[test]
fn an_assertion_is_true_false_or_false_on_a_dynamic_error() {
    assert_eq!(assert_on("count(a) eq 2"), Truth::True);
    assert_eq!(assert_on("count(a) eq 3"), Truth::False);
    // A dynamic error makes it false (FOAR0001).
    assert_eq!(assert_on("1 idiv 0 eq 1"), Truth::False);
}

#[test]
fn nodes_are_atomized_to_their_typed_values() {
    // Typed as integers, 10 > 9; as untyped strings compared as strings, "10" < "9".
    assert_eq!(assert_on("@min gt @max"), Truth::True);
    let untyped = SchemaXPath::default().evaluate(&expr(XPathKind::Assert, "@min gt @max"), &tree(false), &[]);
    assert_eq!(untyped, Truth::False);
    // An element of simple content too: the sum of integers, not a type error on strings.
    assert_eq!(assert_on("sum(a) eq 3 and data(a[1]) instance of xs:integer"), Truth::True);
    // An element with element-only content has no typed value (FOTY0012: a dynamic error, so false).
    assert_eq!(assert_on("exists(data(.))"), Truth::False);
}

#[test]
fn value_is_bound_and_typed() {
    let host = SchemaXPath::default();
    let e = expr(XPathKind::Assertion, "$value mod 2 eq 0");
    assert_eq!(host.assertion(&e, &[typed("integer", "4")]), Truth::True);
    assert_eq!(host.assertion(&e, &[typed("integer", "5")]), Truth::False);
    // A list is a sequence.
    let e = expr(XPathKind::Assertion, "count($value) eq 3 and $value[3] eq xs:date('2020-01-03')");
    let list = [typed("date", "2020-01-01"), typed("date", "2020-01-02"), typed("date", "2020-01-03")];
    assert_eq!(host.assertion(&e, &list), Truth::True);
    // There is no context item for the facet (XPDY0002, a dynamic error).
    assert_eq!(host.assertion(&expr(XPathKind::Assertion, "exists(.)"), &[]), Truth::False);
}

#[test]
fn static_errors_are_reported_by_compile() {
    let host = SchemaXPath::default();
    assert!(host.compile(&expr(XPathKind::Assert, "@a eq")).is_err());
    assert!(host.compile(&expr(XPathKind::Assert, "q:a")).is_err(), "an undeclared prefix");
    assert!(host.compile(&expr(XPathKind::Assert, "p:a")).is_ok());
    // A type alternative has no $value.
    assert!(host.compile(&expr(XPathKind::Alternative, "$value eq 1")).is_err());
    assert!(host.compile(&expr(XPathKind::Assert, "$value eq 1")).is_ok());
}

#[test]
fn the_tree_has_no_parent_and_nothing_outside_it() {
    assert_eq!(assert_on("empty(..)"), Truth::True);
    assert_eq!(assert_on("in-scope-prefixes(.) = 'p'"), Truth::True);
    // There is no document node, so `/` is the dynamic error XPDY0050 (and the assertion false), not the element itself.
    assert_eq!(assert_on("exists(/)"), Truth::False);
    assert_eq!(assert_on("count(//a) ge 0"), Truth::False);
    assert_eq!(assert_on("empty(/)"), Truth::False);
    // An explicit fn:root gives the root element.
    assert_eq!(assert_on("root(.) is ."), Truth::True);
    assert_eq!(assert_on("root() is . and fn:root(a[1]) is ."), Truth::True);
}

#[test]
fn an_unprefixed_type_name_with_a_default_namespace_is_not_a_schema_error() {
    // The engine does not take the default namespace for type names; the expression is left to be "not checked".
    let host = SchemaXPath::default();
    let mut e = expr(XPathKind::Assertion, "$value castable as double");
    assert!(host.compile(&e).is_err());
    e.default_element_namespace = Some("http://www.w3.org/2001/XMLSchema".to_owned());
    assert!(host.compile(&e).is_ok());
    assert!(not_checked(&host.assertion(&e, &[typed("string", "1")])));
}

#[test]
fn files_the_network_and_the_environment_are_out_of_reach() {
    // fn:doc and the collections find nothing: a dynamic error, so false (and never a read).
    for test in [
        "exists(doc('file:///etc/passwd'))",
        "exists(doc('https://example.invalid/x.xml'))",
        "doc-available('file:///etc/passwd')",
        "exists(collection())",
        "exists(collection('file:///etc'))",
        "exists(uri-collection())",
        "exists(environment-variable('HOME'))",
        "exists(environment-variable('PATH'))",
        "exists(available-environment-variables())",
        // The text functions exist, but a schema's assertions are given nothing to read them with (FOUT1170).
        "exists(unparsed-text('file:///etc/passwd'))",
        "exists(unparsed-text-lines('file:///etc/passwd'))",
        "unparsed-text-available('file:///etc/passwd')",
        "exists(json-doc('file:///etc/passwd'))",
    ] {
        assert_eq!(assert_on(test), Truth::False, "{test}");
    }
    // No stylesheet is run, however the function is reached; there is no load-xquery-module at all.
    let sheet = "'<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"><xsl:template match=\"/\"><o/></xsl:template></xsl:stylesheet>'";
    for test in [
        format!("exists(transform(map{{'stylesheet-text': {sheet}, 'source-node': .}}))"),
        format!(
            "exists(function-lookup(QName('http://www.w3.org/2005/xpath-functions', 'transform'), 1)(map{{'stylesheet-text': {sheet}, 'source-node': .}}))"
        ),
    ] {
        assert_eq!(assert_on(&test), Truth::False, "{test}");
    }
    let host = SchemaXPath::default();
    assert!(host.compile(&expr(XPathKind::Assert, "load-xquery-module('urn:x')")).is_err());
}

/// A run that would not end, or would build more than any machine has, is stopped and not checked, and quickly.
fn stopped(test: &str) {
    let start = Instant::now();
    let found = assert_on(test);
    assert!(not_checked(&found), "{test}: {found:?}");
    assert!(start.elapsed() < Duration::from_secs(20), "{test} took {:?}", start.elapsed());
}

#[test]
fn long_loops_are_stopped_by_the_step_budget() {
    stopped("every $i in 1 to 100000, $j in 1 to 100000 satisfies $i + $j gt 0");
    stopped("count(for $i in 1 to 30000, $j in 1 to 30000 return $i) gt 0");
    // A range longer than the engine takes at all is its error FOAR0002: a dynamic error, so false (never true).
    assert_eq!(assert_on("every $i in 1 to 10000000000 satisfies $i gt 0"), Truth::False);
}

#[test]
fn deep_recursion_is_stopped() {
    stopped("let $f := function($f, $n) { $f($f, $n + 1) } return $f($f, 0)");
}

#[test]
fn values_that_grow_too_large_are_refused_before_they_are_built() {
    // A string that doubles (40 doublings would be a terabyte).
    stopped("let $f := function($f, $s, $n) { if ($n eq 0) then string-length($s) else $f($f, concat($s, $s), $n - 1) } return $f($f, 'x', 60) gt 0");
    stopped("let $f := function($f, $s, $n) { if ($n eq 0) then string-length($s) else $f($f, $s || $s, $n - 1) } return $f($f, 'x', 60) gt 0");
    // A sequence that doubles.
    stopped("let $f := function($f, $s, $n) { if ($n eq 0) then count($s) else $f($f, ($s, $s), $n - 1) } return $f($f, 1, 60) gt 0");
    stopped("let $f := function($f, $s, $n) { if ($n eq 0) then count($s) else $f($f, insert-before($s, 1, $s), $n - 1) } return $f($f, 1, 60) gt 0");
    // Joining many references to one long string.
    stopped("let $s := string-join((1 to 100000) ! 'xxxxxxxxxx') return string-length(string-join((1 to 1000) ! $s)) gt 0");
    stopped("let $s := string-join((1 to 100000) ! 'xxxxxxxxxx') return string-length(serialize((1 to 1000) ! $s)) gt 0");
    stopped("string-length(codepoints-to-string((1 to 20000000) ! 65)) gt 0");
    stopped("let $s := string-join((1 to 10000) ! 'x') return string-length(replace($s, '', $s)) gt 0");
    // An integer squared again and again.
    stopped("let $f := function($f, $n, $k) { if ($k eq 0) then $n gt 0 else $f($f, $n * $n, $k - 1) } return $f($f, 3, 40)");
    // A range longer than the item limit.
    stopped("count(reverse(1 to 20000000)) gt 0");
}

#[test]
fn ordinary_work_fits_the_budget() {
    assert_eq!(assert_on("count(for $i in 1 to 100000 return $i) eq 100000"), Truth::True);
    assert_eq!(assert_on("string-length(string-join((1 to 10000) ! 'ab')) eq 20000"), Truth::True);
}

#[test]
fn a_small_budget_is_a_budget() {
    let host = SchemaXPath::new(SchemaXPathLimits { max_steps: 100, ..SchemaXPathLimits::default() });
    let found = host.evaluate(&expr(XPathKind::Assert, "count(for $i in 1 to 1000 return $i) eq 1000"), &tree(true), &[]);
    assert!(not_checked(&found), "{found:?}");
}

#[test]
fn a_regular_expression_that_can_backtrack_for_ever_is_not_run_on_long_input() {
    // A pattern without a back-reference runs in linear time (#216): `^(\w+\s?)+$` on an input that does not match, which doubled the
    // time of the backtracking engine with each character, is answered at once.
    let started = std::time::Instant::now();
    assert_eq!(assert_on(r"matches(string-join(for $i in 1 to 60 return 'a') || '!', '^(\w+\s?)+$')"), Truth::False);
    assert_eq!(assert_on(r"tokenize(string-join(for $i in 1 to 60 return 'a'), '(a+)+b') = string-join(for $i in 1 to 60 return 'a')"), Truth::True);
    // A back-reference needs the backtracking engine, and with a nested repetition it is not run on long input.
    assert!(not_checked(&assert_on(r"matches(string-join(for $i in 1 to 60 return 'a') || '!', '^(a+)+\1$')")));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(assert_on(r"matches('aaaa', '^(a+)+\1$')"), Truth::True);
    // Short input, other patterns, and literal patterns run as usual.
    assert_eq!(assert_on(r"matches('ab cd', '^(\w+\s?)+$')"), Truth::True);
    assert_eq!(assert_on(r"matches(string-join(for $i in 1 to 200 return '7'), '^\d+(\.\d+)?$')"), Truth::True);
    assert_eq!(assert_on(r"matches(string-join(for $i in 1 to 200 return '(a+)+'), '(a+)+', 'q')"), Truth::True);
    assert_eq!(
        assert_on(r"replace(string-join(for $i in 1 to 200 return 'ab'), '[ab]{2}', 'x') = string-join(for $i in 1 to 200 return 'x')"),
        Truth::True
    );
}

#[test]
fn the_shapes_of_pattern_that_backtrack_badly_are_recognized() {
    use xee_interpreter::limits::nested_repetition as nested;
    for bad in [r"(a+)+", r"^(\w+\s?)+$", r"(.*x){12}", r"((a)*b)*", r"(a{2,})+", r"(a+?)*", r"x(?:y|(z*))+"] {
        assert!(nested(bad), "{bad}");
    }
    for fine in [r"^\d+(\.\d+)?$", r"(ab)+", r"[(a+)+]", r"\(a+\)+", r"(\d{2}-)+", r"\p{IsBasicLatin}+", r"(a|b)*c+", r"a+b+c+"] {
        assert!(!nested(fine), "{fine}");
    }
}

#[test]
fn the_evaluations_of_one_validation_run_share_a_budget() {
    use xmlcraft_xsd::xdm::{MAX_NANOS_PER_RUN, MAX_STEPS_PER_RUN, begin_run, charge_run};
    {
        let _run = begin_run();
        charge_run(MAX_STEPS_PER_RUN - 2, 0);
        // What an evaluation takes is charged to the run: the first still runs, the next does not.
        assert_eq!(assert_on("1 + 1 + 1 = 3"), Truth::True);
        assert!(not_checked(&assert_on("1 = 1")));
    }
    // The next run starts with nothing spent, and time is counted as well as steps.
    let _run = begin_run();
    assert_eq!(assert_on("1 = 1"), Truth::True);
    charge_run(0, MAX_NANOS_PER_RUN + 1);
    assert!(not_checked(&assert_on("1 = 1")));
}

/// Schema files are untrusted and validation runs on worker threads (2 MiB stacks): about 2,000 chained operators in an assertion
/// overflowed the stack and aborted the app (#220). Long assertions are evaluated, too long ones are not checked, never a crash.
#[test]
fn long_assertions_are_evaluated_or_not_checked_never_a_crash() {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let long = format!("count(a) eq 2{}", " and true()".repeat(5_000));
            let too_long = format!("count(a) eq 2{}", " and true()".repeat(20_000));
            let _ = send.send((assert_on(&long), assert_on(&too_long)));
        })
        .expect("a thread");
    let (long, too_long) = receive.recv_timeout(Duration::from_secs(120)).expect("finishes");
    assert_eq!(long, Truth::True);
    assert!(not_checked(&too_long), "{too_long:?}");
}
