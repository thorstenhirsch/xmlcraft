//! A document validated against a schema read as XSD 1.1: what the schema uses that is not supported yet keeps the document from being
//! reported valid, and is said once at the root element.

use xmlcraft_syntax::{Code, Severity, parse};
use xmlcraft_validate::validate_against_schema;
use xmlcraft_xsd::{NoLoader, XsdVersion, assemble, load_with};

const ASSERTED: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
    <xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\" minOccurs=\"0\"/></xs:sequence>\
    <xs:assert test=\"a\"/></xs:complexType></xs:element></xs:schema>";

fn problems(schema: &str, version: XsdVersion, xml: &str) -> Vec<(Code, Severity, std::ops::Range<usize>)> {
    let assembly = assemble(&load_with(schema, "/s/r.xsd", &mut NoLoader, Some(version)));
    let parsed = parse(xml);
    validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| (d.code, d.severity(), d.span.clone())).collect()
}

#[test]
fn a_schema_with_what_1_1_adds_and_is_not_checked_does_not_call_a_document_valid() {
    let xml = "<r><a/></r>";
    assert_eq!(problems(ASSERTED, XsdVersion::V1_1, xml), [(Code::CvcUnsupported11, Severity::Error, 1..2)], "once, at the root's name");
    // The rest is still checked, and said as well.
    let found = problems(ASSERTED, XsdVersion::V1_1, "<r><b/></r>");
    assert_eq!(found.first().map(|p| p.0), Some(Code::CvcUnsupported11));
    assert!(found.len() > 1, "{found:?}");
}

#[test]
fn the_message_names_what_is_not_checked() {
    let assembly = assemble(&load_with(ASSERTED, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)));
    let parsed = parse("<r/>");
    let found = validate_against_schema(&parsed.syntax(), &assembly.schema);
    assert_eq!(found.len(), 1);
    assert!(found[0].message().contains("xs:assert"), "{}", found[0].message());
}

#[test]
fn a_1_1_schema_with_nothing_unsupported_validates_as_before() {
    let plain = ASSERTED.replace("<xs:assert test=\"a\"/>", "");
    assert!(problems(&plain, XsdVersion::V1_1, "<r><a/></r>").is_empty());
    assert!(problems(&plain, XsdVersion::V1_0, "<r><a/></r>").is_empty());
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
