//! A document validated against a schema read as XSD 1.1: what the schema uses that is not supported yet keeps the document from being
//! reported valid, and is said once at the root element.

use xmlcraft_syntax::{Code, Severity, parse};
use xmlcraft_validate::{SchemaHint, load_hinted_with, validate_against_schema};
use xmlcraft_xsd::{LoadRequest, Loaded, NoLoader, SchemaLoader, XsdVersion, assemble, load_with};

/// A schema read as 1.1 that is said to use something not supported. Since M10.18 nothing XSD 1.1 adds is taken out of a schema, so
/// the schema is told so here: the validator's part, a document not called valid, is what these tests hold.
const SCHEMA: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
    <xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\" minOccurs=\"0\"/></xs:sequence>\
    </xs:complexType></xs:element></xs:schema>";

fn problems(version: XsdVersion, xml: &str) -> Vec<(Code, Severity, std::ops::Range<usize>)> {
    let mut assembly = assemble(&load_with(SCHEMA, "/s/r.xsd", &mut NoLoader, Some(version)));
    let origin = assembly.schema.elements[0].origin.clone();
    assembly.schema.unsupported.push(("the construct 'x'".to_owned(), origin));
    let parsed = parse(xml);
    validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| (d.code, d.severity(), d.span.clone())).collect()
}

#[test]
fn a_schema_with_what_1_1_adds_and_is_not_checked_does_not_call_a_document_valid() {
    let xml = "<r><a/></r>";
    assert_eq!(problems(XsdVersion::V1_1, xml), [(Code::CvcUnsupported11, Severity::Error, 1..2)], "once, at the root's name");
    // The rest is still checked, and said as well.
    let found = problems(XsdVersion::V1_1, "<r><b/></r>");
    assert_eq!(found.first().map(|p| p.0), Some(Code::CvcUnsupported11));
    assert!(found.len() > 1, "{found:?}");
}

#[test]
fn the_message_names_what_is_not_checked() {
    let mut assembly = assemble(&load_with(SCHEMA, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)));
    let origin = assembly.schema.elements[0].origin.clone();
    assembly.schema.unsupported.push(("the construct 'x'".to_owned(), origin));
    let parsed = parse("<r/>");
    let found = validate_against_schema(&parsed.syntax(), &assembly.schema);
    assert_eq!(found.len(), 1);
    assert!(found[0].message().contains("the construct 'x'"), "{}", found[0].message());
}

#[test]
fn a_1_1_schema_with_nothing_unsupported_validates_as_before() {
    for version in [XsdVersion::V1_1, XsdVersion::V1_0] {
        let assembly = assemble(&load_with(SCHEMA, "/s/r.xsd", &mut NoLoader, Some(version)));
        let parsed = parse("<r><a/></r>");
        assert!(validate_against_schema(&parsed.syntax(), &assembly.schema).is_empty(), "{version:?}");
    }
}

#[test]
fn a_document_is_checked_by_the_built_in_types_of_its_schemas_version() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:vc=\"http://www.w3.org/2007/XMLSchema-versioning\" \
        vc:minVersion=\"1.1\"><xs:element name=\"r\"><xs:complexType><xs:sequence>\
        <xs:element name=\"at\" type=\"xs:dateTimeStamp\"/><xs:element name=\"on\" type=\"xs:date\"/>\
        <xs:element name=\"for\" type=\"xs:dayTimeDuration\"/></xs:sequence></xs:complexType></xs:element></xs:schema>";
    let documents = load_with(schema, "/s/r.xsd", &mut NoLoader, None);
    assert_eq!(documents.version, XsdVersion::V1_1, "the schema asks for 1.1");
    let assembly = assemble(&documents);
    assert!(assembly.diagnostics.is_empty(), "{:?}", assembly.diagnostics);
    let check = |xml: &str| {
        let parsed = parse(xml);
        validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| d.code).collect::<Vec<_>>()
    };
    assert_eq!(check("<r><at>2026-12-12T10:00:00Z</at><on>0000-02-29</on><for>P1DT2H</for></r>"), []);
    assert_eq!(check("<r><at>2026-12-12T10:00:00</at><on>2026-12-12</on><for>P1D</for></r>"), [Code::CvcInvalidValue]);
    assert_eq!(check("<r><at>2026-12-12T10:00:00Z</at><on>2026-12-12</on><for>P1M</for></r>"), [Code::CvcInvalidValue]);
}

/// A loader that gives out at most `left` documents more, as a resolver with a budget does.
struct Budgeted {
    left: usize,
    asked: usize,
}

impl SchemaLoader for Budgeted {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        self.asked += 1;
        if self.left == 0 {
            return Err("the budget is spent".to_owned());
        }
        self.left -= 1;
        let location = request.location.unwrap_or_default();
        let (namespace, attributes) = if location == "a.xsd" { ("urn:a", "vc:minVersion=\"1.1\"") } else { ("urn:b", "") };
        let text = format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:vc=\"http://www.w3.org/2007/XMLSchema-versioning\" \
             targetNamespace=\"{namespace}\" {attributes}><xs:element name=\"e\" type=\"xs:dateTimeStamp\" vc:minVersion=\"1.1\"/>\
             <xs:element name=\"e\" type=\"xs:dateTime\" vc:maxVersion=\"1.1\"/></xs:schema>"
        );
        Ok(Loaded { text, location: format!("/s/{location}") })
    }
}

#[test]
fn reading_several_schemas_again_as_1_1_costs_the_loader_nothing_more() {
    let hints = vec![
        SchemaHint { namespace: Some("urn:a".to_owned()), location: "a.xsd".to_owned() },
        SchemaHint { namespace: Some("urn:b".to_owned()), location: "b.xsd".to_owned() },
    ];
    // Just enough for the two documents once.
    let mut loader = Budgeted { left: 2, asked: 0 };
    let loaded = load_hinted_with(hints, "/d/doc.xml", &mut loader, None).expect("a schema");
    assert_eq!(loaded.assembly.schema.version, XsdVersion::V1_1, "one of them asks for 1.1");
    assert!(loaded.problems.is_empty(), "{:?}", loaded.problems.iter().map(|p| p.diagnostic.message()).collect::<Vec<_>>());
    assert_eq!(loader.asked, 2, "each document is asked for once");
}
