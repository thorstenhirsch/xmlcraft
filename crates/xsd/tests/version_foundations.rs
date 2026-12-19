//! What a schema read as XSD 1.1 has that one read as 1.0 does not: conditional inclusion (Part 1 §4.2.2), the built-in types of 1.1,
//! the `explicitTimezone` facet, and the rule that the special types are not restricted, listed or united by a schema.

use xmlcraft_datatypes::NoNamespaces;
use xmlcraft_syntax::{Code, Severity};
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::schema::{Schema, TypeKind};
use xmlcraft_xsd::{Assembly, Documents, NoLoader, XSD_NAMESPACE, XsdVersion, assemble, load_with};

const VC: &str = "http://www.w3.org/2007/XMLSchema-versioning";

fn schema(attributes: &str, body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\" xmlns:vc=\"{VC}\" {attributes}>{body}</xs:schema>")
}

fn load(text: &str, version: XsdVersion) -> Documents {
    load_with(text, "/s/a.xsd", &mut NoLoader, Some(version))
}

fn codes(documents: &Documents) -> Vec<(Code, Severity)> {
    documents.diagnostics.iter().map(|d| (d.diagnostic.code, d.diagnostic.severity())).collect()
}

fn assembly_codes(a: &Assembly) -> Vec<Code> {
    a.diagnostics.iter().map(|d| d.diagnostic.code).collect()
}

/// The names written in `text` (`name="…"`) that are global elements of the schema, sorted.
fn elements(text: &str, schema: &Schema) -> Vec<String> {
    let mut names: Vec<String> = text
        .split("name=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|name| schema.element_by_name(&QName::new(None, name)).is_some())
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();
    names
}

fn simple_valid(schema: &Schema, local: &str, lexical: &str) -> bool {
    let id = schema.type_by_name(&QName::new(None, local)).unwrap_or_else(|| panic!("no type {local}"));
    match &schema.type_entry(id).expect("an entry").kind {
        TypeKind::Simple(t) => t.validate(lexical, &NoNamespaces).is_ok(),
        TypeKind::Complex(_) => panic!("{local} is complex"),
    }
}

#[test]
fn min_version_and_max_version_keep_what_is_for_1_1() {
    let text = schema(
        "",
        "<xs:element name=\"for_3_2\" vc:minVersion=\"3.2\"/>\
         <xs:element name=\"from_1_1_to_3_2\" vc:minVersion=\"1.1\" vc:maxVersion=\"3.2\"/>\
         <xs:element name=\"before_1_1\" vc:maxVersion=\"1.1\"/>\
         <xs:element name=\"from_1_0\" vc:minVersion=\"1.0\"/>\
         <xs:element name=\"up_to_1_2\" vc:maxVersion=\" 1.20 \"/>\
         <xs:element name=\"plain\"/>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    assert_eq!(elements(&text, &assemble(&documents).schema), ["from_1_0", "from_1_1_to_3_2", "plain", "up_to_1_2"]);
    // XSD 1.0 knows nothing of conditional inclusion: every element is the schema's.
    let documents = load(&text, XsdVersion::V1_0);
    assert_eq!(elements(&text, &assemble(&documents).schema).len(), 6);
}

#[test]
fn what_a_1_1_processor_ignores_is_ignored_with_all_it_holds() {
    // The same element declared twice, once for 1.1 and once for later: the later one, and the mistakes in it, are not the schema's.
    let text = schema(
        "",
        "<xs:element name=\"e\" vc:minVersion=\"3.0\"><xs:complexType><xs:future/></xs:complexType></xs:element>\
         <xs:element name=\"e\" type=\"xs:string\" vc:maxVersion=\"3.0\"/>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    let a = assemble(&documents);
    assert!(a.diagnostics.is_empty(), "{:?}", assembly_codes(&a));
    assert_eq!(elements(&text, &a.schema), ["e"]);
}

#[test]
fn type_and_facet_availability_are_those_of_this_processor() {
    let text = schema(
        "xmlns:x=\"urn:x\"",
        "<xs:element name=\"has_stamp\" vc:typeAvailable=\"xs:dateTimeStamp xs:anyAtomicType\"/>\
         <xs:element name=\"has_extension\" vc:typeAvailable=\"x:xpathExpression\"/>\
         <xs:element name=\"no_extension\" vc:typeUnavailable=\"x:xpathExpression\"/>\
         <xs:element name=\"no_stamp\" vc:typeUnavailable=\"xs:dateTimeStamp\"/>\
         <xs:element name=\"no_stamp_or_extension\" vc:typeUnavailable=\"xs:dateTimeStamp x:xpathExpression\"/>\
         <xs:element name=\"available_nothing\" vc:typeAvailable=\"\"/>\
         <xs:element name=\"unavailable_nothing\" vc:typeUnavailable=\"\"/>\
         <xs:element name=\"has_timezone\" vc:facetAvailable=\"xs:explicitTimezone xs:pattern\"/>\
         <xs:element name=\"has_assertion\" vc:facetAvailable=\"xs:assertion\"/>\
         <xs:element name=\"has_extension_facet\" vc:facetAvailable=\"x:mod\"/>\
         <xs:element name=\"no_extension_facet\" vc:facetUnavailable=\"x:mod\"/>\
         <xs:element name=\"no_timezone\" vc:facetUnavailable=\"xs:explicitTimezone\"/>\
         <xs:element name=\"string_is_no_facet\" vc:facetAvailable=\"xs:string\"/>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    assert_eq!(
        elements(&text, &assemble(&documents).schema),
        ["available_nothing", "has_assertion", "has_stamp", "has_timezone", "no_extension", "no_extension_facet", "no_stamp_or_extension",]
    );
}

#[test]
fn a_version_control_attribute_of_the_wrong_type_is_a_mistake_and_decides_nothing() {
    let text = schema(
        "",
        "<xs:element name=\"a\" vc:minVersion=\"one\"/>\
         <xs:element name=\"b\" vc:typeAvailable=\"nope:x\"/>\
         <xs:element name=\"c\" vc:facetUnavailable=\"1x\"/>\
         <xs:element name=\"d\" vc:other=\"anything\"/>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert_eq!(codes(&documents), [(Code::XsdBadValue, Severity::Error); 3]);
    let at = |needle: &str| text.find(needle).expect("written");
    let spans: Vec<_> = documents.diagnostics.iter().map(|d| d.diagnostic.span.start).collect();
    assert_eq!(spans, [at("one"), at("nope:x"), at("1x")]);
    assert_eq!(documents.diagnostics[0].diagnostic.args, ["vc:minVersion", "'one' is not a decimal"]);
    assert_eq!(elements(&text, &assemble(&documents).schema), ["a", "b", "c", "d"]);
}

#[test]
fn a_schema_element_that_is_ignored_leaves_an_empty_schema() {
    let text = schema(
        "targetNamespace=\"urn:t\" vc:minVersion=\"1.1\" vc:maxVersion=\"1.1\" elementFormDefault=\"nonsense\"",
        "<xs:element name=\"e\"/><xs:bogus/>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    let document = &documents.list.first().expect("read").document;
    assert_eq!(document.target_namespace.as_deref(), Some("urn:t"));
    assert!(assemble(&documents).schema.element_by_name(&QName::new(Some("urn:t"), "e")).is_none());
}

#[test]
fn what_conditional_inclusion_leaves_out_moves_nothing_else() {
    let text = schema("", "<xs:element name=\"gone\" vc:minVersion=\"2\"><xs:x/></xs:element><xs:element name=\"e\" bogus=\"1\"/>");
    let at = text.find("bogus").expect("written");
    let documents = load(&text, XsdVersion::V1_1);
    assert_eq!(codes(&documents), [(Code::XsdUnknownAttribute, Severity::Error)]);
    assert_eq!(documents.diagnostics[0].diagnostic.span, at..at + "bogus".len());
}

#[test]
fn conditional_inclusion_comes_before_reading() {
    // An identity constraint for a later version is not the schema's; one for 1.1 is, with its selector's `xpathDefaultNamespace`.
    let text = schema(
        "",
        "<xs:element name=\"d\"><xs:unique name=\"t\" vc:minVersion=\"2.0\"><xs:selector xpath=\"a\" xpathDefaultNamespace=\"##local\"/>\
         <xs:field xpath=\"@k\"/></xs:unique></xs:element>\
         <xs:element name=\"e\"><xs:unique name=\"u\" vc:facetAvailable=\"xs:assertion\"><xs:selector xpath=\"a\" xpathDefaultNamespace=\"##local\"/>\
         <xs:field xpath=\"@k\"/></xs:unique></xs:element>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert_eq!(codes(&documents), []);
    let schema = assemble(&documents).schema;
    assert!(schema.unsupported.is_empty());
    assert_eq!(schema.constraints.iter().map(|c| c.name.local.as_str()).collect::<Vec<_>>(), ["u"]);
}

#[test]
fn the_built_in_types_of_1_1_are_known_to_a_schema_read_as_1_1() {
    let text = schema(
        "",
        "<xs:element name=\"a\" type=\"xs:dateTimeStamp\"/><xs:element name=\"b\" type=\"xs:yearMonthDuration\"/>\
         <xs:element name=\"c\" type=\"xs:dayTimeDuration\"/><xs:element name=\"d\" type=\"xs:anyAtomicType\"/>\
         <xs:element name=\"e\" type=\"xs:error\"/>",
    );
    let a = assemble(&load(&text, XsdVersion::V1_1));
    assert!(a.diagnostics.is_empty(), "{:?}", assembly_codes(&a));
    let xs = |l: &str| QName::new(Some(XSD_NAMESPACE), l);
    let atomic = a.schema.type_by_name(&xs("anyAtomicType"));
    assert_eq!(a.schema.type_by_name(&xs("decimal")).and_then(|d| a.schema.type_entry(d)).and_then(|t| t.base), atomic);
    assert_eq!(atomic.and_then(|t| a.schema.type_entry(t)).and_then(|t| t.base), a.schema.type_by_name(&xs("anySimpleType")));
    // As 1.0, none of them is there.
    let a = assemble(&load(&text, XsdVersion::V1_0));
    assert_eq!(assembly_codes(&a).len(), 5, "{:?}", assembly_codes(&a));
    assert!(a.schema.type_by_name(&xs("anyAtomicType")).is_none());
}

#[test]
fn xs_error_is_final_for_every_derivation() {
    for body in [
        "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:error\"/></xs:simpleType>",
        "<xs:simpleType name=\"t\"><xs:list itemType=\"xs:error\"/></xs:simpleType>",
        "<xs:simpleType name=\"t\"><xs:union memberTypes=\"xs:int xs:error\"/></xs:simpleType>",
    ] {
        let a = assemble(&load(&schema("", body), XsdVersion::V1_1));
        assert_eq!(assembly_codes(&a), [Code::XsdDerivationNotAllowed], "{body}");
    }
}

#[test]
fn explicit_timezone_is_read_as_1_1_and_not_as_1_0() {
    let text = schema(
        "",
        "<xs:simpleType name=\"zoned\"><xs:restriction base=\"xs:date\"><xs:explicitTimezone value=\"required\" fixed=\"true\"/>\
         </xs:restriction></xs:simpleType>",
    );
    let documents = load(&text, XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    let a = assemble(&documents);
    assert!(a.diagnostics.is_empty(), "{:?}", assembly_codes(&a));
    assert!(simple_valid(&a.schema, "zoned", "2026-12-12Z"));
    assert!(!simple_valid(&a.schema, "zoned", "2026-12-12"));
    // In 1.0 there is no such facet.
    assert_eq!(codes(&load(&text, XsdVersion::V1_0)), [(Code::XsdUnexpectedElement, Severity::Error)]);
    // A facet the type does not take, and a value that is none of the three, are mistakes of the schema.
    for body in [
        "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:int\"><xs:explicitTimezone value=\"required\"/></xs:restriction></xs:simpleType>",
        "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:time\"><xs:explicitTimezone value=\"always\"/></xs:restriction></xs:simpleType>",
        "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:dateTimeStamp\"><xs:explicitTimezone value=\"optional\"/></xs:restriction>\
         </xs:simpleType>",
    ] {
        let a = assemble(&load(&schema("", body), XsdVersion::V1_1));
        assert_eq!(assembly_codes(&a), [Code::XsdFacetProblem], "{body}");
    }
}

#[test]
fn the_special_types_are_not_restricted_listed_or_united_by_a_1_1_schema() {
    for (body, why) in [
        ("<xs:simpleType name=\"t\"><xs:restriction base=\"xs:anyAtomicType\"/></xs:simpleType>", "no type may restrict 'xs:anyAtomicType'"),
        ("<xs:simpleType name=\"t\"><xs:restriction base=\"xs:anySimpleType\"/></xs:simpleType>", "no type may restrict 'xs:anySimpleType'"),
        (
            "<xs:simpleType name=\"t\"><xs:list itemType=\"xs:anyAtomicType\"/></xs:simpleType>",
            "'xs:anyAtomicType' cannot be the item type of a list",
        ),
        (
            "<xs:simpleType name=\"t\"><xs:union memberTypes=\"xs:int xs:anyAtomicType\"/></xs:simpleType>",
            "'xs:anyAtomicType' cannot be a member of a union",
        ),
        (
            "<xs:simpleType name=\"t\"><xs:union memberTypes=\"xs:anySimpleType\"/></xs:simpleType>",
            "'xs:anySimpleType' cannot be a member of a union",
        ),
    ] {
        let a = assemble(&load(&schema("", body), XsdVersion::V1_1));
        assert_eq!(assembly_codes(&a), [Code::XsdDerivationNotAllowed], "{body}");
        assert_eq!(a.diagnostics[0].diagnostic.args.get(1).map(String::as_str), Some(why), "{body}");
    }
    // XSD 1.0 says nothing of it here (what it says is what it always said).
    let a = assemble(&load(&schema("", "<xs:simpleType name=\"t\"><xs:union memberTypes=\"xs:anySimpleType\"/></xs:simpleType>"), XsdVersion::V1_0));
    assert!(!assembly_codes(&a).contains(&Code::XsdDerivationNotAllowed), "{:?}", assembly_codes(&a));
}

#[test]
fn the_values_of_a_1_1_schema_are_read_as_1_1() {
    let text = schema(
        "",
        "<xs:simpleType name=\"d\"><xs:restriction base=\"xs:date\"><xs:minInclusive value=\"0000-01-01\"/></xs:restriction></xs:simpleType>\
         <xs:simpleType name=\"f\"><xs:restriction base=\"xs:float\"><xs:enumeration value=\"+INF\"/></xs:restriction></xs:simpleType>",
    );
    let a = assemble(&load(&text, XsdVersion::V1_1));
    assert!(a.diagnostics.is_empty(), "{:?}", assembly_codes(&a));
    assert!(simple_valid(&a.schema, "d", "0000-06-01") && !simple_valid(&a.schema, "d", "-0001-12-31"));
    assert!(simple_valid(&a.schema, "f", "INF") && simple_valid(&a.schema, "f", "+INF") && !simple_valid(&a.schema, "f", "-INF"));
    // As 1.0 the facet values are not values of their types.
    let a = assemble(&load(&text, XsdVersion::V1_0));
    assert_eq!(assembly_codes(&a), [Code::XsdFacetProblem, Code::XsdFacetProblem]);
}

#[test]
fn the_documentation_keeps_none_of_the_text_of_what_is_left_out() {
    let text = schema(
        "",
        "<xs:annotation><xs:documentation>kept <p vc:minVersion=\"2.0\">for later</p>and kept</xs:documentation></xs:annotation>\
         <xs:element name=\"e\"/>",
    );
    let read = xmlcraft_xsd::read_with(&text, "/s/a.xsd", Some(XsdVersion::V1_1));
    let document = read.document.expect("read");
    let docs: Vec<&str> = document.annotations.iter().flat_map(|a| &a.documentation).map(|d| d.text.as_str()).collect();
    assert_eq!(docs, ["kept and kept"]);
    // As 1.0 it is all there.
    let read = xmlcraft_xsd::read_with(&text, "/s/a.xsd", Some(XsdVersion::V1_0));
    let document = read.document.expect("read");
    let docs: Vec<&str> = document.annotations.iter().flat_map(|a| &a.documentation).map(|d| d.text.as_str()).collect();
    assert_eq!(docs, ["kept for laterand kept"]);
}

#[test]
fn a_max_occurs_in_an_all_group_that_is_no_number_is_a_mistake() {
    let text = schema("", "<xs:complexType name=\"t\"><xs:all><xs:element name=\"a\" maxOccurs=\"many\"/></xs:all></xs:complexType>");
    let documents = load(&text, XsdVersion::V1_1);
    assert_eq!(codes(&documents), [(Code::XsdBadValue, Severity::Error)]);
    // One that is a number above 1 is 1.1, and read (M10.14).
    let documents = load(&text.replace("many", "unbounded"), XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
    let documents = load(&text.replace("many", " 1 "), XsdVersion::V1_1);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics);
}

#[test]
fn the_documentation_leaves_out_adjacent_and_nested_parts_and_only_its_own() {
    let later = "vc:minVersion=\"2.0\"";
    let text = schema(
        "",
        &format!(
            "<xs:annotation><xs:documentation>a<p {later}>x</p><p {later}>y</p>b<q>c<p {later}>z<p>deeper</p></p>d</q>e</xs:documentation>\
             <xs:documentation>kept</xs:documentation></xs:annotation><xs:element name=\"e\"><xs:annotation><xs:appinfo {later}>gone\
             </xs:appinfo><xs:documentation>f<p {later}/>g</xs:documentation></xs:annotation></xs:element>"
        ),
    );
    let read = xmlcraft_xsd::read_with(&text, "/s/a.xsd", Some(XsdVersion::V1_1));
    assert!(read.diagnostics.is_empty(), "{:?}", read.diagnostics);
    let document = read.document.expect("read");
    let docs: Vec<&str> = document.annotations.iter().flat_map(|a| &a.documentation).map(|d| d.text.as_str()).collect();
    assert_eq!(docs, ["abcde", "kept"]);
    let element = document.items.iter().find_map(|i| match i {
        xmlcraft_xsd::model::Item::Element(e) => Some(e),
        _ => None,
    });
    let docs: Vec<&str> =
        element.and_then(|e| e.annotation.as_ref()).map(|a| a.documentation.iter().map(|d| d.text.as_str()).collect()).unwrap_or_default();
    assert_eq!(docs, ["fg"]);
    // What is taken out as unsupported early in the document is found after what conditional inclusion took out later in it.
    let text = schema(
        "",
        &format!(
            "{}<xs:annotation><xs:documentation>h<p {later}>x</p>i</xs:documentation></xs:annotation>",
            (0..5)
                .map(|n| {
                    format!(
                        "<xs:complexType name=\"t{n}\"><xs:sequence/><xs:assert test=\"1\"><xs:annotation><xs:documentation>early</xs:documentation></xs:annotation></xs:assert>\
                     </xs:complexType>"
                )
            })
            .collect::<String>()
        ),
    );
    let document = xmlcraft_xsd::read_with(&text, "/s/a.xsd", Some(XsdVersion::V1_1)).document.expect("read");
    let docs: Vec<&str> = document.annotations.iter().flat_map(|a| &a.documentation).map(|d| d.text.as_str()).collect();
    assert_eq!(docs, ["hi"]);
}
