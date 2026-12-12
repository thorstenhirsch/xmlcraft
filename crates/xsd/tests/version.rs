//! The version of XML Schema a schema is read by: 1.0 unless the schema asks for 1.1 (`vc:minVersion` above 1.0 on its `schema`
//! element) or the caller does; and what XSD 1.1 adds that is not supported yet, said and left out when a schema is read as 1.1.

use xmlcraft_syntax::{Code, Severity};
use xmlcraft_xsd::{Documents, LoadRequest, Loaded, NoLoader, SchemaLoader, XsdVersion, assemble, load, load_with, read, read_with};

const VC: &str = "http://www.w3.org/2007/XMLSchema-versioning";

fn schema(attributes: &str, body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:vc=\"{VC}\" {attributes}>{body}</xs:schema>")
}

fn codes(documents: &Documents) -> Vec<(Code, Severity)> {
    documents.diagnostics.iter().map(|d| (d.diagnostic.code, d.diagnostic.severity())).collect()
}

#[test]
fn a_schema_is_read_as_1_1_only_when_its_min_version_is_above_1_0() {
    for (attributes, expected) in [
        ("", XsdVersion::V1_0),
        ("vc:minVersion=\"1.0\"", XsdVersion::V1_0),
        ("vc:minVersion=\"1.1\"", XsdVersion::V1_1),
        ("vc:minVersion=\" 1.10 \"", XsdVersion::V1_1),
        ("vc:minVersion=\"1.05\"", XsdVersion::V1_1),
        ("vc:minVersion=\"0.9\"", XsdVersion::V1_0),
        // Not a decimal: nothing is asked for.
        ("vc:minVersion=\"one point one\"", XsdVersion::V1_0),
        // The attribute of another namespace, and one without a namespace, are not the version control attribute.
        ("xmlns:other=\"urn:other\" other:minVersion=\"1.1\"", XsdVersion::V1_0),
        ("version=\"1.1\"", XsdVersion::V1_0),
    ] {
        let text = schema(attributes, "<xs:element name=\"a\"/>");
        assert_eq!(load(&text, "/s/a.xsd", &mut NoLoader).version, expected, "{attributes}");
        assert_eq!(read_with(&text, "/s/a.xsd", None).version, expected, "{attributes}");
        assert_eq!(read_with(&text, "/s/a.xsd", None).asks_for, expected, "{attributes}");
    }
}

#[test]
fn the_version_asked_for_by_the_caller_wins_and_read_is_1_0() {
    let asks_for_1_1 = schema("vc:minVersion=\"1.1\"", "<xs:element name=\"a\"/>");
    let plain = schema("", "<xs:element name=\"a\"/>");
    assert_eq!(load_with(&asks_for_1_1, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_0)).version, XsdVersion::V1_0);
    assert_eq!(load_with(&plain, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_1)).version, XsdVersion::V1_1);
    let r = read(&asks_for_1_1, "/s/a.xsd");
    assert_eq!((r.version, r.asks_for), (XsdVersion::V1_0, XsdVersion::V1_1));
}

struct Two(String);

impl SchemaLoader for Two {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        Ok(Loaded { text: self.0.clone(), location: format!("/s/{}", request.location.unwrap_or_default()) })
    }
}

#[test]
fn every_document_of_a_schema_is_read_by_the_root_documents_version() {
    let included = schema("", "<xs:complexType name=\"t\"><xs:sequence/><xs:assert test=\"true()\"/></xs:complexType>");
    let root = schema("vc:minVersion=\"1.1\"", "<xs:include schemaLocation=\"b.xsd\"/>");
    let documents = load(&root, "/s/a.xsd", &mut Two(included.clone()));
    assert_eq!(documents.version, XsdVersion::V1_1);
    assert_eq!(documents.list.len(), 2);
    assert_eq!(documents.list.iter().map(|d| d.asks_for).collect::<Vec<_>>(), [XsdVersion::V1_1, XsdVersion::V1_0]);
    assert_eq!(codes(&documents), [(Code::XsdUnsupported11, Severity::Warning)]);
    assert_eq!(documents.diagnostics[0].source, 1, "in the included document");
    // A root that asks for nothing reads the included document as 1.0, where `xs:assert` is not allowed.
    let documents = load(&schema("", "<xs:include schemaLocation=\"b.xsd\"/>"), "/s/a.xsd", &mut Two(included));
    assert_eq!(documents.version, XsdVersion::V1_0);
    assert_eq!(codes(&documents), [(Code::XsdUnexpectedElement, Severity::Error)]);
}

/// What XSD 1.1 adds and is not supported yet: each is an error when the schema is read as 1.0 (as it always was), and a warning that
/// names it when it is read as 1.1, with nothing else said of it.
#[test]
fn what_1_1_adds_is_said_and_left_out_when_a_schema_is_read_as_1_1() {
    let cases: &[(&str, &str)] = &[
        ("<xs:complexType name=\"t\"><xs:sequence/><xs:assert test=\"@a\"/></xs:complexType>", "xs:assert"),
        (
            "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:int\"><xs:assertion test=\"$value gt 0\"/></xs:restriction></xs:simpleType>",
            "xs:assertion",
        ),
        ("<xs:element name=\"e\"><xs:alternative test=\"@a\" type=\"xs:int\"/></xs:element>", "xs:alternative"),
        ("<xs:complexType name=\"t\"><xs:openContent><xs:any/></xs:openContent><xs:sequence/></xs:complexType>", "xs:openContent"),
        ("<xs:defaultOpenContent><xs:any/></xs:defaultOpenContent><xs:element name=\"e\"/>", "xs:defaultOpenContent"),
        ("<xs:override schemaLocation=\"o.xsd\"/><xs:element name=\"e\"/>", "xs:override"),
        ("<xs:complexType name=\"t\"><xs:all><xs:element name=\"a\"/><xs:any/></xs:all></xs:complexType>", "xs:any in an xs:all group"),
        (
            "<xs:group name=\"g\"><xs:all/></xs:group><xs:complexType name=\"t\"><xs:all><xs:group ref=\"g\"/></xs:all></xs:complexType>",
            "xs:group in an xs:all group",
        ),
        (
            "<xs:complexType name=\"t\"><xs:all><xs:element name=\"a\" maxOccurs=\"3\"/></xs:all></xs:complexType>",
            "an element of an xs:all group that may occur more than once",
        ),
        ("<xs:complexType name=\"t\"><xs:sequence><xs:any notQName=\"a\"/></xs:sequence></xs:complexType>", "the attribute 'notQName' of xs:any"),
        (
            "<xs:complexType name=\"t\"><xs:anyAttribute notNamespace=\"##local\"/></xs:complexType>",
            "the attribute 'notNamespace' of xs:anyAttribute",
        ),
        ("<xs:complexType name=\"t\" defaultAttributesApply=\"false\"/>", "the attribute 'defaultAttributesApply' of xs:complexType"),
        ("<xs:attribute name=\"a\" inheritable=\"true\"/>", "the attribute 'inheritable' of xs:attribute"),
        (
            "<xs:complexType name=\"t\"><xs:sequence><xs:element name=\"a\" targetNamespace=\"urn:x\"/></xs:sequence></xs:complexType>",
            "the attribute 'targetNamespace' of xs:element",
        ),
    ];
    for (body, what) in cases {
        let text = schema("", body);
        let as_1_0 = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_0));
        let assembled_1_0 = assemble(&as_1_0);
        let refused = as_1_0.diagnostics.iter().chain(&assembled_1_0.diagnostics).any(|d| d.diagnostic.severity() == Severity::Error);
        assert!(refused, "1.0 refuses {what}: {:?} {:?}", as_1_0.diagnostics, assembled_1_0.diagnostics);
        let as_1_1 = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_1));
        assert_eq!(codes(&as_1_1), [(Code::XsdUnsupported11, Severity::Warning)], "{what}");
        assert_eq!(as_1_1.diagnostics[0].diagnostic.args.first().map(String::as_str), Some(*what));
        let assembly = assemble(&as_1_1);
        assert!(assembly.diagnostics.iter().all(|d| d.diagnostic.severity() != Severity::Error), "{what}: {:?}", assembly.diagnostics);
        assert_eq!(assembly.schema.version, XsdVersion::V1_1);
        assert_eq!(assembly.schema.unsupported.iter().map(|(w, _)| w.as_str()).collect::<Vec<_>>(), [*what]);
    }
}

#[test]
fn a_group_with_a_name_in_an_all_group_is_a_mistake_in_either_version() {
    let text = schema("", "<xs:complexType name=\"t\"><xs:all><xs:group name=\"g\"/></xs:all></xs:complexType>");
    for version in [XsdVersion::V1_0, XsdVersion::V1_1] {
        let documents = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(version));
        assert!(codes(&documents).contains(&(Code::XsdUnexpectedElement, Severity::Error)), "{version:?}: {:?}", codes(&documents));
        assert!(!codes(&documents).iter().any(|(c, _)| *c == Code::XsdUnsupported11), "{version:?}");
    }
}

#[test]
fn a_1_1_construct_inside_an_annotation_is_not_the_schemas() {
    let text = schema("", "<xs:annotation><xs:appinfo><xs:assert test=\"1\"/></xs:appinfo></xs:annotation><xs:element name=\"e\"/>");
    let documents = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_1));
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    assert!(assemble(&documents).schema.unsupported.is_empty());
}

#[test]
fn what_is_left_out_moves_nothing_else() {
    // A mistake after the construct that is left out is reported where it is written, in both versions.
    let text = schema("", "<xs:complexType name=\"t\"><xs:sequence/><xs:assert test=\"1\"/></xs:complexType><xs:element name=\"e\" bogus=\"1\"/>");
    let at = text.find("bogus").expect("written");
    for version in [XsdVersion::V1_0, XsdVersion::V1_1] {
        let documents = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(version));
        let unknown: Vec<_> = documents.diagnostics.iter().filter(|d| d.diagnostic.code == Code::XsdUnknownAttribute).collect();
        assert_eq!(unknown.len(), 1, "{version:?}");
        assert_eq!(unknown[0].diagnostic.span, at..at + "bogus".len(), "{version:?}");
    }
}

#[test]
fn a_plain_1_0_schema_reads_the_same_by_either_version() {
    let text = schema(
        "targetNamespace=\"urn:t\" xmlns:t=\"urn:t\"",
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\" type=\"xs:int\" maxOccurs=\"2\"/></xs:sequence>\
         <xs:attribute name=\"b\" use=\"required\"/></xs:complexType></xs:element><xs:element name=\"x\" type=\"t:nope\"/>",
    );
    let a = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_0));
    let b = load_with(&text, "/s/a.xsd", &mut NoLoader, Some(XsdVersion::V1_1));
    assert_eq!(a.diagnostics, b.diagnostics);
    let (a, b) = (assemble(&a), assemble(&b));
    assert_eq!(a.diagnostics, b.diagnostics);
    assert_eq!(a.diagnostics.len(), 1, "the unresolved type");
    assert!(b.schema.unsupported.is_empty());
}
