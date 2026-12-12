//! The structures XSD 1.1 adds, validated: wildcards that leave out namespaces and names, element particles that win over wildcards,
//! and the type a wildcard's element must keep (Structures 1.1 §3.10, §3.8.4, §3.4.4.2).

use xmlcraft_syntax::{Code, Severity, parse};
use xmlcraft_validate::validate_against_schema;
use xmlcraft_xsd::{NoLoader, XsdVersion, assemble, load_with};

/// A schema document with the target namespace `urn:t` (prefix `t`) and the body.
fn schema(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\">{body}</xs:schema>")
}

/// The schema's own errors, read as `version`.
fn schema_errors(text: &str, version: XsdVersion) -> Vec<Code> {
    let documents = load_with(text, "/s/r.xsd", &mut NoLoader, Some(version));
    let assembly = assemble(&documents);
    documents
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| d.diagnostic.code)
        .collect()
}

/// The codes of what is wrong with `xml` against the schema read as `version` (which must have no errors of its own).
fn check(text: &str, version: XsdVersion, xml: &str) -> Vec<Code> {
    assert_eq!(schema_errors(text, version), [], "the schema is valid in {version:?}");
    let assembly = assemble(&load_with(text, "/s/r.xsd", &mut NoLoader, Some(version)));
    let parsed = parse(xml);
    validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| d.code).collect()
}

fn v11(text: &str, xml: &str) -> Vec<Code> {
    check(text, XsdVersion::V1_1, xml)
}

#[test]
fn not_namespace_leaves_out_the_namespaces_it_lists() {
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:any notNamespace=\"##targetNamespace\" minOccurs=\"0\" processContents=\"skip\" \
         maxOccurs=\"unbounded\"/></xs:sequence><xs:anyAttribute notNamespace=\"##local urn:x\" processContents=\"skip\"/></xs:complexType></xs:element>",
    );
    // Unlike ##other, it lets in an element in no namespace.
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><a/><b xmlns=\"urn:o\"/></t:r>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/></t:r>"), [Code::CvcChildNotAllowed]);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" xmlns:o=\"urn:o\" o:a=\"1\"/>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" a=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" xmlns:x=\"urn:x\" x:a=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
}

#[test]
fn not_qname_leaves_out_names_and_the_defined_ones() {
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:any namespace=\"##any\" notQName=\"t:no ##defined\" processContents=\"lax\" minOccurs=\"0\" \
         maxOccurs=\"unbounded\"/></xs:sequence><xs:anyAttribute notQName=\"bad ##defined\" processContents=\"lax\"/></xs:complexType></xs:element>\
         <xs:element name=\"g\"/><xs:attribute name=\"ga\"/>",
    );
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:yes/><other/></t:r>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:no/></t:r>"), [Code::CvcChildNotAllowed]);
    // ##defined: a global element (or attribute) of the schema is not let in.
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:g/></t:r>"), [Code::CvcChildNotAllowed]);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" ok=\"1\"/>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" bad=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" t:ga=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
}

#[test]
fn defined_sibling_leaves_out_the_elements_of_the_content_model() {
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\" form=\"qualified\"/>\
         <xs:element ref=\"t:head\" minOccurs=\"0\"/>\
         <xs:any notQName=\"##definedSibling\" processContents=\"skip\" maxOccurs=\"unbounded\"/></xs:sequence></xs:complexType></xs:element>\
         <xs:element name=\"head\"/><xs:element name=\"member\" substitutionGroup=\"t:head\"/><xs:element name=\"other\"/>",
    );
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/><t:other/><x/></t:r>"), []);
    // A second `a`, and the head's substitute after the wildcard began, are the model's own names.
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/><x/><t:a/></t:r>"), [Code::CvcChildNotAllowed]);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/><x/><t:member/></t:r>"), [Code::CvcChildNotAllowed]);
}

#[test]
fn an_element_particle_wins_over_a_wildcard() {
    // In 1.0 the two compete (not deterministic); in 1.1 the element takes `a`.
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:any namespace=\"##targetNamespace\" minOccurs=\"0\" processContents=\"skip\"/>\
         <xs:element name=\"a\" form=\"qualified\"/></xs:sequence></xs:complexType></xs:element>",
    );
    assert!(schema_errors(&s, XsdVersion::V1_0).contains(&Code::XsdAmbiguous));
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/></t:r>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:x/><t:a/></t:r>"), []);
    // The first `a` is the element's, so a second cannot follow (Structures 1.1 §3.8.4.1.1).
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\"><t:a/><t:a/></t:r>"), [Code::CvcChildNotAllowed]);
}

#[test]
fn an_element_a_wildcard_takes_keeps_the_type_its_name_has_in_the_model() {
    // Structures 1.1 §3.4.4.2 clause 5: `e` after `f` is the wildcard's, and its global declaration's type is not the model's.
    let s = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"zing\"><xs:sequence>\
        <xs:element name=\"e\" type=\"xs:date\"/><xs:element name=\"f\" type=\"xs:string\"/>\
        <xs:any namespace=\"##local\" processContents=\"strict\"/></xs:sequence></xs:complexType>\
        <xs:element name=\"doc\" type=\"zing\"/><xs:element name=\"e\" type=\"xs:time\"/><xs:element name=\"d\" type=\"xs:date\"/></xs:schema>";
    let xml = "<doc><e>2008-11-03</e><f/><e>12:20:02</e></doc>";
    assert_eq!(check(s, XsdVersion::V1_0, xml), []);
    assert_eq!(v11(s, xml), [Code::CvcChildNotAllowed]);
    // A name the model does not declare has no type to keep.
    assert_eq!(v11(s, "<doc><e>2008-11-03</e><f/><d>2008-11-03</d></doc>"), []);
}

#[test]
fn the_schema_constraints_of_the_new_attributes() {
    // namespace and notNamespace together (Wildcard Representation OK).
    let both = schema("<xs:complexType name=\"c\"><xs:anyAttribute namespace=\"##any\" notNamespace=\"urn:x\"/></xs:complexType>");
    assert_eq!(schema_errors(&both, XsdVersion::V1_1), [Code::XsdConflict]);
    // A name in notQName whose namespace is left out anyway (Wildcard Properties Correct 4).
    let pointless = schema("<xs:complexType name=\"c\"><xs:sequence><xs:any namespace=\"##other\" notQName=\"t:a\"/></xs:sequence></xs:complexType>");
    assert_eq!(schema_errors(&pointless, XsdVersion::V1_1), [Code::XsdComponent]);
    // ##definedSibling is for element wildcards only; an empty notNamespace says nothing.
    let sibling = schema("<xs:complexType name=\"c\"><xs:anyAttribute notQName=\"##definedSibling\"/></xs:complexType>");
    assert_eq!(schema_errors(&sibling, XsdVersion::V1_1), [Code::XsdBadValue]);
    let empty = schema("<xs:complexType name=\"c\"><xs:anyAttribute notNamespace=\"\"/></xs:complexType>");
    assert_eq!(schema_errors(&empty, XsdVersion::V1_1), [Code::XsdBadValue]);
    // In 1.0 they are attributes the language does not have.
    let fine = schema("<xs:complexType name=\"c\"><xs:anyAttribute notNamespace=\"urn:x\"/></xs:complexType>");
    assert_eq!(schema_errors(&fine, XsdVersion::V1_1), []);
    assert_eq!(schema_errors(&fine, XsdVersion::V1_0), [Code::XsdUnknownAttribute]);
}

#[test]
fn wildcards_combine_by_the_1_1_rules() {
    // The union of `##other` and `##local` cannot be written in 1.0; in 1.1 it is all but the target namespace.
    let s = schema(
        "<xs:complexType name=\"base\"><xs:anyAttribute namespace=\"##other\" processContents=\"skip\"/></xs:complexType>\
         <xs:element name=\"r\"><xs:complexType><xs:complexContent><xs:extension base=\"t:base\">\
         <xs:anyAttribute namespace=\"##local\" processContents=\"skip\"/></xs:extension></xs:complexContent></xs:complexType></xs:element>",
    );
    assert!(schema_errors(&s, XsdVersion::V1_0).contains(&Code::XsdComponent));
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" a=\"1\" xmlns:o=\"urn:o\" o:b=\"2\"/>"), []);
    assert_eq!(v11(&s, "<t:r xmlns:t=\"urn:t\" t:a=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
    // A restriction's wildcard must leave out what the base's leaves out.
    let restricted = schema(
        "<xs:complexType name=\"base\"><xs:sequence><xs:any notQName=\"t:a\" processContents=\"skip\"/></xs:sequence></xs:complexType>\
         <xs:complexType name=\"bad\"><xs:complexContent><xs:restriction base=\"t:base\"><xs:sequence>\
         <xs:any processContents=\"skip\"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>\
         <xs:complexType name=\"good\"><xs:complexContent><xs:restriction base=\"t:base\"><xs:sequence>\
         <xs:any notQName=\"t:a t:b\" processContents=\"skip\"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>",
    );
    assert_eq!(schema_errors(&restricted, XsdVersion::V1_1), [Code::XsdRestriction]);
}
