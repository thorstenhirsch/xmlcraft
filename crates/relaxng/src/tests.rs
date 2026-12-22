//! Tests of the crate as a whole: compiling schemas and validating documents against them. (The specification test suite of James
//! Clark is run by `cargo xtask conformance relaxng`.)

use std::collections::HashMap;

use xmlcraft_syntax::parse;

use super::*;

/// Documents by name, relative to one another like files.
struct Files(HashMap<&'static str, &'static str>);

impl Loader for Files {
    fn load(&mut self, href: &str, base: &str) -> Result<Loaded, String> {
        let location = xmlcraft_resolve::join(base, href);
        self.0.get(location.as_str()).map(|text| Loaded { text: (*text).to_owned(), location }).ok_or_else(|| "no such file".to_owned())
    }
}

fn compiled(text: &str, syntax: Syntax) -> Schema {
    let out = compile(text, "main", syntax, &mut NoLoader);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    out.schema.expect("a correct schema")
}

fn rng(body: &str) -> String {
    format!(
        r#"<element name="book" xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://www.w3.org/2001/XMLSchema-datatypes">{body}</element>"#
    )
}

/// The problems of `document`, each as "text of its place: message".
fn problems(schema: &Schema, document: &str) -> Vec<String> {
    let parsed = parse(document);
    assert!(parsed.diagnostics().is_empty(), "{:?}", parsed.diagnostics());
    schema.validate(&parsed.syntax()).into_iter().map(|p| format!("{}: {}", document.get(p.span).unwrap_or_default(), p.message)).collect()
}

fn errors(text: &str) -> Vec<String> {
    let out = compile(text, "main", Syntax::Xml, &mut NoLoader);
    assert!(out.schema.is_none());
    out.errors.into_iter().map(|e| e.message).collect()
}

const BOOK: &str = r#"<attribute name="isbn"><data type="token"><param name="pattern">[0-9]{3}-[0-9]</param></data></attribute>
  <optional><attribute name="lang"><choice><value>en</value><value>de</value></choice></attribute></optional>
  <element name="title"><text/></element>
  <oneOrMore><element name="author"><text/></element></oneOrMore>
  <optional><element name="year"><data type="gYear"/></element></optional>"#;

#[test]
fn a_document_that_matches_has_no_problems() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let ok = "<book isbn=\"123-4\" lang=\"de\">\n  <!-- note -->\n  <title>T</title><author>A</author><author>B</author><year>2001</year>\n</book>";
    assert_eq!(problems(&schema, ok), Vec::<String>::new());
    assert_eq!(problems(&schema, "<book isbn=\"123-4\"><title/><author/></book>"), Vec::<String>::new());
}

#[test]
fn problems_say_what_was_expected_and_where() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book lang="fr" extra="1"><title>T</title><year>x</year></book>"#);
    assert_eq!(
        found,
        [
            r#"book: <book> lacks the required attribute 'isbn'"#,
            r#"lang="fr": the value 'fr' of the attribute 'lang' is not valid; expected 'en' or 'de'"#,
            r#"extra="1": the attribute 'extra' is not allowed on <book>; allowed: 'isbn'"#,
            "year: <year> is not allowed here yet: <book> expects <author> first",
            "x: the text 'x' is not valid in <year>; expected a value of type gYear ('x' is not a valid gYear)",
        ],
        "{found:#?}"
    );
}

#[test]
fn what_is_missing_at_the_end_is_named() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4"><title>T</title></book>"#);
    assert_eq!(found, ["</book>: <book> is not complete; expected <author>"]);
    let found = problems(&schema, r#"<book isbn="123-4"/>"#);
    assert_eq!(found, ["book: <book> is not complete; expected <title>"]);
}

#[test]
fn an_unknown_element_is_skipped_and_the_rest_is_checked() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4"><title/><nope><deeper/></nope><author/></book>"#);
    assert_eq!(found, ["nope: <nope> is not allowed here; expected <author>"]);
    let found = problems(&schema, r#"<novel/>"#);
    assert_eq!(found, ["novel: the root element <novel> is not allowed; expected <book>"]);
}

#[test]
fn text_where_no_text_is_allowed_is_said() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4">oops<title/><author/></book>"#);
    assert_eq!(found, ["oops: text is not allowed in <book> here; expected <title>"]);
}

#[test]
fn namespaces_are_part_of_names() {
    let schema = compiled(
        r#"<element name="a" ns="urn:x" xmlns="http://relaxng.org/ns/structure/1.0"><element name="b"><empty/></element></element>"#,
        Syntax::Xml,
    );
    assert!(problems(&schema, r#"<p:a xmlns:p="urn:x"><p:b/></p:a>"#).is_empty());
    let found = problems(&schema, r#"<a xmlns="urn:x"><b xmlns=""/></a>"#);
    assert_eq!(found.first().map(String::as_str), Some("b: <b> is not allowed here; expected <b> (namespace urn:x)"), "{found:?}");
}

#[test]
fn ids_are_checked() {
    let schema = compiled(
        r#"<element name="r" xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://relaxng.org/ns/compatibility/datatypes/1.0">
          <zeroOrMore><element name="e">
            <optional><attribute name="id"><data type="ID"/></attribute></optional>
            <optional><attribute name="to"><data type="IDREFS"/></attribute></optional>
          </element></zeroOrMore></element>"#,
        Syntax::Xml,
    );
    let found = problems(&schema, r#"<r><e id="a"/><e id="b" to="a c"/><e id="a"/></r>"#);
    assert_eq!(found, [r#"to="a c": no element has the ID 'c' that this refers to"#, r#"id="a": the ID 'a' is used on more than one element"#]);
}

#[test]
fn external_references_includes_and_overrides() {
    let grammar = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0">
      <start><element name="r"><ref name="content"/></element></start>
      <define name="content"><element name="old"><empty/></element></define>
    </grammar>"#;
    let part = r#"<element name="x" xmlns="http://relaxng.org/ns/structure/1.0"><empty/></element>"#;
    let main = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0" ns="urn:n">
      <include href="sub/base.rng">
        <define name="content"><element name="new"><externalRef href="sub/part.rng"/></element></define>
      </include>
    </grammar>"#;
    let mut files = Files(HashMap::from([("dir/sub/base.rng", grammar), ("dir/sub/part.rng", part)]));
    let out = compile(main, "dir/main.rng", Syntax::Xml, &mut files);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    let mut read = out.read.clone();
    read.sort();
    assert_eq!(read, ["dir/sub/base.rng", "dir/sub/part.rng"]);
    let schema = out.schema.expect("a schema");
    // The `ns` of the including grammar reaches what it includes.
    assert!(problems(&schema, r#"<r xmlns="urn:n"><new><x/></new></r>"#).is_empty());
    assert!(!problems(&schema, r#"<r xmlns="urn:n"><old/></r>"#).is_empty());
}

#[test]
fn a_schema_that_includes_itself_is_refused() {
    let looping = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><include href="a.rng"/></grammar>"#;
    let mut files = Files(HashMap::from([("a.rng", looping)]));
    let out = compile(looping, "a.rng", Syntax::Xml, &mut files);
    assert!(out.schema.is_none());
    assert!(out.errors.iter().any(|e| e.message.contains("includes itself")), "{:?}", out.errors);
}

#[test]
fn the_restrictions_are_checked() {
    let grammar = |body: &str| {
        format!(
            r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://www.w3.org/2001/XMLSchema-datatypes">{body}</grammar>"#
        )
    };
    // Recursion without an element.
    let found = errors(&grammar(
        r#"<start><ref name="a"/></start><define name="a"><group><ref name="a"/><element name="e"><empty/></element></group></define>"#,
    ));
    assert!(found.iter().any(|m| m.contains("refers to itself")), "{found:?}");
    // Two combines of different kinds.
    let found = errors(&grammar(
        r#"<start><element name="e"><empty/></element></start><define name="a" combine="choice"><empty/></define><define name="a" combine="interleave"><empty/></define>"#,
    ));
    assert!(!found.is_empty());
    for body in [
        r#"<attribute name="a"><attribute name="b"/></attribute>"#,
        r#"<oneOrMore><group><attribute name="a"/><element name="b"><empty/></element></group></oneOrMore>"#,
        r#"<list><element name="b"><empty/></element></list>"#,
        r#"<data type="int"/><element name="b"><empty/></element>"#,
        r#"<attribute name="a"/><attribute name="a"/>"#,
        r#"<attribute><anyName/></attribute>"#,
        r#"<interleave><element name="b"><empty/></element><element name="b"><empty/></element></interleave>"#,
        r#"<interleave><text/><text/></interleave>"#,
    ] {
        let found = errors(&rng(body));
        assert!(!found.is_empty(), "{body} is correct?");
    }
    let found = errors(
        r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><optional><element name="a"><empty/></element></optional></start></grammar>"#,
    );
    assert!(!found.is_empty());
}

#[test]
fn a_schema_with_mistakes_says_where() {
    let out = compile("<element xmlns=\"http://relaxng.org/ns/structure/1.0\" name=\"a\"><bogus/></element>", "s.rng", Syntax::Xml, &mut NoLoader);
    let first = out.errors.first().expect("an error");
    assert_eq!((first.location.as_str(), first.message.as_str()), ("s.rng", "'bogus' is not a RELAX NG element"));
    assert!(first.span.start > 0);
    let out = compile("<element", "s.rng", Syntax::Xml, &mut NoLoader);
    assert!(out.errors.iter().any(|e| e.message.contains("not well-formed")), "{:?}", out.errors);
    let out = compile("<a/>", "s.rng", Syntax::Xml, &mut NoLoader);
    assert!(out.errors.iter().any(|e| e.message.contains("not a RELAX NG schema")), "{:?}", out.errors);
}

#[test]
fn hostile_schemas_are_refused_not_followed() {
    // A long chain of references, each inside the next.
    let mut body =
        String::from(r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><element name="r"><ref name="d0"/></element></start>"#);
    for n in 0..5000 {
        body.push_str(&format!(r#"<define name="d{n}"><ref name="d{}"/></define>"#, n + 1));
    }
    body.push_str(r#"<define name="d5000"><empty/></define></grammar>"#);
    assert!(!errors(&body).is_empty());
    // Elements nested far too deeply.
    let deep = format!(
        "<element name=\"r\" xmlns=\"http://relaxng.org/ns/structure/1.0\">{}<empty/>{}</element>",
        "<group>".repeat(5000),
        "</group>".repeat(5000)
    );
    assert!(!errors(&deep).is_empty());
    // Definitions that double what they expand to: each is expanded once.
    let mut body =
        String::from(r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><element name="r"><ref name="d0"/></element></start>"#);
    for n in 0..60 {
        body.push_str(&format!(r#"<define name="d{n}"><ref name="d{m}"/><ref name="d{m}"/></define>"#, m = n + 1));
    }
    body.push_str(r#"<define name="d60"><element name="e"><empty/></element></define></grammar>"#);
    let schema = compiled(&body, Syntax::Xml);
    assert!(!problems(&schema, "<r><e/></r>").is_empty());
}

#[test]
fn many_interleaved_alternatives_and_a_long_document_stay_bounded() {
    let mut body = String::from("<interleave>");
    for n in 0..12 {
        body.push_str(&format!(r#"<zeroOrMore><element name="e{n}"><empty/></element></zeroOrMore>"#));
    }
    body.push_str("</interleave>");
    let schema = compiled(&rng(&body), Syntax::Xml);
    let mut document = String::from("<book>");
    for n in 0..20_000 {
        document.push_str(&format!("<e{}/>", n % 12));
    }
    document.push_str("</book>");
    assert!(problems(&schema, &document).is_empty());
}
