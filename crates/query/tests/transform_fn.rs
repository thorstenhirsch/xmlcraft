//! `fn:transform`: a stylesheet run from an expression or from another stylesheet.

use std::sync::Arc;

use xmlcraft_query::{Options, Sources, XsltFile, XsltFiles, evaluate, transform_from};

const XSL: &str = r#"xmlns:xsl="http://www.w3.org/1999/XSL/Transform""#;

struct Memory(Vec<(&'static str, String)>);

impl XsltFiles for Memory {
    fn read(&self, href: &str, base: &str) -> Result<XsltFile, String> {
        let folder = base.rsplit_once('/').map_or("", |(folder, _)| folder);
        let location = if folder.is_empty() { href.to_owned() } else { format!("{folder}/{href}") };
        let (_, text) = self.0.iter().find(|(l, _)| *l == location).ok_or_else(|| format!("no file {location}"))?;
        Ok(XsltFile { location, bytes: text.clone().into_bytes() })
    }
}

fn sheet(body: &str) -> String {
    format!(r#"<xsl:stylesheet version="3.0" {XSL}><xsl:output omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#)
}

/// The expression's one item, a value written out.
fn value(xml: &str, expression: &str) -> Result<String, String> {
    let done = evaluate(xml, expression, &Options::default()).map_err(|e| e.to_string())?;
    Ok(done.items.into_iter().map(|i| i.text).collect::<Vec<_>>().join("|"))
}

/// An XPath string literal.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[test]
fn an_expression_runs_a_stylesheet_and_gets_the_results_in_the_form_it_asks() {
    let xslt = sheet(
        r#"<xsl:param name="by" select="1"/>
        <xsl:template match="/"><o n="{sum(//i) * $by}"/><xsl:result-document href="side.xml"><s/></xsl:result-document></xsl:template>"#,
    );
    let xml = "<r><i>2</i><i>3</i></r>";
    let options = format!("map{{'stylesheet-text': {}, 'source-node': /", literal(&xslt));
    let get = |extra: &str, then: &str| value(xml, &format!("transform({options}{extra}}}){then}")).unwrap();
    // a document by default, each result under its address
    assert_eq!(get("", "?output instance of document-node()"), "true()");
    assert_eq!(get("", "?output/o/@n/string()"), r#""5""#);
    assert_eq!(get("", "?('side.xml')/*/name()"), r#""s""#);
    // parameters, and the result written out as the stylesheet's output and the caller say
    let serialized = ", 'delivery-format': 'serialized', 'stylesheet-params': map{QName('', 'by'): 10}";
    assert_eq!(get(serialized, "?output"), r#"'<o n="50"/>'"#);
    assert_eq!(get(", 'delivery-format': 'serialized', 'serialization-params': map{'method': 'text'}", "?output"), r#""""#);
    // the sequence as it is
    assert_eq!(get(", 'delivery-format': 'raw'", "?output instance of element(o)"), "true()");
}

#[test]
fn a_stylesheet_runs_another_read_from_beside_it_and_the_callers_document_stays_as_it_is() {
    let main = sheet(
        r#"<xsl:template match="/">
            <o before="{count(//text())}" r="{transform(map{'stylesheet-location': 'sub.xsl', 'source-node': /})?output/n/@t}" after="{count(//text())}"/>
        </xsl:template>"#,
    );
    // (It strips the white space, on a copy.)
    let sub = sheet(r#"<xsl:strip-space elements="*"/><xsl:template match="/"><n t="{count(//text())}"/></xsl:template>"#);
    let sources =
        Sources { stylesheet: "s/main.xsl".to_owned(), document: "d/in.xml".to_owned(), files: Some(Arc::new(Memory(vec![("s/sub.xsl", sub)]))) };
    let done = transform_from("<r> <i>x</i> </r>", &main, &[], &sources).unwrap();
    assert_eq!(done.text, r#"<o before="3" r="1" after="3"/>"#);
}

#[test]
fn what_transform_refuses() {
    let xml = "<r/>";
    let xslt = literal(&sheet(r#"<xsl:template match="/"><o/></xsl:template>"#));
    let error = |options: &str| value(xml, &format!("transform(map{{{options}}})")).unwrap_err();
    assert!(error("'source-node': /").contains("FOXT0002"));
    assert!(error(&format!("'stylesheet-text': {xslt}")).contains("source-node"));
    assert!(error(&format!("'stylesheet-text': {xslt}, 'source-node': /, 'initial-template': QName('', 'main')")).contains("initial-template"));
    assert!(error("'stylesheet-location': 'a.xsl', 'source-node': /").contains("no files are read"));
    assert!(error("'stylesheet-text': '<nope/>', 'source-node': /").contains("FOXT0003"));
    // A stylesheet that runs itself for ever is stopped.
    let again = sheet(
        r#"<xsl:param name="me"/><xsl:template match="/">
            <xsl:sequence select="transform(map{'stylesheet-text': $me, 'source-node': /, 'stylesheet-params': map{QName('', 'me'): $me}})?output"/>
        </xsl:template>"#,
    );
    let error = value(
        xml,
        &format!("transform(map{{'stylesheet-text': {0}, 'source-node': /, 'stylesheet-params': map{{QName('', 'me'): {0}}}}})", literal(&again)),
    )
    .unwrap_err();
    assert!(error.contains("deep"), "{error}");
}
