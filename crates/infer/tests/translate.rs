//! A DTD written as an XML Schema and back: what the original accepts, the translation accepts, and what it refuses, it refuses
//! where the other language can say so.

use xmlcraft_dtd::{NoLoader, parse_external_subset};
use xmlcraft_infer::translate::{Translated, dtd_to_xsd, xsd_to_dtd};
use xmlcraft_syntax::{Severity, parse};
use xmlcraft_validate::check_against_schema;
use xmlcraft_xsd::{LoadRequest, Loaded, SchemaLoader, assemble, load};

const XS: &str = "http://www.w3.org/2001/XMLSchema";

/// One schema, and a stand-in for `xml.xsd` (the real one is bundled with the app).
struct One<'a>(&'a str);

impl SchemaLoader for One<'_> {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let wanted = request.location.unwrap_or_default();
        let text = if wanted.ends_with("xml.xsd") {
            format!(
                "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"http://www.w3.org/XML/1998/namespace\"><xs:attribute name=\"lang\" type=\"xs:string\"/></xs:schema>"
            )
        } else {
            self.0.to_owned()
        };
        Ok(Loaded { text, location: wanted.to_owned() })
    }
}

fn to_xsd(dtd: &str) -> Translated {
    let parsed = parse_external_subset(dtd);
    dtd_to_xsd(&parsed.dtd, None)
}

/// What is wrong with the schema itself.
fn schema_errors(xsd: &str) -> Vec<String> {
    let documents = load(xsd, "/d/s.xsd", &mut One(xsd));
    let assembly = assemble(&documents);
    documents
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| d.diagnostic.message())
        .collect()
}

fn against_xsd(xsd: &str, document: &str) -> Vec<String> {
    let parsed = parse(document);
    let found = check_against_schema(&parsed.syntax(), parsed.diagnostics(), "/d/doc.xml", Some("s.xsd"), &mut One(xsd));
    found.well_formedness.iter().chain(&found.validity).filter(|d| d.severity() == Severity::Error).map(|d| d.message()).collect()
}

fn against_dtd(dtd: &str, root: &str, document: &str) -> Vec<String> {
    let body = dtd.split_once("?>").map_or(dtd, |(_, rest)| rest);
    let text = format!("<!DOCTYPE {root} [\n{body}]>\n{document}");
    let parsed = parse(&text);
    let found = xmlcraft_validate::check(&parsed.syntax(), &text, parsed.diagnostics(), "", &mut NoLoader);
    found
        .well_formedness
        .iter()
        .chain(&found.validity)
        .filter(|p| p.diagnostic.severity() == Severity::Error)
        .map(|p| p.diagnostic.message())
        .collect()
}

const BOOKS: &str = r#"
<!ELEMENT library (book+, note?)>
<!ELEMENT book (title, author*, (isbn | code)?)>
<!ATTLIST book id ID #REQUIRED kind (novel | guide) "novel" lang CDATA #IMPLIED see IDREFS #IMPLIED>
<!ATTLIST library version CDATA #FIXED "1.0">
<!ELEMENT title (#PCDATA)>
<!ELEMENT author (#PCDATA)>
<!ATTLIST author born NMTOKEN #IMPLIED>
<!ELEMENT isbn (#PCDATA)>
<!ELEMENT code EMPTY>
<!ELEMENT note (#PCDATA | em)*>
<!ELEMENT em (#PCDATA)>
"#;

#[test]
fn a_dtd_is_written_as_a_schema_that_says_the_same() {
    let out = to_xsd(BOOKS);
    assert!(schema_errors(&out.text).is_empty(), "{:?}\n{}", schema_errors(&out.text), out.text);
    let valid = [
        "<library version=\"1.0\"><book id=\"a\"><title>T</title></book></library>",
        "<library><book id=\"a\" kind=\"guide\" see=\"a b\" lang=\"en\"><title>T</title><author born=\"1970\">A</author><author/><code/></book><book id=\"b\"><title/><isbn>1</isbn></book><note>x <em>y</em> z</note></library>",
    ];
    let invalid = [
        "<library/>",
        "<library><book><title>T</title></book></library>",
        "<library><book id=\"a\"/></library>",
        "<library><book id=\"a\" kind=\"poem\"><title>T</title></book></library>",
        "<library><book id=\"a\"><title>T</title><isbn>1</isbn><code/></book></library>",
        "<library version=\"2\"><book id=\"a\"><title>T</title></book></library>",
        "<library><book id=\"a\"><title>T</title><code>x</code></book></library>",
    ];
    for document in valid {
        assert_eq!(against_dtd(BOOKS, "library", document), Vec::<String>::new(), "the DTD: {document}");
        assert_eq!(against_xsd(&out.text, document), Vec::<String>::new(), "{document}\n{}", out.text);
    }
    for document in invalid {
        assert!(!against_dtd(BOOKS, "library", document).is_empty(), "the DTD: {document}");
        assert!(!against_xsd(&out.text, document).is_empty(), "the schema accepts {document}\n{}", out.text);
    }
    assert!(out.notes.iter().all(|n| !n.contains("another namespace")), "{:?}", out.notes);
}

#[test]
fn and_the_schema_written_back_as_a_dtd_says_the_same_again() {
    let back = xsd_to_dtd(&{
        let xsd = to_xsd(BOOKS).text;
        assemble(&load(&xsd, "/d/s.xsd", &mut One(&xsd))).schema
    });
    let parsed = parse_external_subset(&back.text);
    assert!(parsed.diagnostics.is_empty(), "{:?}\n{}", parsed.diagnostics, back.text);
    for document in [
        "<library version=\"1.0\"><book id=\"a\"><title>T</title></book></library>",
        "<library><book id=\"a\" kind=\"guide\" see=\"a\"><title>T</title><author>A</author><code/></book><note>x <em>y</em></note></library>",
    ] {
        assert_eq!(against_dtd(&back.text, "library", document), Vec::<String>::new(), "{document}\n{}", back.text);
    }
    for document in ["<library/>", "<library><book id=\"a\" kind=\"poem\"><title>T</title></book></library>"] {
        assert!(!against_dtd(&back.text, "library", document).is_empty(), "{document}\n{}", back.text);
    }
}

#[test]
fn namespaces_occurrences_substitutions_and_what_a_dtd_cannot_say() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="{XS}" targetNamespace="urn:o" xmlns="urn:o" elementFormDefault="qualified">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="line" minOccurs="2" maxOccurs="4" type="xs:int"/>
        <xs:element ref="pay"/>
        <xs:element name="extra" minOccurs="0" maxOccurs="100" type="xs:string"/>
      </xs:sequence>
      <xs:attribute name="paid" type="xs:boolean" use="required"/>
      <xs:attribute name="currency" type="xs:string" default="EUR"/>
    </xs:complexType>
  </xs:element>
  <xs:element name="pay" abstract="true" type="xs:string"/>
  <xs:element name="card" substitutionGroup="pay" type="xs:string"/>
  <xs:element name="cash" substitutionGroup="pay" type="xs:string"/>
</xs:schema>"#
    );
    assert!(schema_errors(&xsd).is_empty(), "{:?}", schema_errors(&xsd));
    let out = xsd_to_dtd(&assemble(&load(&xsd, "/d/s.xsd", &mut One(&xsd))).schema);
    let line = |n: usize| "<line>1</line>".repeat(n);
    let order = |lines: usize, pay: &str| format!("<order xmlns=\"urn:o\" paid=\"true\">{}<{pay}>x</{pay}></order>", line(lines));
    for document in [order(2, "card"), order(4, "cash")] {
        assert_eq!(against_dtd(&out.text, "order", &document), Vec::<String>::new(), "{document}\n{}", out.text);
    }
    for document in [order(1, "card"), order(5, "card"), order(2, "pay")] {
        assert!(!against_dtd(&out.text, "order", &document).is_empty(), "{document}\n{}", out.text);
    }
    assert!(out.text.contains("currency CDATA \"EUR\""), "{}", out.text);
    assert!(out.text.contains("paid (true | false | 1 | 0) #REQUIRED"), "{}", out.text);
    assert!(out.text.contains("xmlns CDATA #FIXED \"urn:o\""), "{}", out.text);
    assert!(out.notes.iter().any(|n| n.contains("looser mark")), "{:?}", out.notes);
    assert!(out.notes.iter().any(|n| n.contains("only text")), "{:?}", out.notes);
}

#[test]
fn a_dtd_with_a_namespace_any_undeclared_names_and_other_namespaces() {
    let dtd = r##"
<!ELEMENT b:doc (b:free, b:missing?, x:other?)>
<!ATTLIST b:doc xmlns:b CDATA #FIXED "urn:b" xml:lang CDATA #IMPLIED xlink:href CDATA #IMPLIED>
<!ELEMENT b:free ANY>
"##;
    let out = to_xsd(dtd);
    assert!(out.text.contains("targetNamespace=\"urn:b\""), "{}", out.text);
    assert!(schema_errors(&out.text).is_empty(), "{:?}\n{}", schema_errors(&out.text), out.text);
    let document = "<b:doc xmlns:b=\"urn:b\" xml:lang=\"en\"><b:free>t<b:free/></b:free><b:missing><b:free/></b:missing></b:doc>";
    assert_eq!(against_xsd(&out.text, document), Vec::<String>::new(), "{}", out.text);
    assert!(out.notes.iter().any(|n| n.contains("x:other")), "{:?}", out.notes);
    assert!(out.notes.iter().any(|n| n.contains("b:missing is used and not declared")), "{:?}", out.notes);
}

proptest::proptest! {
    /// Whatever is declared, the translation is a result and not a crash, and its comments are well formed.
    #[test]
    fn whatever_the_dtd_there_is_a_well_formed_result(
        pieces in proptest::collection::vec(
            proptest::sample::select(&[
                "<!ELEMENT a (b, c*)>", "<!ELEMENT b EMPTY>", "<!ELEMENT c (#PCDATA | a)*>", "<!ELEMENT a ANY>", "<!ELEMENT p:q (p:q?)>",
                "<!ATTLIST a x CDATA \"&y;\">", "<!ATTLIST b i ID \"d\">", "<!ATTLIST c n NOTATION (n) #IMPLIED>",
                "<!ATTLIST a xmlns CDATA #FIXED \"--\">", "<!ATTLIST p:q q:r (--) #REQUIRED>", "<!ENTITY y \"&y;\">",
                "<!ELEMENT d ((b | c)+, (b, c)?)>", "<!ELEMENT -- (a)>", "%z;", "<!ATTLIST a xml:space (default|preserve) 'preserve'>",
            ][..]),
            0..8,
        )
    ) {
        let out = to_xsd(&pieces.concat());
        let read = parse(&out.text);
        proptest::prop_assert!(read.diagnostics().iter().all(|d| d.severity() != Severity::Error), "{}", out.text);
        let assembly = assemble(&load(&out.text, "/d/s.xsd", &mut One(&out.text)));
        let back = xsd_to_dtd(&assembly.schema);
        proptest::prop_assert!(!back.text.is_empty());
    }
}

proptest::proptest! {
    /// Whatever a JSON Schema says, what is written of it is an XML Schema that can be read, or it is refused.
    #[test]
    fn any_json_schema_is_translated_or_refused(
        pieces in proptest::collection::vec(
            proptest::sample::select(&[
                "{", "}", "[", "]", ":", ",", "\"type\"", "\"object\"", "\"array\"", "\"string\"", "\"integer\"", "\"null\"", "\"properties\"",
                "\"items\"", "\"$ref\"", "\"#/$defs/a\"", "\"$defs\"", "\"a\"", "\"@b\"", "\"#text\"", "\"required\"", "\"enum\"", "\"pattern\"",
                "\"^(a|b\"", "\"minimum\"", "1", "-2.5e3", "true", "false", "\"a b\"", "\"anyOf\"", "\"additionalProperties\"",
            ][..]),
            0..60,
        ),
    ) {
        let _ = xmlcraft_infer::translate::json_schema_to_xsd(&pieces.concat());
    }

    #[test]
    fn any_nested_json_schema_reads_back(kinds in proptest::collection::vec(0usize..7, 1..12), nullable in proptest::bool::ANY) {
        let mut schema = if nullable { "{\"type\": [\"string\", \"null\"], \"maxLength\": 3}".to_owned() } else { "{\"type\": \"integer\"}".to_owned() };
        for kind in kinds {
            schema = match kind {
                0 => format!("{{\"type\": \"array\", \"items\": {schema}}}"),
                1 => format!("{{\"type\": \"object\", \"properties\": {{\"a\": {schema}, \"b\": {schema}}}, \"required\": [\"a\"]}}"),
                2 => format!("{{\"anyOf\": [{schema}, {{\"type\": \"null\"}}]}}"),
                3 => format!("{{\"type\": [\"object\", \"null\"], \"properties\": {{\"@x\": {{\"type\": \"boolean\"}}, \"#text\": {schema}}}}}"),
                4 => format!("{{\"type\": \"object\", \"properties\": {{\"c\": {schema}}}, \"additionalProperties\": false}}"),
                5 => format!("{{\"type\": \"array\", \"items\": {schema}, \"minItems\": 2, \"maxItems\": 4}}"),
                _ => format!("{{\"type\": \"object\", \"properties\": {{\"d\": {{\"enum\": [\"x\", \"y\"]}}, \"e\": {schema}}}}}"),
            };
            if schema.len() > 20_000 {
                break;
            }
        }
        let done = xmlcraft_infer::translate::json_schema_to_xsd(&schema).expect("a JSON Schema");
        let documents = xmlcraft_xsd::load(&done.text, "", &mut xmlcraft_xsd::NoLoader);
        let assembly = xmlcraft_xsd::assemble(&documents);
        let errors: Vec<String> = documents
            .diagnostics
            .iter()
            .chain(&assembly.diagnostics)
            .filter(|d| d.diagnostic.severity() == xmlcraft_syntax::Severity::Error)
            .map(|d| d.diagnostic.message())
            .collect();
        proptest::prop_assert!(errors.is_empty(), "{schema}\n{}\n{errors:?}", done.text);
    }
}
