//! Faults of the vendored XPath engine that `cargo xtask fuzz` found, and their neighbours.

use xmlcraft_query::{Options, evaluate, transform};

/// The items of `expression` on `<a><b n="1"/><b n="2"/><c/></a>`, joined with spaces, or the code of its error.
fn run(expression: &str) -> Result<String, String> {
    evaluate("<a><b n='1'/><b n='2'/><c/></a>", expression, &Options::default())
        .map(|found| found.items.iter().map(|item| item.text.trim_matches('"').to_owned()).collect::<Vec<_>>().join(" "))
        .map_err(|e| e.code)
}

fn gives(expression: &str, result: &str) {
    assert_eq!(run(expression), Ok(result.to_owned()), "{expression}");
}

#[test]
fn a_test_that_needs_a_schema_is_an_error_and_not_a_panic() {
    for expression in [
        "schema-element(p)",
        "/a instance of schema-element(a)",
        "/a/schema-element(b)",
        "//schema-attribute(n)",
        "(/) instance of document-node(schema-element(a))",
        "1 instance of schema-element(a)",
    ] {
        assert_eq!(run(expression), Err("XPST0008".into()), "{expression}");
    }
    // Without `(` it is an element's name.
    gives("count(/schema-element)", "0");
    // A syntax error stays one.
    assert_eq!(run("schema-element(a) +"), Err("XPST0003".into()));
}

#[test]
fn a_document_node_test_wants_exactly_one_element() {
    let test = |fragment: &str| run(&format!("parse-xml-fragment('{fragment}') instance of document-node(element(a))"));
    for yes in ["<a/>", "<!--x--><a/><?p q?>"] {
        assert_eq!(test(yes), Ok("true()".into()), "{yes}");
    }
    // Text alone stopped the engine; two elements, or text beside one, passed.
    for no in ["x", "", "<!--x-->", "<a/><a/>", "x<a/>", "<b/>"] {
        assert_eq!(test(no), Ok("false()".into()), "{no}");
    }
    gives("(/) instance of document-node(element(a))", "true()");
}

#[test]
fn nodes_of_different_trees_come_in_the_order_of_the_operands() {
    let tree = |name: &str| format!("parse-xml('<{name}/>')/*");
    let (x, y, z) = (tree("x"), tree("y"), tree("z"));
    // Each evaluation hashes with its own seed, so a few of them would show an order that changes.
    for _ in 0..20 {
        gives(&format!("({x} | {y} | {z})/name()"), "x y z");
        gives("((parse-xml('<x/>'), parse-xml('<y/>'), parse-xml('<z/>'))/*)/name()", "x y z");
        gives(&format!("let $n := ({x}, {y}, {z}) return ($n intersect ($n[3], $n[1], $n[2]))/name()"), "x y z");
        gives(&format!("let $n := ({x}, {y}, {z}, {x}) return ($n except $n[2])/name()"), "x z x");
    }
}

#[test]
fn innermost_and_outermost_give_each_node_once_in_document_order() {
    gives("innermost((/a/c, /a/b[2], /a/b[1], /a/c))/@n/string()", "1 2");
    gives("innermost((/a/c, /a/b[2], /a/b[1], /a/c)) ! name()", "b b c");
    gives("innermost((/a, /a/b[1], /a/b[1])) ! name()", "b");
    gives("outermost((/a/c, /a/b[1], /a/c)) ! name()", "b c");
}

#[test]
fn distinct_values_keeps_the_order_of_first_appearance() {
    gives("string-join(distinct-values(('d', 'c', 'b', 'a', 'd', 'c')), ' ')", "d c b a");
    gives("string-join(distinct-values((5, 3, 1, 4, 2, 3)) ! string(), ' ')", "5 3 1 4 2");
}

#[test]
fn a_stylesheet_orders_parentless_nodes_the_same_way_every_time() {
    let sheet = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output omit-xml-declaration="yes"/>
  <xsl:template match="/">
    <xsl:variable name="x" as="element()*"><a/><b/><c/></xsl:variable>
    <out><xsl:for-each select="$x | $x//n"><xsl:value-of select="name()"/></xsl:for-each></out>
  </xsl:template>
</xsl:stylesheet>"#;
    for _ in 0..20 {
        assert_eq!(transform("<d/>", sheet).expect("runs").text, "<out>abc</out>");
    }
}

#[test]
fn a_stylesheet_that_needs_a_schema_says_so() {
    let sheet = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="schema-element(a)"/>
</xsl:stylesheet>"#;
    let error = transform("<a/>", sheet).expect_err("no schema").to_string();
    assert!(error.contains("XPST0008"), "{error}");
}
