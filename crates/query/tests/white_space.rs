//! A tab or a line feed in an attribute value, and a carriage return anywhere, are changed by whoever reads the XML again unless they
//! are written as character references. So wherever XML is written, they are.

use xmlcraft_query::{Limits, Options, evaluate, transform, xslt_profile};

fn sheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0"><xsl:template match="/">{body}</xsl:template></xsl:stylesheet>"#
    )
}

fn value(doc: &str, expression: &str) -> String {
    let found = evaluate(doc, expression, &Options::default()).unwrap_or_else(|e| panic!("{expression}: {e}"));
    found.items.first().map(|i| i.text.clone()).unwrap_or_default()
}

#[test]
fn a_transformation_writes_them_as_references() {
    let s = sheet(r#"<xsl:message><m a="1&#xA;2"/></xsl:message><out a="1&#xA;2&#x9;3&#xD;4"><xsl:text>x&#xD;&#xA;y&#x9;</xsl:text></out>"#);
    let done = transform("<a/>", &s).expect("runs");
    assert_eq!(done.text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<out a=\"1&#xA;2&#x9;3&#xD;4\">x&#xD;\ny\t</out>");
    assert_eq!(done.messages, ["<m a=\"1&#xA;2\"/>"]);
}

#[test]
fn a_profiled_run_reads_the_stylesheet_as_a_plain_one_does() {
    let s = sheet(
        r#"<xsl:value-of select="'a', 'b'" separator="&#xA;"/><xsl:value-of select="'c', 'd'" separator="&#x9;"/><xsl:value-of select="'e&#xD;f'"/><xsl:text>&#xD;</xsl:text>"#,
    );
    let plain = transform("<a/>", &s).expect("runs").text;
    let profiled = xslt_profile("<a/>", &s, &[], &Limits::default());
    assert_eq!(profiled.output.as_deref(), Some(plain.as_str()));
}

#[test]
fn a_stylesheet_given_to_transform_as_a_node_is_read_as_written() {
    let s = sheet(r#"<xsl:value-of select="'a', 'b'" separator="&#xA;"/>"#);
    let doc = format!("<s><![CDATA[{s}]]></s>");
    let expression = "contains(transform(map { 'stylesheet-node': parse-xml(string(/s)), 'source-node': ., \
                      'delivery-format': 'serialized' })?output, 'a' || codepoints-to-string(10) || 'b')";
    assert_eq!(value(&doc, expression), "true()");
}

#[test]
fn serialize_and_the_shown_nodes_write_them_as_references() {
    for expression in [r#"serialize(parse-xml('<a x="1&#10;2"/>'))"#, r#"parse-xml('<a x="1&#10;2"/>')/a"#] {
        assert!(value("<a/>", expression).contains(r#"<a x="1&#xA;2"/>"#), "{expression}: {}", value("<a/>", expression));
    }
}

#[test]
fn a_node_in_json_written_by_an_unusual_method_is_an_error_not_a_panic() {
    for method in ["text", "json", "adaptive", "no-such-method"] {
        let expression = format!("serialize(/a, map {{ 'method': 'json', 'json-node-output-method': '{method}' }})");
        let error = evaluate("<a/>", &expression, &Options::default()).expect_err(method);
        assert!(error.to_string().contains("SEPM0016"), "{method}: {error}");
    }
}
