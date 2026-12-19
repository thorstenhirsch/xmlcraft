//! XSD 1.1 IDs and identity constraints, validated: the ID/IDREF table binds each ID to an element (Structures 1.1 §3.17.5.2), lists
//! and unions of IDs and IDREFs count, ENTITY values name unparsed entities, a list of one item is its item in a key, and identity
//! constraints may be referred to by `ref` and have `xpathDefaultNamespace` on their paths (§3.11.2). XSD 1.0 keeps its rules.

use xmlcraft_syntax::{Code, Severity, parse};
use xmlcraft_validate::validate_against_schema;
use xmlcraft_xsd::{NoLoader, XsdVersion, assemble, load_with};

/// A schema document in no namespace with the body.
fn schema(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">{body}</xs:schema>")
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

fn v10(text: &str, xml: &str) -> Vec<Code> {
    check(text, XsdVersion::V1_0, xml)
}

/// `node` elements, each with an optional attribute `a` and children `c` of the type `ty`, and an attribute `r` and children `r` of
/// the type `refs`.
fn nodes(ty: &str, refs: &str, extra: &str) -> String {
    schema(&format!(
        "<xs:element name=\"node\"><xs:complexType><xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\"><xs:element ref=\"node\"/>\
         <xs:element name=\"c\" type=\"{ty}\"/><xs:element name=\"r\" type=\"{refs}\"/></xs:choice>\
         <xs:attribute name=\"a\" type=\"{ty}\"/><xs:attribute name=\"b\" type=\"{ty}\"/><xs:attribute name=\"r\" type=\"{refs}\"/>\
         </xs:complexType></xs:element>{extra}"
    ))
}

#[test]
fn an_id_of_a_child_element_identifies_its_parent() {
    let s = nodes("xs:ID", "xs:IDREF", "");
    // Two children of one element with the same ID: both identify the parent, so the ID is bound to one element.
    assert_eq!(v11(&s, "<node><c>x</c><c>x</c></node>"), []);
    // An attribute of the parent and its child's content: the same element again.
    assert_eq!(v11(&s, "<node a=\"x\"><c>x</c></node>"), []);
    // Two attributes of one element (XSD 1.1 allows several ID attributes).
    assert_eq!(v11(&s, "<node a=\"x\" b=\"x\"/>"), []);
    // An attribute of a child element and the child's own content identify two elements.
    assert_eq!(v11(&s, "<node><node a=\"x\"/><c>x</c></node>"), [Code::CvcDuplicateId]);
    assert_eq!(v11(&s, "<node><node a=\"x\"/><node b=\"x\"/></node>"), [Code::CvcDuplicateId]);
    assert_eq!(v11(&s, "<node><node><c>x</c></node><c>x</c></node>"), [Code::CvcDuplicateId]);
    // A reference finds the ID of a child's content.
    assert_eq!(v11(&s, "<node r=\"x\"><c>x</c></node>"), []);
    assert_eq!(v11(&s, "<node r=\"y\"><c>x</c></node>"), [Code::CvcIdrefNotFound]);
}

#[test]
fn the_id_of_the_root_elements_content_is_bound_to_nothing() {
    let s = schema("<xs:element name=\"id\" type=\"xs:ID\"/>");
    // Its parent is outside the validation (§3.3.4.5, the note after the rule).
    assert_eq!(v11(&s, "<id>x</id>"), [Code::CvcIdrefNotFound]);
    // XSD 1.0 keeps what it did.
    assert_eq!(v10(&s, "<id>x</id>"), []);
}

#[test]
fn lists_and_unions_of_ids_and_idrefs_count() {
    let lists = "<xs:simpleType name=\"ids\"><xs:list itemType=\"xs:ID\"/></xs:simpleType>\
                 <xs:simpleType name=\"refs\"><xs:list itemType=\"xs:IDREF\"/></xs:simpleType>";
    let s = nodes("ids", "refs", lists);
    assert_eq!(v11(&s, "<node a=\"x y\"><node r=\"x y\"/><c>z</c><r>z x</r></node>"), []);
    // An ID twice in one list of one element is one binding.
    assert_eq!(v11(&s, "<node a=\"x x\"/>"), []);
    assert_eq!(v11(&s, "<node a=\"x y\"><node a=\"y\"/></node>"), [Code::CvcDuplicateId]);
    assert_eq!(v11(&s, "<node><node r=\"x q\"/><c>x</c></node>"), [Code::CvcIdrefNotFound]);
    let unions = "<xs:simpleType name=\"idOrInt\"><xs:list><xs:simpleType><xs:union memberTypes=\"xs:integer xs:ID\"/></xs:simpleType>\
                  </xs:list></xs:simpleType><xs:simpleType name=\"refOrInt\"><xs:union memberTypes=\"xs:integer xs:IDREF\"/></xs:simpleType>";
    let s = nodes("idOrInt", "refOrInt", unions);
    // A number is not an ID, so two elements may both have 1; a name is.
    assert_eq!(v11(&s, "<node a=\"1 x\"><node a=\"1\" r=\"x\"/><node r=\"7\"/></node>"), []);
    assert_eq!(v11(&s, "<node a=\"1 x\"><node a=\"x\"/></node>"), [Code::CvcDuplicateId]);
    assert_eq!(v11(&s, "<node a=\"1\"><node r=\"q\"/></node>"), [Code::CvcIdrefNotFound]);
}

#[test]
fn xsd_1_0_keeps_its_id_rules() {
    let s = nodes("xs:ID", "xs:IDREF", "");
    // One ID attribute per type in XSD 1.0.
    let s = s.replace("name=\"b\" type=\"xs:ID\"", "name=\"b\" type=\"xs:string\"");
    // Every ID once in the document, whatever element it identifies.
    assert_eq!(v10(&s, "<node><c>x</c><c>x</c></node>"), [Code::CvcDuplicateId]);
    assert_eq!(v10(&s, "<node a=\"x\"><c>x</c></node>"), [Code::CvcDuplicateId]);
    // A list of IDs is not an ID type in XSD 1.0.
    let lists = "<xs:simpleType name=\"ids\"><xs:list itemType=\"xs:ID\"/></xs:simpleType>";
    let s = nodes("ids", "xs:IDREF", lists);
    assert_eq!(v10(&s, "<node a=\"x\"><node a=\"x\"/></node>"), []);
}

#[test]
fn a_defaulted_id_is_bound_to_its_element() {
    let s = schema(
        "<xs:element name=\"doc\"><xs:complexType><xs:sequence><xs:element name=\"p\" maxOccurs=\"unbounded\"><xs:complexType>\
         <xs:attribute name=\"id\" type=\"xs:ID\" default=\"d\"/><xs:attribute name=\"r\" type=\"xs:IDREF\"/></xs:complexType></xs:element>\
         </xs:sequence></xs:complexType></xs:element>",
    );
    assert_eq!(v11(&s, "<doc><p r=\"d\"/></doc>"), []);
    assert_eq!(v11(&s, "<doc><p/><p/></doc>"), [Code::CvcDuplicateId]);
}

#[test]
fn an_entity_names_an_unparsed_entity() {
    let s = schema(
        "<xs:element name=\"doc\"><xs:complexType><xs:sequence><xs:element name=\"e\" type=\"xs:ENTITIES\" minOccurs=\"0\" default=\"pic\"/>\
         </xs:sequence><xs:attribute name=\"a\" type=\"xs:ENTITY\" default=\"pic\"/></xs:complexType></xs:element>",
    );
    let dtd = "<!DOCTYPE doc [<!NOTATION gif SYSTEM \"gif\"><!ENTITY pic SYSTEM \"p.gif\" NDATA gif><!ENTITY txt \"text\">]>";
    assert_eq!(v11(&s, &format!("{dtd}<doc/>")), []);
    assert_eq!(v11(&s, &format!("{dtd}<doc a=\"pic\"><e/></doc>")), []);
    // A parsed entity is not one; neither is one that is not declared, nor a default that names none.
    assert_eq!(v11(&s, &format!("{dtd}<doc a=\"txt\"/>")), [Code::CvcInvalidValue]);
    assert_eq!(v11(&s, &format!("{dtd}<doc><e>pic other</e></doc>")), [Code::CvcInvalidValue]);
    assert_eq!(v11(&s, "<doc/>"), [Code::CvcInvalidValue]);
    // An external subset may declare it: what is not known is not called invalid.
    assert_eq!(v11(&s, "<!DOCTYPE doc SYSTEM \"doc.dtd\"><doc a=\"other\"/>"), []);
    // XSD 1.0 keeps what it did.
    assert_eq!(v10(&s, "<doc a=\"other\"/>"), []);
}

#[test]
fn a_list_of_one_item_is_its_item_in_a_key() {
    let s = schema(
        "<xs:element name=\"doc\"><xs:complexType><xs:sequence><xs:element name=\"p\" maxOccurs=\"unbounded\"><xs:complexType>\
         <xs:attribute name=\"key\" type=\"xs:Name\"/><xs:attribute name=\"ref\" type=\"names\"/></xs:complexType></xs:element>\
         </xs:sequence></xs:complexType><xs:key name=\"k\"><xs:selector xpath=\"p\"/><xs:field xpath=\"@key\"/></xs:key>\
         <xs:keyref name=\"r\" refer=\"k\"><xs:selector xpath=\"p\"/><xs:field xpath=\"@ref\"/></xs:keyref></xs:element>\
         <xs:simpleType name=\"names\"><xs:list itemType=\"xs:Name\"/></xs:simpleType>",
    );
    let xml = "<doc><p key=\"a\"/><p key=\"b\" ref=\"a\"/></doc>";
    assert_eq!(v11(&s, xml), []);
    assert_eq!(v11(&s, "<doc><p key=\"a\"/><p key=\"b\" ref=\"a b\"/></doc>"), [Code::CvcKeyrefNoKey]);
    // In XSD 1.0 a list is never equal to an atomic value.
    assert_eq!(v10(&s, xml), [Code::CvcKeyrefNoKey]);
}

/// A `doc` of `chap` and `appx` elements of sections with a number `nr` and a reference `ref`; `chap` has the constraints `chap`,
/// `appx` those of `appx`.
fn chapters(chap: &str, appx: &str) -> String {
    schema(&format!(
        "<xs:element name=\"doc\"><xs:complexType><xs:choice maxOccurs=\"unbounded\"><xs:element name=\"chap\" type=\"chap\">{chap}</xs:element>\
         <xs:element name=\"appx\" type=\"chap\">{appx}</xs:element></xs:choice></xs:complexType></xs:element>\
         <xs:complexType name=\"chap\"><xs:sequence maxOccurs=\"unbounded\"><xs:element name=\"s\"><xs:complexType>\
         <xs:attribute name=\"nr\" type=\"xs:decimal\"/><xs:attribute name=\"ref\" type=\"xs:decimal\"/></xs:complexType></xs:element>\
         </xs:sequence></xs:complexType>"
    ))
}

const KEY: &str = "<xs:key name=\"k\"><xs:selector xpath=\"s\"/><xs:field xpath=\"@nr\"/></xs:key>\
                   <xs:keyref name=\"kr\" refer=\"k\"><xs:selector xpath=\"s\"/><xs:field xpath=\"@ref\"/></xs:keyref>";

#[test]
fn an_identity_constraint_can_be_referred_to() {
    let s = chapters(KEY, "<xs:key ref=\"k\"><xs:annotation/></xs:key><xs:keyref ref=\"kr\"/>");
    assert_eq!(v11(&s, "<doc><appx><s nr=\"1\"/><s nr=\"2\" ref=\"1\"/></appx></doc>"), []);
    // The constraints apply to the element that refers to them as to the one that declares them.
    assert_eq!(v11(&s, "<doc><appx><s nr=\"1\"/><s nr=\"1\"/></appx></doc>"), [Code::CvcKeyDuplicate]);
    assert_eq!(v11(&s, "<doc><appx><s nr=\"1\"/><s/></appx></doc>"), [Code::CvcKeyMissing]);
    assert_eq!(v11(&s, "<doc><appx><s nr=\"1\" ref=\"2\"/></appx></doc>"), [Code::CvcKeyrefNoKey]);
    // A reference may come before the constraint it names.
    let s = schema(
        "<xs:element name=\"doc\"><xs:complexType><xs:sequence><xs:element name=\"in\"><xs:complexType><xs:sequence>\
         <xs:element name=\"s\" maxOccurs=\"unbounded\"><xs:complexType><xs:attribute name=\"nr\"/></xs:complexType></xs:element>\
         </xs:sequence></xs:complexType><xs:unique ref=\"u\"/></xs:element></xs:sequence></xs:complexType>\
         <xs:unique name=\"u\"><xs:selector xpath=\"in/s\"/><xs:field xpath=\"@nr\"/></xs:unique></xs:element>",
    );
    assert_eq!(v11(&s, "<doc><in><s nr=\"1\"/><s nr=\"1\"/></in></doc>"), [Code::CvcKeyDuplicate]);
}

#[test]
fn a_reference_to_an_identity_constraint_must_be_right() {
    // Identity-constraint Definition Representation OK (§3.11.3).
    let wrong_kind = chapters(KEY, "<xs:unique ref=\"k\"/>");
    assert_eq!(schema_errors(&wrong_kind, XsdVersion::V1_1), [Code::XsdWrongKind]);
    let unknown = chapters(KEY, "<xs:key ref=\"nothing\"/>");
    assert_eq!(schema_errors(&unknown, XsdVersion::V1_1), [Code::XsdUnresolved]);
    let with_name = chapters(KEY, "<xs:key ref=\"k\" name=\"k2\"/>");
    assert_eq!(schema_errors(&with_name, XsdVersion::V1_1), [Code::XsdConflict]);
    let with_refer = chapters(KEY, "<xs:keyref ref=\"kr\" refer=\"k\"/>");
    assert_eq!(schema_errors(&with_refer, XsdVersion::V1_1), [Code::XsdConflict]);
    let with_paths = chapters(KEY, "<xs:key ref=\"k\"><xs:selector xpath=\"s\"/><xs:field xpath=\"@nr\"/></xs:key>");
    assert!(!schema_errors(&with_paths, XsdVersion::V1_1).is_empty());
    let neither = chapters(KEY, "<xs:key><xs:selector xpath=\"s\"/><xs:field xpath=\"@nr\"/></xs:key>");
    assert!(!schema_errors(&neither, XsdVersion::V1_1).is_empty());
    // XSD 1.0 has no `ref` on identity constraints.
    let s = chapters(KEY, "<xs:key ref=\"k\"/>");
    assert!(!schema_errors(&s, XsdVersion::V1_0).is_empty());
}

#[test]
fn xpath_default_namespace_applies_to_the_element_names_of_the_paths() {
    let s = |selector_default: &str, schema_default: &str, field: &str| {
        format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\" \
             elementFormDefault=\"qualified\" {schema_default}><xs:element name=\"doc\"><xs:complexType><xs:sequence>\
             <xs:element name=\"e\" maxOccurs=\"unbounded\"><xs:complexType><xs:sequence><xs:element name=\"nr\" type=\"xs:integer\"/>\
             </xs:sequence><xs:attribute name=\"a\"/></xs:complexType></xs:element></xs:sequence></xs:complexType>\
             <xs:unique name=\"u\"><xs:selector xpath=\"e\" {selector_default}/><xs:field xpath=\"{field}\"/></xs:unique>\
             </xs:element></xs:schema>"
        )
    };
    let duplicate = "<doc xmlns=\"urn:t\"><e a=\"1\"><nr>1</nr></e><e a=\"2\"><nr>1</nr></e></doc>";
    let duplicate_attribute = "<doc xmlns=\"urn:t\"><e a=\"1\"><nr>1</nr></e><e a=\"1\"><nr>2</nr></e></doc>";
    // The selector's own: `e` is in urn:t, so the constraint sees the elements.
    assert_eq!(v11(&s("xpathDefaultNamespace=\"urn:t\"", "", "t:nr"), duplicate), [Code::CvcKeyDuplicate]);
    assert_eq!(v11(&s("xpathDefaultNamespace=\"##targetNamespace\"", "", "t:nr"), duplicate), [Code::CvcKeyDuplicate]);
    // The schema's, for the field too; an attribute name takes no default namespace.
    assert_eq!(v11(&s("", "xpathDefaultNamespace=\"##targetNamespace\"", "nr"), duplicate), [Code::CvcKeyDuplicate]);
    assert_eq!(v11(&s("", "xpathDefaultNamespace=\"##targetNamespace\"", "@a"), duplicate_attribute), [Code::CvcKeyDuplicate]);
    // `##local` (and no default at all): `e` is in no namespace, so it selects nothing here.
    assert_eq!(v11(&s("xpathDefaultNamespace=\"##local\"", "xpathDefaultNamespace=\"urn:t\"", "t:nr"), duplicate), []);
    assert_eq!(v11(&s("", "", "t:nr"), duplicate), []);
    // `##defaultNamespace`: the default namespace where the selector is written.
    let in_scope = s("xmlns=\"urn:t\" xpathDefaultNamespace=\"##defaultNamespace\"", "", "t:nr");
    assert_eq!(v11(&in_scope, duplicate), [Code::CvcKeyDuplicate]);
}
