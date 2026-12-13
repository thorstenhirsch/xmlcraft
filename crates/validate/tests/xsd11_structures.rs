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

/// The arguments of the diagnostics of `xml` against the schema read as 1.1, joined.
fn args_of(text: &str, xml: &str) -> String {
    let assembly = assemble(&load_with(text, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)));
    let parsed = parse(xml);
    validate_against_schema(&parsed.syntax(), &assembly.schema).iter().flat_map(|d| d.args.clone()).collect::<Vec<_>>().join(" | ")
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
    // A type derived from a member of a union is substitutable for the union; another type is not (Type Derivation OK (Simple) 2.2.4).
    let union = |global: &str| {
        s.replace(
            "<xs:element name=\"e\" type=\"xs:date\"/>",
            "<xs:element name=\"e\"><xs:simpleType><xs:union memberTypes=\"xs:date xs:int\"/></xs:simpleType></xs:element>",
        )
        .replace("<xs:element name=\"e\" type=\"xs:time\"/>", &format!("<xs:element name=\"e\" type=\"{global}\"/>"))
    };
    assert_eq!(v11(&union("xs:short"), "<doc><e>1</e><f/><e>2</e></doc>"), []);
    assert_eq!(v11(&union("xs:string"), "<doc><e>1</e><f/><e>2</e></doc>"), [Code::CvcChildNotAllowed]);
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

#[test]
fn an_all_group_counts_its_particles() {
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:all><xs:element name=\"a\" form=\"qualified\" minOccurs=\"2\" maxOccurs=\"3\"/>\
         <xs:element name=\"b\" form=\"qualified\" minOccurs=\"0\" maxOccurs=\"unbounded\"/></xs:all></xs:complexType></xs:element>",
    );
    assert!(schema_errors(&s, XsdVersion::V1_0).contains(&Code::XsdComponent), "1.0 allows an element of an all group once");
    let doc = |body: &str| format!("<t:r xmlns:t=\"urn:t\">{body}</t:r>");
    assert_eq!(v11(&s, &doc("<t:a/><t:b/><t:b/><t:a/>")), []);
    assert_eq!(v11(&s, &doc("<t:b/><t:a/><t:a/><t:a/>")), []);
    assert_eq!(v11(&s, &doc("<t:a/><t:b/>")), [Code::CvcContentIncomplete]);
    assert_eq!(v11(&s, &doc("<t:a/><t:a/><t:a/><t:a/>")), [Code::CvcChildNotAllowed]);
    // What finishes the content: the second `a`.
    let assembly = assemble(&load_with(&s, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)));
    let r = assembly.schema.element_by_name(&xmlcraft_xsd::model::QName::new(Some("urn:t"), "r")).expect("r");
    let model = assembly.schema.content_model(assembly.schema.element(r).expect("r").type_id).expect("a model");
    let a = xmlcraft_grammar::Name::new(Some("urn:t"), "a");
    let (after_one, _) = model.step(&model.start(), &a).expect("takes a");
    assert_eq!(model.shortest_completion(&after_one).map(|c| c.len()), Some(1));
    assert_eq!(model.shortest_completion(&model.start()).map(|c| c.len()), Some(2));
}

#[test]
fn an_all_group_takes_wildcards_and_all_groups_by_reference() {
    // The example of Structures 1.1 §3.8.4.1.3: `a` is the element's until it has one, then the wildcard's.
    let s = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"r\"><xs:complexType><xs:all>\
        <xs:any processContents=\"skip\"/><xs:element name=\"a\"/></xs:all></xs:complexType></xs:element></xs:schema>";
    assert_eq!(v11(s, "<r><a/><a/></r>"), []);
    assert_eq!(v11(s, "<r><x/><a/></r>"), []);
    assert_eq!(v11(s, "<r><a/></r>"), [Code::CvcContentIncomplete]);
    assert_eq!(v11(s, "<r><x/><y/></r>"), [Code::CvcChildNotAllowed]);
    // A group of an all group, referenced once, adds its particles.
    let g = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:group name=\"g\"><xs:all><xs:element name=\"b\"/>\
        <xs:element name=\"c\" minOccurs=\"0\"/></xs:all></xs:group><xs:element name=\"r\"><xs:complexType><xs:all>\
        <xs:element name=\"a\"/><xs:group ref=\"g\"/></xs:all></xs:complexType></xs:element></xs:schema>";
    assert_eq!(v11(g, "<r><c/><b/><a/></r>"), []);
    assert_eq!(v11(g, "<r><a/></r>"), [Code::CvcContentIncomplete]);
    // A group of a sequence, or one that occurs more than once, cannot be in an all group.
    let seq =
        g.replace("<xs:group name=\"g\"><xs:all>", "<xs:group name=\"g\"><xs:sequence>").replace("</xs:all></xs:group>", "</xs:sequence></xs:group>");
    assert_eq!(schema_errors(&seq, XsdVersion::V1_1), [Code::XsdComponent]);
    let twice = g.replace("<xs:group ref=\"g\"/>", "<xs:group ref=\"g\" minOccurs=\"0\"/>");
    assert_eq!(schema_errors(&twice, XsdVersion::V1_1), [Code::XsdComponent]);
}

#[test]
fn particles_of_an_all_group_may_not_compete() {
    let two = |a: &str, b: &str| {
        format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"c\"><xs:all>{a}{b}</xs:all></xs:complexType></xs:schema>"
        )
    };
    assert_eq!(schema_errors(&two("<xs:element name=\"a\"/>", "<xs:element name=\"a\"/>"), XsdVersion::V1_1), [Code::XsdAmbiguous]);
    assert_eq!(schema_errors(&two("<xs:any/>", "<xs:any namespace=\"##local\"/>"), XsdVersion::V1_1), [Code::XsdAmbiguous]);
    assert_eq!(schema_errors(&two("<xs:any namespace=\"urn:a\"/>", "<xs:any namespace=\"##local\"/>"), XsdVersion::V1_1), []);
}

#[test]
fn an_all_group_extends_an_all_group() {
    let s = |min: &str| {
        format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"base\"><xs:all><xs:element name=\"a\"/>\
             </xs:all></xs:complexType><xs:element name=\"r\"><xs:complexType><xs:complexContent><xs:extension base=\"base\">\
             <xs:all{min}><xs:element name=\"b\"/></xs:all></xs:extension></xs:complexContent></xs:complexType></xs:element></xs:schema>"
        )
    };
    // One all group of both, in any order; 1.0 cannot put an all group after another.
    assert_eq!(v11(&s(""), "<r><b/><a/></r>"), []);
    assert_eq!(v11(&s(""), "<r><b/></r>"), [Code::CvcContentIncomplete]);
    assert!(schema_errors(&s(""), XsdVersion::V1_0).contains(&Code::XsdComponent));
    // Particle Valid (Extension) 3.1: the same minOccurs.
    assert_eq!(schema_errors(&s(" minOccurs=\"0\""), XsdVersion::V1_1), [Code::XsdComponent]);
}

/// A schema without a target namespace: `prelude` comes first (a `defaultOpenContent`), then the body.
fn plain(prelude: &str, body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">{prelude}{body}</xs:schema>")
}

#[test]
fn open_content_interleaves_the_elements_of_its_wildcard() {
    let s = plain(
        "",
        "<xs:element name=\"r\"><xs:complexType><xs:openContent><xs:any namespace=\"urn:x\" processContents=\"skip\"/></xs:openContent>\
         <xs:sequence><xs:element name=\"a\"/><xs:element name=\"b\"/></xs:sequence></xs:complexType></xs:element>",
    );
    assert_eq!(v11(&s, "<r xmlns:x=\"urn:x\"><x:o/><a/><x:o/><x:p/><b/><x:o/></r>"), []);
    // The model still has to be complete, in its order, and the wildcard lets in only its namespaces.
    assert_eq!(v11(&s, "<r xmlns:x=\"urn:x\"><x:o/><a/></r>"), [Code::CvcContentIncomplete]);
    assert_eq!(v11(&s, "<r><b/><a/></r>"), [Code::CvcChildNotAllowed]);
    assert_eq!(v11(&s, "<r><a/><o/><b/></r>"), [Code::CvcChildNotAllowed]);
    // The particles take an element first: a second 'a' is not open content.
    let any = s.replace("namespace=\"urn:x\"", "namespace=\"##any\"");
    assert_eq!(v11(&any, "<r><a/><o/><b/></r>"), []);
    assert_eq!(v11(&any, "<r><a/><a/><b/></r>"), []);
    // ##definedSibling leaves out the elements of the model.
    let not_siblings = any.replace("namespace=\"##any\"", "namespace=\"##any\" notQName=\"##definedSibling\"");
    assert_eq!(v11(&not_siblings, "<r><a/><o/><b/></r>"), []);
    assert_eq!(v11(&not_siblings, "<r><a/><a/><b/></r>"), [Code::CvcChildNotAllowed]);
    // With the mode none there is no open content.
    let none =
        s.replace("<xs:openContent><xs:any namespace=\"urn:x\" processContents=\"skip\"/></xs:openContent>", "<xs:openContent mode=\"none\"/>");
    assert_eq!(v11(&none, "<r xmlns:x=\"urn:x\"><a/><x:o/><b/></r>"), [Code::CvcChildNotAllowed]);
}

#[test]
fn open_content_as_a_suffix_comes_after_the_model() {
    let s = plain(
        "",
        "<xs:element name=\"r\"><xs:complexType><xs:openContent mode=\"suffix\"><xs:any processContents=\"skip\"/></xs:openContent>\
         <xs:sequence><xs:element name=\"a\"/><xs:element name=\"b\" minOccurs=\"0\"/></xs:sequence></xs:complexType></xs:element>",
    );
    assert_eq!(v11(&s, "<r><a/><b/><o/><b/></r>"), []);
    assert_eq!(v11(&s, "<r><a/><o/></r>"), []);
    // The suffix begins only once the model is satisfied.
    assert_eq!(v11(&s, "<r><o/><a/></r>"), [Code::CvcChildNotAllowed]);
    // And what is expected there is the model's element, not the wildcard.
    let said = args_of(&s, "<r><o/><a/></r>");
    assert!(said.contains("a") && !said.contains("any element"), "{said}");
    assert_eq!(v11(&s, "<r><a/><o/><a/></r>"), []);
    let strict = s.replace("<xs:sequence>", "<xs:sequence><xs:element name=\"z\"/>");
    assert_eq!(v11(&strict, "<r><z/><o/><a/></r>"), [Code::CvcChildNotAllowed]);
}

#[test]
fn default_open_content_applies_to_the_types_of_its_document() {
    let default = "<xs:defaultOpenContent mode=\"interleave\"><xs:any processContents=\"skip\"/></xs:defaultOpenContent>";
    let body = "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:complexType></xs:element>\
                <xs:element name=\"e\"><xs:complexType/></xs:element>";
    let s = plain(default, body);
    assert_eq!(v11(&s, "<r><o/><a/><o/></r>"), []);
    // Not to a type with empty content, unless appliesToEmpty.
    assert_eq!(v11(&s, "<e><o/></e>"), [Code::CvcChildNotAllowed]);
    let to_empty = plain(&default.replace("mode=", "appliesToEmpty=\"true\" mode="), body);
    assert_eq!(v11(&to_empty, "<e><o/></e>"), []);
    // A type's own openContent replaces it, mode none included.
    let own = plain(default, &body.replace("<xs:sequence>", "<xs:openContent mode=\"none\"/><xs:sequence>"));
    assert_eq!(v11(&own, "<r><o/><a/></r>"), [Code::CvcChildNotAllowed]);
    let narrower = plain(
        default,
        &body.replace("<xs:sequence>", "<xs:openContent><xs:any namespace=\"urn:x\" processContents=\"skip\"/></xs:openContent><xs:sequence>"),
    );
    assert_eq!(v11(&narrower, "<r xmlns:x=\"urn:x\"><x:o/><a/></r>"), []);
    assert_eq!(v11(&narrower, "<r><o/><a/></r>"), [Code::CvcChildNotAllowed]);
    // XSD 1.0 has no open content: reading it is a mistake.
    assert!(!schema_errors(&s, XsdVersion::V1_0).is_empty());
}

#[test]
fn an_extension_keeps_and_widens_the_open_content_of_its_base() {
    let s = |own: &str| {
        plain(
            "",
            &format!(
                "<xs:complexType name=\"base\"><xs:openContent mode=\"suffix\"><xs:any namespace=\"urn:x\" processContents=\"skip\"/>\
                 </xs:openContent><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:complexType><xs:element name=\"r\"><xs:complexType>\
                 <xs:complexContent><xs:extension base=\"base\">{own}<xs:sequence><xs:element name=\"b\"/></xs:sequence></xs:extension>\
                 </xs:complexContent></xs:complexType></xs:element>"
            ),
        )
    };
    // Inherited: a suffix of urn:x.
    assert_eq!(v11(&s(""), "<r xmlns:x=\"urn:x\"><a/><b/><x:o/></r>"), []);
    assert_eq!(v11(&s(""), "<r xmlns:x=\"urn:x\"><a/><x:o/><b/></r>"), [Code::CvcChildNotAllowed]);
    // Its own wildcard is joined to the base's.
    let wider = s("<xs:openContent mode=\"interleave\"><xs:any namespace=\"urn:y\" processContents=\"skip\"/></xs:openContent>");
    assert_eq!(v11(&wider, "<r xmlns:x=\"urn:x\" xmlns:y=\"urn:y\"><a/><x:o/><y:o/><b/></r>"), []);
    // An interleaved base cannot be extended by a suffix (Derivation Valid (Extension) 1.4.3.2.2.3).
    let flipped = s("<xs:openContent mode=\"interleave\"><xs:any processContents=\"skip\"/></xs:openContent>")
        .replacen("mode=\"suffix\"", "mode=\"interleave\"", 1)
        .replacen("mode=\"interleave\"><xs:any processContents", "mode=\"suffix\"><xs:any processContents", 1);
    assert_eq!(schema_errors(&flipped, XsdVersion::V1_1), [Code::XsdComponent]);
}

#[test]
fn the_schema_constraints_of_open_content() {
    let s = |open: &str| plain("", &format!("<xs:complexType name=\"c\">{open}<xs:sequence/></xs:complexType>"));
    // Complex Type Definition Representation OK 3 and 4.
    assert_eq!(schema_errors(&s("<xs:openContent/>"), XsdVersion::V1_1), [Code::XsdMissingContent]);
    assert_eq!(schema_errors(&s("<xs:openContent mode=\"none\"><xs:any/></xs:openContent>"), XsdVersion::V1_1), [Code::XsdComponent]);
    assert_eq!(schema_errors(&s("<xs:openContent mode=\"sometimes\"><xs:any/></xs:openContent>"), XsdVersion::V1_1), [Code::XsdBadValue]);
    // defaultOpenContent needs its any, and has no mode none.
    let d = |default: &str| plain(default, "<xs:element name=\"e\"/>");
    assert!(!schema_errors(&d("<xs:defaultOpenContent/>"), XsdVersion::V1_1).is_empty());
    assert_eq!(schema_errors(&d("<xs:defaultOpenContent mode=\"none\"><xs:any/></xs:defaultOpenContent>"), XsdVersion::V1_1), [Code::XsdBadValue]);
    // A mistake in its wildcard is reported once, however many types it serves.
    let types = "<xs:complexType name=\"a\"><xs:sequence><xs:element name=\"e\"/></xs:sequence></xs:complexType>\
                 <xs:complexType name=\"b\"><xs:sequence><xs:element name=\"e\"/></xs:sequence></xs:complexType>";
    let wrong = plain("<xs:defaultOpenContent><xs:any namespace=\"urn:x\" notQName=\"no\"/></xs:defaultOpenContent>", types);
    assert_eq!(schema_errors(&wrong, XsdVersion::V1_1), [Code::XsdComponent]);
    // It comes before the declarations, once.
    let late = plain("<xs:element name=\"e\"/>", "<xs:defaultOpenContent><xs:any/></xs:defaultOpenContent>");
    assert_eq!(schema_errors(&late, XsdVersion::V1_1), [Code::XsdUnexpectedElement]);
}

#[test]
fn a_restriction_lets_in_no_more_by_its_open_content_than_its_base() {
    let s = |own: &str| {
        plain(
            "",
            &format!(
                "<xs:complexType name=\"base\"><xs:openContent><xs:any namespace=\"urn:x\" processContents=\"lax\"/></xs:openContent>\
                 <xs:sequence><xs:element name=\"a\" maxOccurs=\"2\"/></xs:sequence></xs:complexType><xs:complexType name=\"r\"><xs:complexContent>\
                 <xs:restriction base=\"base\"><xs:openContent><xs:any {own}/></xs:openContent><xs:sequence><xs:element name=\"a\"/>\
                 </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"
            ),
        )
    };
    assert_eq!(schema_errors(&s("namespace=\"urn:x\" processContents=\"strict\""), XsdVersion::V1_1), []);
    assert_eq!(schema_errors(&s("namespace=\"urn:x urn:y\" processContents=\"lax\""), XsdVersion::V1_1), [Code::XsdRestriction]);
    assert_eq!(schema_errors(&s("namespace=\"urn:x\" processContents=\"skip\""), XsdVersion::V1_1), [Code::XsdRestriction]);
}

#[test]
fn default_attributes_are_added_to_every_complex_type_that_does_not_say_no() {
    let s = |apply: &str| {
        format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\" defaultAttributes=\"t:common\">\
             <xs:attributeGroup name=\"common\"><xs:attribute name=\"lang\" use=\"required\"/><xs:anyAttribute namespace=\"urn:x\" \
             processContents=\"skip\"/></xs:attributeGroup><xs:element name=\"r\"><xs:complexType{apply}><xs:sequence>\
             <xs:element name=\"s\" form=\"qualified\"><xs:complexType><xs:simpleContent><xs:extension base=\"xs:string\"/>\
             </xs:simpleContent></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>"
        )
    };
    // The type of 'r' and that of 's' (simple content) both have them.
    assert_eq!(v11(&s(""), "<t:r xmlns:t=\"urn:t\" xmlns:x=\"urn:x\" lang=\"en\" x:o=\"1\"><t:s lang=\"de\">x</t:s></t:r>"), []);
    assert_eq!(v11(&s(""), "<t:r xmlns:t=\"urn:t\" lang=\"en\"><t:s>x</t:s></t:r>"), [Code::CvcAttributeRequired]);
    // defaultAttributesApply="false" leaves them out.
    let off = s(" defaultAttributesApply=\"false\"");
    assert_eq!(v11(&off, "<t:r xmlns:t=\"urn:t\"><t:s lang=\"de\">x</t:s></t:r>"), []);
    assert_eq!(v11(&off, "<t:r xmlns:t=\"urn:t\" lang=\"en\"><t:s lang=\"de\">x</t:s></t:r>"), [Code::CvcAttributeNotAllowed]);
    // The group must exist.
    let missing = s("").replace("defaultAttributes=\"t:common\"", "defaultAttributes=\"t:nothing\"");
    assert!(schema_errors(&missing, XsdVersion::V1_1).contains(&Code::XsdUnresolved));
    // XSD 1.0 has neither attribute.
    assert!(!schema_errors(&s(""), XsdVersion::V1_0).is_empty());
}

#[test]
fn a_local_declaration_can_name_its_target_namespace() {
    let s = |own: &str| {
        format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\">\
             <xs:complexType name=\"base\"><xs:sequence><xs:any namespace=\"##any\" processContents=\"skip\" minOccurs=\"0\"/></xs:sequence>\
             <xs:anyAttribute namespace=\"##any\" processContents=\"skip\"/></xs:complexType>\
             <xs:element name=\"r\"><xs:complexType><xs:complexContent><xs:restriction base=\"t:base\"><xs:sequence>{own}</xs:sequence>\
             <xs:attribute name=\"a\" targetNamespace=\"urn:o\"/></xs:restriction></xs:complexContent></xs:complexType></xs:element></xs:schema>"
        )
    };
    let other = s("<xs:element name=\"e\" targetNamespace=\"urn:o\" minOccurs=\"0\"/>");
    assert_eq!(v11(&other, "<t:r xmlns:t=\"urn:t\" xmlns:o=\"urn:o\" o:a=\"1\"><o:e/></t:r>"), []);
    assert_eq!(v11(&other, "<t:r xmlns:t=\"urn:t\" a=\"1\"/>"), [Code::CvcAttributeNotAllowed]);
    // An empty one is no namespace (and differs from the schema's).
    let none = s("<xs:element name=\"e\" targetNamespace=\"\" minOccurs=\"0\"/>");
    assert_eq!(v11(&none, "<t:r xmlns:t=\"urn:t\"><e/></t:r>"), []);
    // Element Declaration Representation OK 4: a name, no form; another namespace only in a restriction.
    assert!(schema_errors(&s("<xs:element ref=\"t:r\" targetNamespace=\"urn:t\"/>"), XsdVersion::V1_1).contains(&Code::XsdComponent));
    assert_eq!(
        schema_errors(&s("<xs:element name=\"e\" form=\"qualified\" targetNamespace=\"urn:t\" minOccurs=\"0\"/>"), XsdVersion::V1_1),
        [Code::XsdConflict]
    );
    // The restriction must be of the nearest complex type: not of one around it.
    let nested = s("<xs:element name=\"e\" minOccurs=\"0\"><xs:complexType><xs:sequence><xs:element name=\"f\" targetNamespace=\"urn:o\"/>\
                    </xs:sequence></xs:complexType></xs:element>");
    assert_eq!(schema_errors(&nested, XsdVersion::V1_1), [Code::XsdComponent]);
    let free = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:t\"><xs:complexType name=\"c\"><xs:sequence>\
                <xs:element name=\"e\" targetNamespace=\"urn:o\"/></xs:sequence></xs:complexType></xs:schema>";
    assert_eq!(schema_errors(free, XsdVersion::V1_1), [Code::XsdComponent]);
    // Its own namespace may be named anywhere; 1.0 has no such attribute.
    assert_eq!(schema_errors(&free.replace("urn:o", "urn:t"), XsdVersion::V1_1), []);
    assert!(!schema_errors(&free.replace("urn:o", "urn:t"), XsdVersion::V1_0).is_empty());
}

#[test]
fn an_id_may_have_a_value_constraint_and_a_type_more_than_one_id_in_1_1() {
    let s = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"r\"><xs:complexType>\
             <xs:attribute name=\"a\" type=\"xs:ID\" fixed=\"x1\"/><xs:attribute name=\"b\" type=\"xs:ID\"/></xs:complexType></xs:element></xs:schema>";
    assert_eq!(v11(s, "<r a=\"x1\" b=\"y\"/>"), []);
    assert_eq!(v11(s, "<r a=\"x2\"/>"), [Code::CvcFixedValue]);
    // Both rules stay in 1.0.
    let errors = schema_errors(s, XsdVersion::V1_0);
    assert!(errors.contains(&Code::XsdValueConstraint) && errors.contains(&Code::XsdComponent), "{errors:?}");
}

#[test]
fn a_default_id_is_an_id() {
    let s = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"r\"><xs:complexType><xs:sequence>\
             <xs:element name=\"n\" maxOccurs=\"unbounded\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:ID\" \
             default=\"p1\" minOccurs=\"0\"/></xs:sequence><xs:attribute name=\"a\" type=\"xs:ID\" default=\"q1\"/></xs:complexType>\
             </xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>";
    assert_eq!(v11(s, "<r><n a=\"x\"><id/></n><n a=\"y\"><id>p2</id></n></r>"), []);
    assert_eq!(v11(s, "<r><n a=\"x\"><id/></n><n a=\"y\"><id>p1</id></n></r>"), [Code::CvcDuplicateId]);
    assert_eq!(v11(s, "<r><n/><n a=\"q1\"/></r>"), [Code::CvcDuplicateId]);
}

/// Documents by location, for a schema of several.
struct Files(Vec<(&'static str, String)>);

impl xmlcraft_xsd::SchemaLoader for Files {
    fn load(&mut self, request: &xmlcraft_xsd::LoadRequest<'_>) -> Result<xmlcraft_xsd::Loaded, String> {
        let location = request.location.ok_or("no location")?;
        let (name, text) = self.0.iter().find(|(name, _)| *name == location).ok_or("not there")?;
        Ok(xmlcraft_xsd::Loaded { text: text.clone(), location: (*name).to_owned() })
    }
}

/// The errors of the schema whose root document is `root`, the others in `files`, and what is wrong with `xml` against it.
fn several(root: &str, files: &[(&'static str, &str)], xml: &str) -> (Vec<Code>, Vec<Code>) {
    let mut loader = Files(files.iter().map(|(n, t)| (*n, (*t).to_owned())).collect());
    let documents = load_with(root, "root.xsd", &mut loader, Some(XsdVersion::V1_1));
    let assembly = assemble(&documents);
    let errors = documents
        .diagnostics
        .iter()
        .chain(&assembly.diagnostics)
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .map(|d| d.diagnostic.code)
        .collect();
    let parsed = parse(xml);
    (errors, validate_against_schema(&parsed.syntax(), &assembly.schema).into_iter().map(|d| d.code).collect())
}

#[test]
fn an_override_replaces_definitions_in_the_documents_it_reaches() {
    let old = plain(
        "<xs:include schemaLocation=\"inc.xsd\"/>",
        "<xs:complexType name=\"name\"><xs:sequence><xs:element name=\"first\"/></xs:sequence></xs:complexType>\
         <xs:element name=\"addressee\" type=\"name\"/>",
    );
    let inc = plain("", "<xs:simpleType name=\"code\"><xs:restriction base=\"xs:int\"/></xs:simpleType><xs:element name=\"c\" type=\"code\"/>");
    let root = |children: &str| plain(&format!("<xs:override schemaLocation=\"old.xsd\">{children}</xs:override>"), "");
    let files = [("old.xsd", old.as_str()), ("inc.xsd", inc.as_str())];
    let given = "<xs:complexType name=\"name\"><xs:sequence><xs:element name=\"given\"/></xs:sequence></xs:complexType>";
    // The type of the overridden document's element is the overriding one.
    assert_eq!(several(&root(given), &files, "<addressee><given/></addressee>"), (vec![], vec![]));
    assert_eq!(several(&root(given), &files, "<addressee><first/></addressee>").1, [Code::CvcChildNotAllowed]);
    // It reaches what that document includes.
    let code = "<xs:simpleType name=\"code\"><xs:restriction base=\"xs:string\"/></xs:simpleType>";
    assert_eq!(several(&root(code), &files, "<c>x</c>"), (vec![], vec![]));
    assert_eq!(several(&root(""), &files, "<c>x</c>").1, [Code::CvcInvalidValue]);
    // A child that replaces nothing is no component; two of one name are a mistake; a simple type does not replace a complex one.
    let nothing = "<xs:element name=\"new\"/>";
    assert_eq!(several(&root(nothing), &files, "<new/>").1, [Code::CvcNotDeclared]);
    assert_eq!(several(&root(&format!("{given}{given}")), &files, "<addressee><given/></addressee>").0, [Code::XsdDuplicateComponent]);
    // One that replaces a definition in two of the documents is one component (the two copies of it are the same).
    let twice = plain("<xs:include schemaLocation=\"inc.xsd\"/>", "<xs:element name=\"c\"/>");
    let files_twice = [("old.xsd", twice.as_str()), ("inc.xsd", inc.as_str())];
    assert_eq!(several(&root("<xs:element name=\"c\" type=\"xs:date\"/>"), &files_twice, "<c>2026-12-13</c>"), (vec![], vec![]));
    let simple = "<xs:simpleType name=\"name\"><xs:restriction base=\"xs:string\"/></xs:simpleType>";
    assert_eq!(several(&root(simple), &files, "<addressee><first/></addressee>"), (vec![], vec![]));
}

#[test]
fn an_override_through_an_override_gives_way_and_takes_the_defaults_of_where_it_goes() {
    let a = plain("", "<xs:element name=\"e\" type=\"xs:int\"/>");
    let b = plain("<xs:override schemaLocation=\"a.xsd\"><xs:element name=\"e\" type=\"xs:boolean\"/></xs:override>", "");
    let root = |e: &str| plain(&format!("<xs:override schemaLocation=\"b.xsd\">{e}</xs:override>"), "");
    let files = [("a.xsd", a.as_str()), ("b.xsd", b.as_str())];
    // B's replacement stands where C has none; C's wins over B's.
    assert_eq!(several(&root(""), &files, "<e>true</e>"), (vec![], vec![]));
    assert_eq!(several(&root("<xs:element name=\"e\" type=\"xs:date\"/>"), &files, "<e>2026-12-13</e>"), (vec![], vec![]));
    assert_eq!(several(&root("<xs:element name=\"e\" type=\"xs:date\"/>"), &files, "<e>true</e>").1, [Code::CvcInvalidValue]);
    // The replacement takes the defaults of the overridden document (§F.2): here its defaultOpenContent, not the root's.
    let old = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:defaultOpenContent><xs:any processContents=\"skip\"/>\
               </xs:defaultOpenContent><xs:complexType name=\"t\"><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:complexType>\
               <xs:element name=\"r\" type=\"t\"/></xs:schema>";
    let new = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:override schemaLocation=\"old.xsd\"><xs:complexType name=\"t\">\
               <xs:sequence><xs:element name=\"b\"/></xs:sequence></xs:complexType></xs:override></xs:schema>";
    assert_eq!(several(new, &[("old.xsd", old)], "<r><o/><b/></r>"), (vec![], vec![]));
}

#[test]
fn a_local_target_namespace_is_compared_with_the_namespace_a_chameleon_takes() {
    let chameleon = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"c\"><xs:sequence>\
                     <xs:element name=\"e\" targetNamespace=\"urn:t\"/></xs:sequence></xs:complexType></xs:schema>";
    let root = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\">\
                <xs:include schemaLocation=\"c.xsd\"/><xs:element name=\"r\" type=\"t:c\"/></xs:schema>";
    assert_eq!(several(root, &[("c.xsd", chameleon)], "<t:r xmlns:t=\"urn:t\"><t:e/></t:r>"), (vec![], vec![]));
    // Read by itself the document has no namespace, and urn:t is another one.
    assert_eq!(schema_errors(chameleon, XsdVersion::V1_1), [Code::XsdComponent]);
}

#[test]
fn what_may_come_next_has_a_suffix_only_once_the_model_is_done() {
    let s = plain(
        "",
        "<xs:complexType name=\"t\"><xs:openContent mode=\"suffix\"><xs:any processContents=\"skip\"/></xs:openContent>\
         <xs:sequence><xs:element name=\"a\"/><xs:element name=\"b\" minOccurs=\"0\"/></xs:sequence></xs:complexType>",
    );
    let assembly = assemble(&load_with(&s, "/s/r.xsd", &mut NoLoader, Some(XsdVersion::V1_1)));
    let id = assembly.schema.type_by_name(&xmlcraft_xsd::model::QName { namespace: None, local: "t".to_owned() }).expect("the type");
    let model = assembly.schema.content_model(id).expect("a model");
    let wildcards =
        |state: &xmlcraft_xsd::ModelState| model.expected(state).iter().filter(|n| matches!(n.symbol, xmlcraft_xsd::Symbol::Wildcard(_))).count();
    let start = model.start();
    assert_eq!(wildcards(&start), 0, "not before 'a'");
    let (after_a, _) = model.step(&start, &xmlcraft_grammar::Name::local("a")).expect("takes a");
    assert_eq!(wildcards(&after_a), 1, "once the model may end");
}

#[test]
fn a_1_1_wildcard_is_described_with_what_it_leaves_out() {
    let s = schema(
        "<xs:element name=\"r\"><xs:complexType><xs:sequence><xs:element name=\"a\"/><xs:any notNamespace=\"##local urn:x\" notQName=\"t:no\" \
         processContents=\"skip\"/></xs:sequence></xs:complexType></xs:element>",
    );
    let said = args_of(&s, "<t:r xmlns:t=\"urn:t\"><a/><b/></t:r>");
    assert!(said.contains("any element not from no namespace or urn:x except '{urn:t}no'"), "{said}");
}
