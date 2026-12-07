//! Derivation Valid (Restriction, Complex) (Structures §3.4.6) and Particle Valid (Restriction) (§3.9.6): a type derived by
//! restriction allows no more than its base, case by case of the table; and the `final` of a substitution group's head.

use xmlcraft_xsd::{Assembly, NoLoader, XSD_NAMESPACE, assemble, load};

fn build(body: &str) -> Assembly {
    let text = format!(
        "<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\" elementFormDefault=\"qualified\">{body}</xs:schema>"
    );
    let documents = load(&text, "/s/root.xsd", &mut NoLoader);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    assemble(&documents)
}

fn messages(a: &Assembly) -> Vec<String> {
    a.diagnostics.iter().map(|d| d.diagnostic.message()).collect()
}

/// The keys of the problems of a base type `base` (its content) and a type that restricts it with `derived` (its content).
fn verdict(base: &str, derived: &str) -> Vec<String> {
    let a = build(&format!(
        "<xs:complexType name=\"B\">{base}</xs:complexType>\
         <xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"t:B\">{derived}</xs:restriction></xs:complexContent></xs:complexType>"
    ));
    messages(&a)
}

#[track_caller]
fn valid(base: &str, derived: &str) {
    let problems = verdict(base, derived);
    assert!(problems.is_empty(), "should restrict: {problems:?}");
}

#[track_caller]
fn invalid(base: &str, derived: &str, because: &str) {
    let problems = verdict(base, derived);
    assert!(problems.iter().any(|p| p.contains("not a valid restriction") && p.contains(because)), "should not restrict ({because}): {problems:?}");
}

const E: &str = "<xs:element name=\"e\" type=\"xs:string\"/>";

#[test]
fn name_and_type_ok() {
    let base = "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\" maxOccurs=\"3\"/></xs:sequence>";
    valid(base, "<xs:sequence><xs:element name=\"e\" type=\"xs:token\" maxOccurs=\"2\"/></xs:sequence>");
    invalid(base, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" maxOccurs=\"4\"/></xs:sequence>", "occurs");
    invalid(base, "<xs:sequence><xs:element name=\"f\" type=\"xs:string\"/></xs:sequence>", "is not the element");
    invalid(base, "<xs:sequence><xs:element name=\"e\" type=\"xs:int\"/></xs:sequence>", "type of the element");
    invalid(base, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" nillable=\"true\"/></xs:sequence>", "nillable");
    let fixed = "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" fixed=\"x\"/></xs:sequence>";
    valid(fixed, fixed);
    invalid(fixed, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence>", "fixed value");
    let blocked = "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" block=\"extension\"/></xs:sequence>";
    invalid(blocked, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence>", "blocks less");
}

#[test]
fn ns_compat_ns_subset_and_ns_recurse_check_cardinality() {
    let any = "<xs:sequence><xs:any namespace=\"##targetNamespace\" maxOccurs=\"3\"/></xs:sequence>";
    valid(any, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence>");
    valid(any, "<xs:sequence><xs:any namespace=\"##targetNamespace\" maxOccurs=\"2\"/></xs:sequence>");
    invalid(any, "<xs:sequence><xs:any namespace=\"##any\"/></xs:sequence>", "namespaces");
    invalid(any, "<xs:sequence><xs:any namespace=\"##targetNamespace\" processContents=\"lax\"/></xs:sequence>", "less strictly");
    valid(any, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/><xs:element name=\"f\" type=\"xs:string\" maxOccurs=\"2\"/></xs:sequence>");
    invalid(
        any,
        "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/><xs:element name=\"f\" type=\"xs:string\" maxOccurs=\"3\"/></xs:sequence>",
        "takes",
    );
    let other = "<xs:sequence><xs:any namespace=\"##other\"/></xs:sequence>";
    invalid(other, "<xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence>", "namespace the wildcard");
    invalid(any, "<xs:sequence><xs:any namespace=\"urn:other\"/></xs:sequence>", "namespaces");
    valid(other, "<xs:sequence><xs:any namespace=\"urn:a urn:b\"/></xs:sequence>");
    // How often each particle of the group occurs is not compared with the wildcard; the total is.
    let two = "<xs:sequence><xs:any namespace=\"##targetNamespace\" minOccurs=\"2\" maxOccurs=\"2\"/></xs:sequence>";
    valid(two, &format!("<xs:sequence>{E}<xs:element name=\"f\" type=\"xs:string\"/></xs:sequence>"));
    invalid(two, &format!("<xs:sequence>{E}</xs:sequence>"), "allows exactly 2");
}

#[test]
fn recurse_recurse_lax_recurse_unordered_and_map_and_sum() {
    let sequence = format!("<xs:sequence>{E}<xs:element name=\"f\" minOccurs=\"0\"/><xs:element name=\"g\"/></xs:sequence>");
    valid(&sequence, &format!("<xs:sequence>{E}<xs:element name=\"g\"/></xs:sequence>"));
    invalid(&sequence, &format!("<xs:sequence>{E}</xs:sequence>"), "cannot be left out");
    invalid(&sequence, &format!("<xs:sequence><xs:element name=\"g\"/>{E}</xs:sequence>"), "is not the element");
    let choice = format!("<xs:choice>{E}<xs:element name=\"f\"/><xs:element name=\"g\"/></xs:choice>");
    valid(&choice, "<xs:choice><xs:element name=\"f\"/><xs:element name=\"g\"/></xs:choice>");
    invalid(&choice, &format!("<xs:choice><xs:element name=\"g\"/>{E}</xs:choice>"), "nothing in the base's choice");
    let all = format!("<xs:all>{E}<xs:element name=\"f\" minOccurs=\"0\"/></xs:all>");
    valid(&all, &format!("<xs:sequence><xs:element name=\"f\"/>{E}</xs:sequence>"));
    invalid(&all, "<xs:sequence><xs:element name=\"f\"/></xs:sequence>", "is not the element");
    let choices = format!("<xs:choice maxOccurs=\"2\">{E}<xs:element name=\"f\"/></xs:choice>");
    valid(&choices, &format!("<xs:sequence><xs:element name=\"f\"/>{E}</xs:sequence>"));
    invalid(&choices, &format!("<xs:sequence><xs:element name=\"f\"/>{E}<xs:element name=\"f\"/></xs:sequence>"), "particles of the choice");
    invalid(&choice, &format!("<xs:all>{E}<xs:element name=\"f\"/></xs:all>"), "cannot restrict");
}

#[test]
fn pointless_groups_and_the_empty_particle_are_left_out() {
    // A sequence of one particle, a choice in a choice, a particle that occurs no times.
    valid(
        &format!("<xs:sequence><xs:choice>{E}<xs:element name=\"f\"/></xs:choice></xs:sequence>"),
        &format!("<xs:choice><xs:choice>{E}</xs:choice></xs:choice>"),
    );
    valid(
        &format!("<xs:choice>{E}<xs:element name=\"f\"/></xs:choice>"),
        &format!("<xs:choice>{E}<xs:element name=\"f\" minOccurs=\"0\" maxOccurs=\"0\"/></xs:choice>"),
    );
    valid(
        &format!("<xs:sequence>{E}<xs:element name=\"f\"/><xs:element name=\"g\"/></xs:sequence>"),
        &format!("<xs:sequence><xs:sequence>{E}<xs:element name=\"f\"/></xs:sequence><xs:element name=\"g\"/></xs:sequence>"),
    );
    // RecurseAsIfGroup: the element is a group of the base's kind that occurs once.
    valid(&format!("<xs:sequence>{E}<xs:element name=\"f\" minOccurs=\"0\"/></xs:sequence>"), &format!("<xs:sequence>{E}</xs:sequence>"));
    invalid(
        &format!("<xs:choice minOccurs=\"0\">{E}<xs:element name=\"f\"/></xs:choice>"),
        "<xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\"/></xs:sequence>",
        "occurs",
    );
}

#[test]
fn the_kinds_of_content_must_agree() {
    let elements = format!("<xs:sequence>{E}</xs:sequence>");
    let optional = "<xs:sequence><xs:element name=\"e\" minOccurs=\"0\"/></xs:sequence>";
    valid(optional, "");
    invalid(&elements, "", "cannot be");
    let a = build(&format!(
        "<xs:complexType name=\"B\">{elements}</xs:complexType>\
         <xs:complexType name=\"R\" mixed=\"true\"><xs:complexContent><xs:restriction base=\"t:B\">{elements}</xs:restriction></xs:complexContent></xs:complexType>"
    ));
    assert!(messages(&a).iter().any(|m| m.contains("it is mixed")), "{:?}", messages(&a));
}

#[test]
fn attributes_must_be_those_of_the_base_or_its_wildcard() {
    let base = "<xs:attribute name=\"a\" type=\"xs:string\"/><xs:attribute name=\"r\" type=\"xs:string\" use=\"required\"/>\
        <xs:attribute name=\"f\" type=\"xs:string\" fixed=\"x\"/><xs:anyAttribute namespace=\"##other\"/>";
    valid(base, "<xs:attribute name=\"a\" type=\"xs:token\" use=\"required\"/>");
    invalid(base, "<xs:attribute name=\"a\" type=\"xs:int\"/>", "type of the attribute");
    invalid(base, "<xs:attribute name=\"r\" use=\"prohibited\"/>", "required by the base");
    invalid(base, "<xs:attribute name=\"r\" type=\"xs:string\" use=\"optional\"/>", "optional where the base requires");
    invalid(base, "<xs:attribute name=\"f\" type=\"xs:string\" fixed=\"y\"/>", "fixed value");
    invalid(base, "<xs:attribute name=\"new\" type=\"xs:string\"/>", "no wildcard");
    valid(base, "<xs:anyAttribute namespace=\"urn:other\"/>");
    invalid(base, "<xs:anyAttribute namespace=\"##any\"/>", "attribute wildcard allows");
    invalid("", "<xs:anyAttribute/>", "its base has none");
}

#[test]
fn the_type_of_a_member_must_be_derived_as_the_head_final_allows() {
    let types = "<xs:complexType name=\"base\"><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:complexType>\
        <xs:complexType name=\"more\"><xs:complexContent><xs:extension base=\"t:base\"><xs:sequence><xs:element name=\"b\"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>";
    let a = build(&format!(
        "{types}<xs:element name=\"head\" type=\"t:base\" final=\"extension\"/><xs:element name=\"m\" type=\"t:more\" substitutionGroup=\"t:head\"/>"
    ));
    assert!(messages(&a).iter().any(|m| m.contains("final")), "{:?}", messages(&a));
    let a = build(&format!(
        "{types}<xs:element name=\"head\" type=\"t:base\" final=\"restriction\"/><xs:element name=\"m\" type=\"t:more\" substitutionGroup=\"t:head\"/>"
    ));
    assert!(a.diagnostics.is_empty(), "{:?}", messages(&a));
}

#[test]
fn a_substitution_group_head_is_a_choice_of_its_group() {
    let a = build(
        "<xs:element name=\"head\" type=\"xs:string\"/><xs:element name=\"m\" type=\"xs:token\" substitutionGroup=\"t:head\"/>\
         <xs:complexType name=\"B\"><xs:sequence><xs:element ref=\"t:head\"/></xs:sequence></xs:complexType>\
         <xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"t:B\"><xs:sequence><xs:element ref=\"t:m\"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>",
    );
    assert!(a.diagnostics.is_empty(), "a member restricts the head's choice: {:?}", messages(&a));
}

#[test]
fn deep_and_wide_models_end_without_panic() {
    // Groups that hold groups, 300 deep: the particles are nested deeper than the check goes.
    let mut groups: String = (0..300)
        .map(|i| {
            format!(
                "<xs:group name=\"g{i}\"><xs:sequence><xs:sequence minOccurs=\"0\"><xs:group ref=\"t:g{}\"/></xs:sequence></xs:sequence></xs:group>",
                i + 1
            )
        })
        .collect();
    groups.push_str(&format!("<xs:group name=\"g300\"><xs:sequence>{E}</xs:sequence></xs:group>"));
    let a = build(&format!(
        "{groups}<xs:complexType name=\"B\"><xs:group ref=\"t:g0\"/></xs:complexType>\
         <xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"t:B\"><xs:group ref=\"t:g0\"/></xs:restriction></xs:complexContent></xs:complexType>"
    ));
    assert!(!messages(&a).iter().any(|m| m.contains("not a valid restriction")), "{:?}", messages(&a));
    let wide: String = (0..2000).map(|i| format!("<xs:element name=\"e{i}\" minOccurs=\"0\"/>")).collect();
    let problems = verdict(&format!("<xs:sequence>{wide}</xs:sequence>"), &format!("<xs:sequence>{wide}</xs:sequence>"));
    assert!(problems.is_empty(), "identical wide models restrict each other: {problems:?}");
}
