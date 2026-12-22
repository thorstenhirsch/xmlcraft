//! Where the rule that each problem breaks is declared: the element, attribute, type, facet or constraint of a schema, or the
//! declaration of a DTD; and nothing where that is not known.

use std::sync::Arc;

use xmlcraft_dtd::{LoadRequest as DtdRequest, Loaded as DtdLoaded, SubsetLoader};
use xmlcraft_syntax::parse;
use xmlcraft_validate::{Declaration, check, check_against_schema_with, validate_against_schema_linked};
use xmlcraft_xsd::xdm::{AssertionHost, Tree, Truth, TypedAtomic, XPathExpression, XPathHost};
use xmlcraft_xsd::{LoadRequest, Loaded, NoLoader, SchemaLoader, XSD_NAMESPACE, XsdVersion, assemble_with, load_with};

/// Schema documents (and external DTD texts) by the end of their location.
struct Map(Vec<(&'static str, String)>);

impl SchemaLoader for Map {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let wanted = request.location.unwrap_or_default();
        self.0
            .iter()
            .find(|(l, _)| l.ends_with(wanted))
            .map(|(l, t)| Loaded { text: t.clone(), location: (*l).to_owned() })
            .ok_or_else(|| format!("{wanted}: no such file"))
    }
}

impl SubsetLoader for Map {
    fn load(&mut self, request: &DtdRequest<'_>) -> Result<DtdLoaded, String> {
        self.0
            .iter()
            .find(|(l, _)| l.ends_with(request.system))
            .map(|(l, t)| DtdLoaded { text: t.clone(), location: (*l).to_owned() })
            .ok_or_else(|| format!("{}: no such file", request.system))
    }
}

/// The text of `declaration` in `text`, up to the end of its first tag.
fn first_tag(text: &str, declaration: &Declaration) -> String {
    let all = &text[declaration.range.clone()];
    match all.find('>') {
        Some(end) => all[..=end].to_owned(),
        None => all.to_owned(),
    }
}

/// Each problem of `xml` against the schema `body`: its code and the first tag of the declaration it points to (empty for none).
fn linked(body: &str, xml: &str) -> Vec<(&'static str, String)> {
    let schema = format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\">{body}</xs:schema>");
    let parsed = parse(xml);
    assert!(parsed.diagnostics().is_empty(), "the test document is not well-formed: {:?}", parsed.diagnostics());
    let mut loader = Map(vec![("/s/r.xsd", schema.clone())]);
    let found = check_against_schema_with(&parsed.syntax(), parsed.diagnostics(), "/s/doc.xml", Some("r.xsd"), &mut loader, None);
    assert!(found.schema_problems.is_empty(), "{:?}", found.schema_problems.iter().map(|p| p.diagnostic.message()).collect::<Vec<_>>());
    assert_eq!(found.validity.len(), found.declarations.len(), "one declaration (or none) for each problem");
    found
        .validity
        .iter()
        .zip(&found.declarations)
        .map(|(d, at)| {
            let at = at.as_ref().map(|at| {
                assert_eq!(found.sources[at.document], "/s/r.xsd");
                first_tag(&schema, at)
            });
            (d.code.key(), at.unwrap_or_default())
        })
        .collect()
}

fn one(code: &'static str, declaration: &str) -> Vec<(&'static str, String)> {
    vec![(code, declaration.to_owned())]
}

const ORDER: &str = "<xs:simpleType name=\"Qty\"><xs:restriction base=\"xs:int\"><xs:minInclusive value=\"1\"/>\
<xs:maxInclusive value=\"10\"/></xs:restriction></xs:simpleType>\
<xs:simpleType name=\"Code\"><xs:restriction base=\"xs:string\"><xs:pattern value=\"[A-Z]+\"/><xs:pattern value=\"x+\"/></xs:restriction>\
</xs:simpleType>\
<xs:simpleType name=\"Codes\"><xs:list itemType=\"Code\"/></xs:simpleType>\
<xs:attribute name=\"lang\" type=\"Code\"/>\
<xs:element name=\"order\"><xs:complexType id=\"o\"><xs:sequence>\
<xs:element name=\"qty\" type=\"Qty\" minOccurs=\"0\"/>\
<xs:element name=\"code\" type=\"Code\" minOccurs=\"0\"/>\
<xs:element name=\"codes\" type=\"Codes\" minOccurs=\"0\"/>\
<xs:element name=\"day\" type=\"xs:date\" minOccurs=\"0\"/>\
<xs:element name=\"price\" minOccurs=\"0\"><xs:complexType><xs:simpleContent><xs:extension base=\"xs:decimal\">\
<xs:attribute ref=\"lang\" fixed=\"EN\"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>\
<xs:element name=\"line\" minOccurs=\"0\" maxOccurs=\"unbounded\"><xs:complexType id=\"l\">\
<xs:attribute name=\"id\" type=\"xs:int\" use=\"required\"/><xs:attribute name=\"v\" fixed=\"1\"/>\
<xs:attribute name=\"see\" type=\"xs:IDREF\"/></xs:complexType></xs:element>\
</xs:sequence></xs:complexType>\
<xs:key name=\"lines\"><xs:selector xpath=\"line\"/><xs:field xpath=\"@id\"/></xs:key>\
</xs:element>";

#[test]
fn a_value_is_linked_to_the_facet_that_rejects_it_else_to_what_gives_it_its_type() {
    assert_eq!(linked(ORDER, "<order><qty>11</qty></order>"), one("cvc.invalid-value", "<xs:maxInclusive value=\"10\"/>"));
    assert_eq!(linked(ORDER, "<order><qty>0</qty></order>"), one("cvc.invalid-value", "<xs:minInclusive value=\"1\"/>"));
    assert_eq!(linked(ORDER, "<order><code>ab</code></order>"), one("cvc.invalid-value", "<xs:pattern value=\"[A-Z]+\"/>"));
    assert_eq!(linked(ORDER, "<order><codes>AB cd</codes></order>"), one("cvc.invalid-value", "<xs:pattern value=\"[A-Z]+\"/>"));
    // Not a date, not an int: a rule of the built-in type the declaration names.
    let day = "<xs:element name=\"day\" type=\"xs:date\" minOccurs=\"0\"/>";
    assert_eq!(linked(ORDER, "<order><day>today</day></order>"), one("cvc.invalid-value", day));
    let qty = "<xs:element name=\"qty\" type=\"Qty\" minOccurs=\"0\"/>";
    assert_eq!(linked(ORDER, "<order><qty>many</qty></order>"), one("cvc.invalid-value", qty));
}

#[test]
fn content_and_attributes_are_linked_to_the_type_or_the_use() {
    let order_type = "<xs:complexType id=\"o\">";
    assert_eq!(linked(ORDER, "<order><other/></order>"), one("cvc.child-not-allowed", order_type));
    assert_eq!(linked(ORDER, "<order>text</order>"), one("cvc.text-not-allowed", order_type));
    assert_eq!(linked(ORDER, "<order><line id=\"1\" w=\"2\"/></order>"), one("cvc.attribute-not-allowed", "<xs:complexType id=\"l\">"));
    let required = "<xs:attribute name=\"id\" type=\"xs:int\" use=\"required\"/>";
    let key = "<xs:key name=\"lines\">";
    assert_eq!(linked(ORDER, "<order><line/></order>"), [("cvc.attribute-required", required.to_owned()), ("cvc.key-field-missing", key.to_owned())]);
    let fixed = "<xs:attribute name=\"v\" fixed=\"1\"/>";
    assert_eq!(linked(ORDER, "<order><line id=\"1\" v=\"2\"/></order>"), one("cvc.fixed-value", fixed));
    // A reference that fixes the value is where it is fixed.
    let reference = "<xs:attribute ref=\"lang\" fixed=\"EN\"/>";
    assert_eq!(linked(ORDER, "<order><price lang=\"DE\">1</price></order>"), one("cvc.fixed-value", reference));
}

#[test]
fn identity_constraints_and_references_are_linked() {
    let key = "<xs:key name=\"lines\">";
    assert_eq!(linked(ORDER, "<order><line id=\"1\"/><line id=\"1\"/></order>"), one("cvc.duplicate-key-value", key));
    let see = "<xs:attribute name=\"see\" type=\"xs:IDREF\"/>";
    assert_eq!(linked(ORDER, "<order><line id=\"1\" see=\"nothing\"/></order>"), one("cvc.idref-has-no-id", see));
}

#[test]
fn what_no_declaration_says_has_no_link() {
    assert_eq!(linked(ORDER, "<unknown/>"), one("cvc.element-not-declared", ""));
    // `xsi:type` naming a type that is not there.
    let xml = "<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><qty xsi:type=\"Missing\">1</qty></order>";
    assert_eq!(linked(ORDER, xml), one("cvc.xsi-type", ""));
}

#[test]
fn nil_and_abstract_are_linked_to_the_declarations() {
    let schema = "<xs:element name=\"a\" abstract=\"true\" type=\"xs:int\"/><xs:element name=\"r\" type=\"xs:int\"/>\
<xs:complexType name=\"T\" abstract=\"true\"/><xs:element name=\"t\" type=\"T\"/>";
    let xml = "<r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\">1</r>";
    assert_eq!(linked(schema, xml), one("cvc.not-nillable", "<xs:element name=\"r\" type=\"xs:int\"/>"));
    assert_eq!(linked(schema, "<a>1</a>"), one("cvc.abstract-element", "<xs:element name=\"a\" abstract=\"true\" type=\"xs:int\"/>"));
    assert_eq!(linked(schema, "<t/>"), one("cvc.abstract-type", "<xs:complexType name=\"T\" abstract=\"true\"/>"));
}

/// An XPath engine whose assertions are all false.
#[derive(Debug)]
struct NothingHolds;

impl AssertionHost for NothingHolds {
    fn assertion(&self, _: &XPathExpression, _: &[TypedAtomic]) -> Truth {
        Truth::False
    }
}

impl XPathHost for NothingHolds {
    fn compile(&self, _: &XPathExpression) -> Result<(), String> {
        Ok(())
    }

    fn evaluate(&self, _: &XPathExpression, _: &Tree, _: &[TypedAtomic]) -> Truth {
        Truth::False
    }
}

#[test]
fn an_xsd_11_assertion_is_linked_to_its_test() {
    let schema = format!(
        "<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\"><xs:element name=\"r\"><xs:complexType><xs:attribute name=\"a\" type=\"xs:int\"/>\
<xs:assert test=\"@a lt 3\"/></xs:complexType></xs:element></xs:schema>"
    );
    let documents = load_with(&schema, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1));
    let assembly = assemble_with(&documents, Some(Arc::new(NothingHolds)));
    let parsed = parse("<r a=\"5\"/>");
    let (problems, declarations) = validate_against_schema_linked(&parsed.syntax(), &assembly.schema);
    assert_eq!(problems.iter().map(|d| d.code.key()).collect::<Vec<_>>(), ["cvc.assertion"]);
    let [Some(at)] = declarations.as_slice() else { panic!("{declarations:?}") };
    assert_eq!(&schema[at.range.clone()], "@a lt 3");
}

/// Each validity problem of a document with a DTD: its code, the text it is in and the start of the declaration (empty for none).
fn linked_dtd(text: &str, files: Vec<(&'static str, String)>) -> Vec<(&'static str, usize, String)> {
    let parsed = parse(text);
    let mut loader = Map(files.clone());
    let found = check(&parsed.syntax(), text, parsed.diagnostics(), "/d/doc.xml", &mut loader);
    assert_eq!(found.validity.len(), found.declarations.len());
    found
        .validity
        .iter()
        .zip(&found.declarations)
        .map(|(d, at)| {
            let (document, slice) = at.as_ref().map_or((0, String::new()), |at| {
                let source = if at.document == 0 { text } else { &files.iter().find(|(l, _)| *l == found.sources[at.document]).unwrap().1 };
                (at.document, first_tag(source, at))
            });
            (d.diagnostic.code.key(), document, slice)
        })
        .collect()
}

#[test]
fn a_dtd_problem_is_linked_to_the_declaration_in_the_document_or_the_external_subset() {
    let internal = "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY><!ATTLIST a n NMTOKEN #REQUIRED>]><r><a>x</a></r>";
    assert_eq!(
        linked_dtd(internal, Vec::new()),
        [
            ("vc.required-attribute-missing", 0, "n NMTOKEN #REQUIRED".to_owned()),
            ("vc.empty-element-has-content", 0, "<!ELEMENT a EMPTY>".to_owned()),
        ]
    );
    // A text declaration at the start of the external subset does not shift what is pointed to.
    let dtd = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!ELEMENT r (a)>\n<!ELEMENT a EMPTY>\n<!ELEMENT b EMPTY>\n".to_owned();
    let found = linked_dtd("<!DOCTYPE r SYSTEM \"r.dtd\"><r><b/></r>", vec![("/d/r.dtd", dtd.clone())]);
    assert_eq!(found, [("vc.child-not-allowed", 1, "<!ELEMENT r (a)>".to_owned())]);
    let found = linked_dtd("<!DOCTYPE r SYSTEM \"r.dtd\"><r><c/></r>", vec![("/d/r.dtd", dtd)]);
    assert_eq!(found, [("vc.element-not-declared", 0, String::new())], "an element that is not declared has nothing to point to");
}
