//! What `cargo xtask fuzz --as xpath|xquery|xslt` found, kept small.

use std::time::Duration;

use xmlcraft_query::debug::{Debugger, Settings};
use xmlcraft_query::{Limits, Options, evaluate, transform, xslt_profile};

const DOC: &str = "<a/>";

/// The code of the error `expression` ends in.
fn code(expression: &str) -> String {
    match evaluate(DOC, expression, &Options::default()) {
        Ok(found) => panic!("{expression} gave {:?}", found.items),
        Err(e) => e.code,
    }
}

#[test]
fn decimal_arithmetic_out_of_range_is_an_error_and_not_a_panic() {
    // Dividing integers gives a decimal, which cannot hold every integer.
    assert_eq!(code(r#"xs:positiveInteger("99999999999223372036854775807") div xs:positiveInteger("1")"#), "FOCA0001");
    assert_eq!(code("1 div 99999999999999999999999999999999999999"), "FOCA0001");
    // Rounding the largest decimal to tens goes past it.
    assert_eq!(code("round(79228162514264337593543950335.0, -1)"), "FOAR0002");
    assert_eq!(code("round-half-to-even(79228162514264337593543950335.0, -1)"), "FOAR0002");
}

#[test]
fn the_place_of_an_error_runs_forwards() {
    for expression in ["- ", "1 + ", "(  ", "for $x in  ", "a/ ", "é - "] {
        let error = evaluate(DOC, expression, &Options::default()).expect_err(expression);
        if let Some(span) = error.span {
            assert!(expression.get(span.clone()).is_some(), "{expression:?}: {span:?}");
        }
    }
}

fn sheet(body: &str) -> String {
    format!(r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">{body}</xsl:stylesheet>"#)
}

/// Stylesheets whose result cannot be written as they ask.
const UNWRITABLE: &[&str] = &[
    r#"<xsl:template match="/"><xsl:result-document href="r" method="json"><o/></xsl:result-document></xsl:template>"#,
    r#"<xsl:template match="/"><xsl:result-document href="r" format="none"><o/></xsl:result-document></xsl:template>"#,
    r#"<xsl:template match="/"><xsl:result-document href="r" indent="NO"><o/></xsl:result-document></xsl:template>"#,
    r#"<xsl:template match="/"><xsl:result-document encoding="UTF-9"><o/></xsl:result-document></xsl:template>"#,
];

#[test]
fn a_profiled_or_debugged_run_fails_where_the_plain_one_does() {
    for body in UNWRITABLE {
        let sheet = sheet(body);
        let plain = transform(DOC, &sheet).expect_err(body).to_string();
        let profiled = xslt_profile(DOC, &sheet, &[], &Limits::default());
        assert_eq!(profiled.profile.result.map(|_| ()).map_err(|e| e.message), Err(plain.clone()), "{body}");
        assert_eq!(profiled.output, None, "{body}");
        let session = Debugger::start_xslt(DOC, &sheet, &[], Settings { stop_at_start: false, ..Settings::default() }).expect("compiles");
        let end = session.wait(Duration::from_secs(10));
        let debugged = end.result.expect("ended").map(|_| ()).map_err(|e| e.message);
        assert_eq!(debugged, Err(plain), "{body}");
    }
}

#[test]
fn a_profiled_run_writes_its_result_as_the_plain_one_does() {
    // A result document with no `href` says how the principal result is written.
    let sheet = sheet(r#"<xsl:template match="/"><xsl:result-document method="text"><o>x</o></xsl:result-document></xsl:template>"#);
    let plain = transform(DOC, &sheet).expect("runs").text;
    assert_eq!(plain, "x");
    assert_eq!(xslt_profile(DOC, &sheet, &[], &Limits::default()).output, Some(plain));
}

/// Keys whose comparisons do not make a total order: a `float` or a `double` takes a `decimal` to its own type to compare. (The
/// standard library's sort notices this for these 21 and panics.)
const MIXED: &str =
    "xs:float('1.0'), xs:decimal('1.00000000001'), xs:double('001'), xs:decimal('1.0'), xs:decimal('1.00'), xs:decimal('101'), xs:double('001')";

#[test]
fn sorting_values_that_have_no_total_order_does_not_panic() {
    let input = format!("let $a := ({MIXED}), $more := ($a, reverse($a), $a)");
    for sorted in ["sort($more)", "sort($more, (), function($x) { $x })", "array:sort(array { $more })?*"] {
        let expression = format!("{input} return count({sorted})");
        let found = evaluate(DOC, &expression, &Options::default()).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert_eq!(found.items.first().map(|i| i.text.as_str()), Some("21"), "{expression}");
    }
}

#[test]
fn sorting_keeps_equal_keys_in_their_order_at_every_length() {
    for len in [0, 1, 2, 3, 5, 16, 33, 100, 1000] {
        // Keys 0 to 6 in no order; items of equal key stay as they came.
        let expression = format!(
            "let $in := (for $i in 1 to {len} return $i), $key := function($i) {{ $i * 7919 mod 7 }}, $out := sort($in, (), $key) \
             return deep-equal($out, (for $k in 0 to 6 return $in[$key(.) eq $k]))"
        );
        let found = evaluate(DOC, &expression, &Options::default()).unwrap_or_else(|e| panic!("{len}: {e}"));
        assert_eq!(found.items.first().map(|i| i.text.as_str()), Some("true()"), "{len}");
    }
}

/// Attributes in three namespaces copied where nothing declares them: the writer makes up the prefixes.
const NAMESPACED: &str = r#"<r xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c" a:x="1" b:y="2" c:z="3"/>"#;

#[test]
fn made_up_prefixes_are_numbered_in_the_order_they_are_used() {
    let sheet = sheet(r#"<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="/*/@*"/></out></xsl:template>"#);
    // (The same result every time: they used to be numbered in the order of a hash set.)
    for _ in 0..20 {
        let written = transform(NAMESPACED, &sheet).expect("runs").text;
        assert_eq!(written, r#"<out xmlns:n0="urn:a" xmlns:n1="urn:b" xmlns:n2="urn:c" n0:x="1" n1:y="2" n2:z="3"/>"#);
    }
}

#[test]
fn a_made_up_prefix_does_not_take_one_the_result_declares() {
    let sheet = sheet(
        r#"<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out xmlns:n0="urn:mine"><xsl:copy-of select="/*/@*"/><n0:kept/></out></xsl:template>"#,
    );
    let written = transform(NAMESPACED, &sheet).expect("runs").text;
    for part in [r#"xmlns:n0="urn:mine""#, "<n0:kept/>", r#"xmlns:n1="urn:a""#, r#"n1:x="1""#, r#"n3:z="3""#] {
        assert!(written.contains(part), "{part} in {written}");
    }
}
