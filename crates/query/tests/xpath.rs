//! XPath evaluation: results, their places in the text, errors, limits.

use proptest::prelude::*;
use xmlcraft_query::{Options, Phase, evaluate};

const DOC: &str = "<?xml version=\"1.0\"?>\n<r xmlns:p=\"urn:p\"><i n=\"1\">a</i><!--c--><i n=\"2\">b<![CDATA[&]]>c</i><p:j/><?pi data?></r>";

fn run(expression: &str) -> xmlcraft_query::Evaluated {
    evaluate(DOC, expression, &Options::default()).unwrap_or_else(|e| panic!("{expression}: {e}"))
}

#[test]
fn nodes_say_what_they_are_where_they_are_and_their_path() {
    let r = run("/r/i");
    assert_eq!(r.count, 2);
    let first = &r.items[0];
    assert_eq!((first.kind.as_str(), first.name.as_str(), first.path.as_deref()), ("element", "i", Some("/r[1]/i[1]")));
    assert_eq!(&DOC[first.span.clone().expect("a place")], "<i n=\"1\">a</i>");
    assert_eq!(first.text, "<i n=\"1\">a</i>");
    let second = &r.items[1];
    assert_eq!(second.path.as_deref(), Some("/r[1]/i[2]"));
    assert_eq!(&DOC[second.span.clone().expect("a place")], "<i n=\"2\">b<![CDATA[&]]>c</i>");

    let attribute = &run("/r/i[2]/@n").items[0];
    assert_eq!(
        (attribute.kind.as_str(), attribute.name.as_str(), attribute.path.as_deref(), attribute.text.as_str()),
        ("attribute", "n", Some("/r[1]/i[2]/@n"), "n=\"2\"")
    );
    assert_eq!(&DOC[attribute.span.clone().expect("a place")], "n=\"2\"");

    // Text, with its CDATA and references as one node, a comment, a processing instruction, a namespaced element.
    let text = &run("/r/i[2]/text()").items[0];
    assert_eq!((text.kind.as_str(), text.path.as_deref(), text.text.as_str()), ("text", Some("/r[1]/i[2]/text()[1]"), "b&c"));
    assert_eq!(&DOC[text.span.clone().expect("a place")], "b<![CDATA[&]]>c");
    let comment = &run("//comment()").items[0];
    assert_eq!((comment.kind.as_str(), &DOC[comment.span.clone().expect("a place")]), ("comment", "<!--c-->"));
    let pi = &run("//processing-instruction()").items[0];
    assert_eq!((pi.kind.as_str(), pi.name.as_str(), &DOC[pi.span.clone().expect("a place")]), ("processing-instruction", "pi", "<?pi data?>"));
    let namespaced =
        &evaluate(DOC, "/r/p:j", &Options { namespaces: vec![("p".into(), "urn:p".into())], ..Options::default() }).expect("runs").items[0];
    assert_eq!((namespaced.name.as_str(), namespaced.path.as_deref()), ("Q{urn:p}j", Some("/r[1]/Q{urn:p}j[1]")));
    assert_eq!(&DOC[namespaced.span.clone().expect("a place")], "<p:j/>");
    let document = &run("/").items[0];
    assert_eq!((document.kind.as_str(), document.path.as_deref()), ("document", Some("/")));
}

#[test]
fn values_have_types_and_xpath_representations() {
    let types: Vec<(String, String)> = run("(1, 'x', 1.5, 2e0, true(), xs:date('2020-01-02'))").items.into_iter().map(|i| (i.kind, i.text)).collect();
    assert_eq!(
        types,
        [
            ("xs:integer", "1"),
            ("xs:string", "\"x\""),
            ("xs:decimal", "1.5"),
            ("xs:double", "2"),
            ("xs:boolean", "true()"),
            ("xs:date", "xs:date(\"2020-01-02\")")
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert_eq!(run("map{'a': 1}").items[0].kind, "map");
    assert_eq!(run("[1, 2]").items[0].kind, "array");
    assert_eq!(run("count(//i)").items[0].text, "2");
    assert_eq!(run("//i/@n/string()").items.iter().map(|i| i.text.clone()).collect::<Vec<_>>(), ["\"1\"", "\"2\""]);
    assert_eq!(run("()").count, 0);
    assert_eq!(run("for $x in 1 to 3 return $x * 2").items.len(), 3);
}

#[test]
fn errors_have_codes_phases_and_places() {
    let e = evaluate(DOC, "//i[", &Options::default()).expect_err("syntax");
    assert_eq!((e.phase, e.code.as_str()), (Phase::Compile, "XPST0003"));
    assert!(e.span.is_some());
    let e = evaluate(DOC, "fn:nope()", &Options::default()).expect_err("unknown function");
    assert_eq!((e.phase, e.code.as_str()), (Phase::Compile, "XPST0017"));
    let e = evaluate(DOC, "1 div 0", &Options::default()).expect_err("run");
    assert_eq!((e.phase, e.code.as_str(), e.span.clone()), (Phase::Run, "FOAR0001", Some(0..7)));
    let e = evaluate("<a>", "/", &Options::default()).expect_err("document");
    assert_eq!(e.phase, Phase::Document);
    let e = evaluate(DOC, "/r/q:j", &Options::default()).expect_err("unbound prefix");
    assert_eq!(e.code, "XPST0081");
}

#[test]
fn big_results_are_cut_and_counted() {
    let o = Options { max_items: 5, max_text: 3, ..Options::default() };
    let r = evaluate(DOC, "1 to 100", &o).expect("runs");
    assert_eq!((r.items.len(), r.count), (5, 100));
    let long = evaluate(DOC, "string-join(for $i in 1 to 50 return 'ab', '')", &o).expect("runs");
    assert!(long.items[0].cut && long.items[0].text.chars().count() == 3);
    assert!(!run("'ab'").items[0].cut);
}

#[test]
fn a_document_with_a_doctype_still_has_places() {
    let doc = "<!DOCTYPE r [<!ELEMENT r ANY>]>\n<r><a>&lt;1</a></r>";
    let r = evaluate(doc, "/r/a", &Options::default()).expect("runs");
    assert_eq!(&doc[r.items[0].span.clone().expect("a place")], "<a>&lt;1</a>");
    assert_eq!(evaluate(doc, "string(/r/a)", &Options::default()).expect("runs").items[0].text, "\"<1\"");
}

proptest! {
    #[test]
    fn any_expression_on_any_text_is_an_answer_or_an_error(xml in ".{0,60}", expression in ".{0,40}") {
        let _ = evaluate(&xml, &expression, &Options::default());
    }

    #[test]
    fn every_node_of_a_document_is_at_the_place_its_text_says(depth in 1usize..4, width in 1usize..4) {
        // <e><e>text<!--c--></e>…</e>: all nodes found by `//node()` have a place, and an element's place starts with its tag.
        fn build(depth: usize, width: usize) -> String {
            if depth == 0 { return "t&amp;<!--c-->".to_owned(); }
            format!("<e a=\"1\">{}</e>", (0..width).map(|_| build(depth - 1, width)).collect::<String>())
        }
        let doc = build(depth, width);
        let r = evaluate(&doc, "//node() | //@*", &Options::default()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        for item in r.items {
            let span = item.span.clone().ok_or_else(|| TestCaseError::fail(format!("no place for {item:?}")))?;
            let at = &doc[span];
            match item.kind.as_str() {
                "element" => prop_assert!(at.starts_with("<e ") && at.ends_with("</e>")),
                "attribute" => prop_assert_eq!(at, "a=\"1\""),
                "comment" => prop_assert_eq!(at, "<!--c-->"),
                "text" => prop_assert!(at.starts_with("t&amp;")),
                other => prop_assert!(false, "{other}"),
            }
        }
    }
}

#[test]
fn attributes_are_found_by_their_number_and_cdata_at_the_end_of_a_text_is_part_of_it() {
    let doc = "<e a=\"1\" b=\"2\" c=\"3\">x<![CDATA[y]]></e>";
    let r = evaluate(doc, "/e/@*", &Options::default()).expect("runs");
    let places: Vec<&str> = r.items.iter().map(|i| &doc[i.span.clone().expect("a place")]).collect();
    assert_eq!(places, ["a=\"1\"", "b=\"2\"", "c=\"3\""]);
    let c = evaluate(doc, "/e/@c", &Options::default()).expect("runs");
    assert_eq!(&doc[c.items[0].span.clone().expect("a place")], "c=\"3\"");
    let text = evaluate(doc, "/e/text()", &Options::default()).expect("runs").items.remove(0);
    assert_eq!((&doc[text.span.expect("a place")], text.text.as_str()), ("x<![CDATA[y]]>", "xy"));
    let only = "<e><![CDATA[z]]></e>";
    let text = evaluate(only, "/e/text()", &Options::default()).expect("runs").items.remove(0);
    assert_eq!(&only[text.span.expect("a place")], "<![CDATA[z]]>");
}

#[test]
fn namespace_declarations_are_not_counted_among_the_attributes() {
    let doc = "<e xmlns:p=\"urn:p\" xmlns=\"urn:d\" a=\"1\" p:b=\"2\" c=\"3\"/>";
    let o = Options { namespaces: vec![("p".into(), "urn:p".into()), ("d".into(), "urn:d".into())], ..Options::default() };
    let attributes = evaluate(doc, "/d:e/@*", &o).expect("runs");
    let places: Vec<&str> = attributes.items.iter().map(|i| &doc[i.span.clone().expect("a place")]).collect();
    assert_eq!(places, ["a=\"1\"", "p:b=\"2\"", "c=\"3\""]);
    let c = evaluate(doc, "/d:e/@c", &o).expect("runs");
    assert_eq!(&doc[c.items[0].span.clone().expect("a place")], "c=\"3\"");
}

#[test]
fn the_document_is_the_whole_text_and_the_namespace_axis_is_refused() {
    let doc = "<e xmlns:p=\"urn:p\" xmlns=\"urn:d\"/>";
    let o = Options { namespaces: vec![("d".into(), "urn:d".into())], ..Options::default() };
    let document = evaluate(doc, "/", &o).expect("runs");
    assert_eq!(document.items[0].span, Some(0..doc.len()));
    assert!(!document.items[0].unmapped);
    // The engine has no namespace axis, so there are no namespace nodes to list.
    let e = evaluate(doc, "/d:e/namespace::p", &o).expect_err("not supported");
    assert_eq!((e.phase, e.code.as_str()), (Phase::Compile, "XPST0010"));
}

#[test]
fn nodes_too_deep_to_map_say_so_and_the_total_text_is_bounded() {
    let deep = format!("{}{}", (1..=300).map(|d| format!("<e d=\"{d}\">")).collect::<String>(), "</e>".repeat(300));
    let shallow = evaluate(&deep, "//e[@d='3']", &Options::default()).expect("runs").items.remove(0);
    assert!(shallow.span.is_some() && !shallow.unmapped);
    // The map goes 256 elements down below the root: the 257th element has a place, the 258th has none.
    let last = evaluate(&deep, "//e[@d='257']", &Options::default()).expect("runs").items.remove(0);
    assert!(last.span.is_some() && !last.unmapped, "{last:?}");
    let first_unmapped = evaluate(&deep, "//e[@d='258']", &Options::default()).expect("runs").items.remove(0);
    assert!(first_unmapped.span.is_none() && first_unmapped.unmapped, "{first_unmapped:?}");
    let unmapped = evaluate(&deep, "//e[@d='290']", &Options::default()).expect("runs").items.remove(0);
    assert!(unmapped.span.is_none() && unmapped.unmapped, "{unmapped:?}");
    let o = Options { max_total_text: 100, ..Options::default() };
    let r = evaluate(&format!("<r>{}</r>", "<i>0123456789</i>".repeat(100)), "/r/i", &o).expect("runs");
    assert_eq!(r.count, 100);
    assert!(r.items.len() < 100 && r.items.iter().map(|i| i.text.chars().count()).sum::<usize>() < 100 + 20, "{} items", r.items.len());
}

#[test]
fn errors_say_what_is_wrong_and_functions_are_written_as_xpath() {
    let e = evaluate(DOC, "//i[", &Options::default()).expect_err("syntax");
    assert_eq!(e.code, "XPST0003");
    assert!(e.message != e.code && !e.message.is_empty(), "{e:?}");
    let e = evaluate(DOC, "1 div 0", &Options::default()).expect_err("run");
    assert!(e.message != e.code && e.message.to_lowercase().contains("divi"), "{e:?}");
    let map = run("map{'a': 1}").items.remove(0);
    assert!(map.text.starts_with("map") && map.text.contains("\"a\": 1") && !map.text.contains("Map("), "{}", map.text);
    let array = run("[1, 2]").items.remove(0);
    assert!(array.text.starts_with('[') && !array.text.contains("Array"), "{}", array.text);
    assert_eq!(run("fn:upper-case#1").items[0].kind, "function");
}

#[test]
fn a_doctype_with_non_ascii_text_does_not_move_the_places_after_it() {
    let doc = "<!DOCTYPE r [<!-- ünï ✓ --><!ELEMENT r ANY>]>\n<r><a>é</a></r>";
    let r = evaluate(doc, "/r/a", &Options::default()).expect("runs");
    assert_eq!(&doc[r.items[0].span.clone().expect("a place")], "<a>é</a>");
    assert_eq!(r.items[0].text, "<a>é</a>");
}

/// XPath 3.1 §3.7.1 and F&O 3.1 §4.2 (`op:numeric-equal`, `op:numeric-less-than`, `op:numeric-greater-than`): every comparison
/// with NaN is false except `ne` / `!=`, which is true. The published `xee` compared `xs:double` as `OrderedFloat`, which orders
/// NaN above every number, so `NaN gt 0` and `NaN ge 0` were true (gap 23; the vendored `xee-interpreter` fixes it). E-invoice
/// rules compare `number()` of amounts that may be missing, so a wrong `true` lets a rule pass that must fail.
#[test]
fn every_comparison_with_nan_is_false_except_not_equal() {
    let nans = ["number('x')", "xs:double('NaN')", "xs:float('NaN')", "number(/r/missing)"];
    let others = ["0", "1", "-1", "xs:double('INF')", "xs:double('-INF')", "xs:double('NaN')"];
    let value_ops = ["eq", "ne", "lt", "le", "gt", "ge"];
    let general_ops = ["=", "!=", "<", "<=", ">", ">="];
    for nan in nans {
        for other in others {
            for (pair, (value, general)) in
                [(nan, other), (other, nan)].into_iter().flat_map(|p| value_ops.iter().zip(general_ops).map(move |o| (p, o)))
            {
                let expected = if *value == "ne" { "true()" } else { "false()" };
                for op in [*value, general] {
                    let expression = format!("{} {op} {}", pair.0, pair.1);
                    let r = run(&expression);
                    assert_eq!(r.items.len(), 1, "{expression}");
                    assert_eq!(r.items[0].text, expected, "{expression}");
                }
            }
        }
    }
    // Ordering still works around NaN: `max`/`min` give NaN, and `sort` puts NaN first (F&O 3.1 §14.2.1 / XPath `order by`).
    assert_eq!(run("string(max((1, xs:double('NaN'), 3)))").items[0].text, "\"NaN\"");
    assert_eq!(run("string-join(sort((3, xs:double('NaN'), 1)) ! string(.), ' ')").items[0].text, "\"NaN 1 3\"");
    assert_eq!(run("1 lt 2 and 2 gt 1 and 1 le 1 and 1 ge 1 and 1e0 lt 2e0").items[0].text, "true()");
}

/// A predicate is a position only when its value is one numeric atomic value; any other value is taken by its effective boolean value
/// (XPath 3.1 §3.3.2). The engine atomized the value to find out, so a predicate giving several nodes (`TaxTotal[TaxSubtotal]` with
/// two subtotals) was a type error, XPTY0004, and the rule using it was not evaluated (gap 23: PEPPOL-EN16931-R053 on twelve of the
/// KoSIT testsuite's UBL invoices; the vendored `xee-interpreter`, patch 11).
#[test]
fn a_predicate_of_several_nodes_is_a_boolean_not_a_position() {
    let xml = "<r><a n='1'><b/><b/></a><a n='2'/><a n='3'><b>2</b><b>x</b></a></r>";
    let eval = |e: &str| evaluate(xml, e, &Options::default()).unwrap_or_else(|err| panic!("{e}: {err}"));
    assert_eq!(eval("count(/r/a[b])").items[0].text, "2");
    assert_eq!(eval("string-join(/r/a[b]/@n, ' ')").items[0].text, "\"1 3\"");
    assert_eq!(eval("count(/r/a[b]) = 1").items[0].text, "false()");
    // Positions still work: one numeric value, from a literal, an expression or a node's number.
    assert_eq!(eval("string(/r/a[2]/@n)").items[0].text, "\"2\"");
    assert_eq!(eval("string(/r/a[1 + 2]/@n)").items[0].text, "\"3\"");
    assert_eq!(eval("string(/r/a[number(/r/a[3]/b[1])]/@n)").items[0].text, "\"2\"");
    // A single node is a node, not its (untyped) value: `a[b]` with one `b` that holds `2` is true, not position 2.
    assert_eq!(eval("count(/r/a[3]/b[.])").items[0].text, "2");
    // Several atomic values are no position either: their effective boolean value is an error, as the specification says.
    assert!(evaluate(xml, "/r/a[(1, 2)]", &Options::default()).is_err());
}

/// The regex engine's internal error (a pattern it failed to compile) is FORX0002, an invalid regular expression; it was a panic in the
/// vendored `xee-interpreter` (#216). No pattern that raises it has been found (patterns up to 4 characters over the regex syntax
/// characters with every flag, and longer ones over smaller sets), so the conversion itself is tested.
#[test]
fn a_regex_engine_internal_error_is_an_invalid_pattern_not_a_panic() {
    let error = xee_interpreter::error::Error::from(regexml::Error::Internal);
    assert_eq!(error, xee_interpreter::error::Error::FORX0002);
    // The usual syntax errors stay what they were.
    let e = evaluate(DOC, "matches('a', '(')", &Options::default()).expect_err("an invalid pattern");
    assert_eq!(e.code, "FORX0002");
}

/// Rounding to a precision far past what the number has was an integer overflow (a panic) in the engine.
#[test]
fn rounding_to_any_precision_is_a_value_not_a_crash() {
    for (expression, expected) in [
        ("round(555, -3)", "1000"),
        ("round(555, -12)", "0"),
        ("round(1234567, -2147483648)", "0"),
        ("round-half-to-even(12450, -2)", "12400"),
        ("round-half-to-even(12, -30)", "0"),
        ("round(12.5, -40)", "0"),
        ("round-half-to-even(12.5, -40)", "0"),
        ("round(1.25e0, 20)", "1.25"),
        ("round(1.25e0, 2147483647)", "1.25"),
        ("round(125e0, -400)", "0"),
        ("round(3.14159, 2)", "3.14"),
    ] {
        let r = run(expression);
        assert_eq!(r.items.first().map(|i| i.text.as_str()), Some(expected), "{expression}");
    }
}

/// What a result reads as, the items joined with `|`, or the error.
fn read(expression: &str) -> String {
    let xml = "<r><n> 42 </n><b> true </b></r>";
    match xmlcraft_query::evaluate(xml, expression, &xmlcraft_query::Options::default()) {
        Ok(result) => result.items.iter().map(|i| i.text.clone()).collect::<Vec<_>>().join("|"),
        Err(e) => format!("ERROR {}", e.code),
    }
}

/// A cast from a string collapses the white space around the value first (XPath 3.1 §19.2), so the values of indented documents are
/// numbers and booleans.
#[test]
fn a_cast_collapses_the_white_space_around_a_value() {
    for (expression, expected) in [
        ("xs:integer(' 42 ')", "42"),
        ("'\t42\n' cast as xs:unsignedByte", "42"),
        ("xs:decimal(' 1.5 ')", "1.5"),
        ("xs:float(' INF ')", "INF"),
        ("xs:boolean(//b)", "true()"),
        ("xs:integer(//n)", "42"),
        ("//n + 1", "43"),
        ("(//n + 1) instance of xs:double", "true()"),
        ("xs:integer('4 2')", "ERROR FORG0001"),
        // Only XML's white space: not a no-break space.
        ("xs:integer('\u{a0}42')", "ERROR FORG0001"),
    ] {
        assert_eq!(read(expression), expected, "{expression}");
    }
}

/// A double reads as the shortest decimal that is it.
#[test]
fn a_double_reads_as_the_shortest_number_that_is_it() {
    for (expression, expected) in [
        ("0.1e0 + 0.2e0", "0.30000000000000004"),
        ("xs:double(xs:float('0.1'))", "0.10000000149011612"),
        ("xs:float('0.1')", "0.1"),
        ("999999.999999e0", "999999.999999"),
        ("0.000001e0", "0.000001"),
        ("1.0e7", "1.0E7"),
        ("2e0 * 3", "6"),
        ("-1.5e0", "-1.5"),
    ] {
        assert_eq!(read(expression), expected, "{expression}");
    }
}

/// The entries of a map keep the order they were added in, on every run.
#[test]
fn a_map_keeps_the_order_of_its_entries() {
    for (expression, expected) in [
        ("string-join(map:keys(map{'b':1,'a':2,'c':3,'d':4,'e':5,'f':6,'g':7,'h':8}), '')", "\"bacdefgh\""),
        ("serialize(parse-json('{\"z\":1,\"y\":2,\"x\":3,\"w\":4,\"v\":5}'), map{'method':'json'})", "'{\"z\":1,\"y\":2,\"x\":3,\"w\":4,\"v\":5}'"),
        ("serialize(map:put(map{'b':1,'a':2}, 'b', 9), map{'method':'json'})", "'{\"b\":9,\"a\":2}'"),
        ("serialize(map:remove(map{'b':1,'a':2,'c':3}, 'a'), map{'method':'json'})", "'{\"b\":1,\"c\":3}'"),
        (
            "serialize(map:merge((map{'b':1,'a':2}, map{'c':3,'b':4}), map{'duplicates':'use-last'}), map{'method':'json'})",
            "'{\"b\":4,\"a\":2,\"c\":3}'",
        ),
    ] {
        assert_eq!(read(expression), expected, "{expression}");
    }
}

#[test]
fn a_node_that_is_not_the_documents_has_no_place_in_it_and_is_shown_as_it_is() {
    let doc = "<a>\n  <b>mine</b>\n</a>";
    for expression in ["parse-xml('<a><b n=\"1\">other</b></a>')/a/b", "parse-xml-fragment('<a><b n=\"1\">other</b></a>')/a/b"] {
        let found = xmlcraft_query::evaluate(doc, expression, &Default::default()).unwrap_or_else(|e| panic!("{expression}: {e}"));
        let item = found.items.first().expect("one");
        assert_eq!((item.text.as_str(), item.path.clone(), item.span.clone()), ("<b n=\"1\">other</b>", None, None), "{expression}");
    }
    let found = xmlcraft_query::evaluate(doc, "/a/b", &Default::default()).expect("runs");
    let item = found.items.first().expect("one");
    assert_eq!(item.text, "<b>mine</b>");
    assert!(item.path.is_some() && item.span.is_some());
}

#[test]
fn a_processing_instruction_is_found_by_its_target() {
    let doc = "<?top a?><r><?go now?><?stop?></r>";
    let count = |e: &str| evaluate(doc, e, &Options::default()).unwrap_or_else(|why| panic!("{e}: {why}")).count;
    assert_eq!(count("//processing-instruction()"), 3);
    for test in ["processing-instruction(go)", "processing-instruction('go')", "processing-instruction(' go ')"] {
        assert_eq!(count(&format!("/r/{test}")), 1, "{test}");
    }
    assert_eq!(count("/r/processing-instruction('no')"), 0);
    assert_eq!(count("/processing-instruction(top)"), 1);
}
