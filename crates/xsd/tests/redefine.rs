//! `xs:redefine` (Structures §4.2.2): the redefining definitions take the place of the originals everywhere, refer to the originals
//! where the specification says, and what is wrong with them is reported where it was written (src-redefine 5–7).

use xmlcraft_xsd::model::{DerivationMethod, QName};
use xmlcraft_xsd::schema::{ContentType, Schema, Term, TypeKind};
use xmlcraft_xsd::{Assembly, LoadRequest, Loaded, SchemaLoader, XSD_NAMESPACE, assemble, load};

const NS: &str = "urn:t";

/// Schema documents by name.
struct Files(Vec<(&'static str, String)>);

impl SchemaLoader for Files {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let wanted = request.location.unwrap_or_default();
        self.0
            .iter()
            .find(|(l, _)| l.ends_with(&format!("/{wanted}")))
            .map(|(l, t)| Loaded { text: t.clone(), location: (*l).to_owned() })
            .ok_or_else(|| format!("no {wanted}"))
    }
}

fn document(namespace: Option<&str>, body: &str) -> String {
    match namespace {
        Some(ns) => format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\" xmlns:t=\"{ns}\" targetNamespace=\"{ns}\">{body}</xs:schema>"),
        None => format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\">{body}</xs:schema>"),
    }
}

/// The root document `root` (in the namespace `urn:t`) with the other documents `others`.
fn assembled(root: &str, others: &[(&'static str, String)]) -> Assembly {
    let mut files = Files(others.to_vec());
    let documents = load(&document(Some(NS), root), "/s/root.xsd", &mut files);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    assemble(&documents)
}

fn keys(a: &Assembly) -> Vec<&'static str> {
    a.diagnostics.iter().map(|d| d.diagnostic.code.key()).collect()
}

fn messages(a: &Assembly) -> Vec<String> {
    a.diagnostics.iter().map(|d| d.diagnostic.message()).collect()
}

fn type_id(schema: &Schema, namespace: Option<&str>, local: &str) -> xmlcraft_xsd::schema::TypeId {
    schema.type_by_name(&QName::new(namespace, local)).unwrap_or_else(|| panic!("no type {local}"))
}

/// The local names of the elements a complex type's content has, in order.
fn element_names(schema: &Schema, id: xmlcraft_xsd::schema::TypeId) -> Vec<String> {
    fn walk(schema: &Schema, p: &xmlcraft_xsd::schema::Particle, out: &mut Vec<String>) {
        match &p.term {
            Term::Element(e) => out.push(schema.element(*e).map(|d| d.name.local.clone()).unwrap_or_default()),
            Term::Sequence(c) | Term::Choice(c) | Term::All(c) => c.iter().for_each(|c| walk(schema, c, out)),
            Term::Wildcard(_) => out.push("*".to_owned()),
        }
    }
    let mut out = Vec::new();
    if let Some(TypeKind::Complex(c)) = schema.type_entry(id).map(|t| &t.kind)
        && let ContentType::ElementOnly(content) | ContentType::Mixed(content) = &c.content
    {
        walk(schema, &content.particle, &mut out);
    }
    out
}

const ORIGINAL: &str = "<xs:simpleType name=\"code\"><xs:restriction base=\"xs:string\"/></xs:simpleType>\
    <xs:complexType name=\"person\"><xs:sequence><xs:element name=\"name\" type=\"xs:string\"/></xs:sequence></xs:complexType>\
    <xs:group name=\"parts\"><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:group>\
    <xs:attributeGroup name=\"common\"><xs:attribute name=\"id\" type=\"xs:string\"/></xs:attributeGroup>\
    <xs:element name=\"who\" type=\"t:person\"/>\
    <xs:complexType name=\"holder\"><xs:group ref=\"t:parts\"/><xs:attributeGroup ref=\"t:common\"/></xs:complexType>";

#[test]
fn the_redefinitions_take_the_place_of_the_originals_everywhere() {
    let a = assembled(
        "<xs:redefine schemaLocation=\"old.xsd\">\
           <xs:simpleType name=\"code\"><xs:restriction base=\"t:code\"><xs:maxLength value=\"3\"/></xs:restriction></xs:simpleType>\
           <xs:complexType name=\"person\"><xs:complexContent><xs:extension base=\"t:person\"><xs:sequence><xs:element name=\"age\" type=\"xs:int\"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
           <xs:group name=\"parts\"><xs:sequence><xs:group ref=\"t:parts\"/><xs:element name=\"b\"/></xs:sequence></xs:group>\
           <xs:attributeGroup name=\"common\"><xs:attributeGroup ref=\"t:common\"/><xs:attribute name=\"lang\" type=\"xs:language\"/></xs:attributeGroup>\
         </xs:redefine>",
        &[("/s/old.xsd", document(Some(NS), ORIGINAL))],
    );
    assert!(a.diagnostics.is_empty(), "{:?}", messages(&a));
    let schema = &a.schema;
    // The type the redefined document's element uses is the redefinition, derived from the original.
    let person = type_id(schema, Some(NS), "person");
    let who = schema.element(schema.element_by_name(&QName::new(Some(NS), "who")).expect("who")).expect("an element");
    assert_eq!(who.type_id, person);
    assert_eq!(element_names(schema, person), ["name", "age"]);
    let entry = schema.type_entry(person).expect("an entry");
    assert_eq!(entry.derivation, Some(DerivationMethod::Extension));
    let original = entry.base.expect("a base");
    assert_ne!(original, person);
    // The original keeps its name for what is shown, and is not found by it.
    assert_eq!(schema.type_entry(original).and_then(|t| t.name.clone()), Some(QName::new(Some(NS), "person")));
    assert_eq!(element_names(schema, original), ["name"]);
    // The simple type is restricted further.
    let code = schema.type_entry(type_id(schema, Some(NS), "code")).expect("code");
    let TypeKind::Simple(st) = &code.kind else { panic!("code is simple") };
    assert!(st.validate("abc", &xmlcraft_datatypes::NoNamespaces).is_ok() && st.validate("abcd", &xmlcraft_datatypes::NoNamespaces).is_err());
    // The group and the attribute group the redefined document's type uses are the redefinitions, with the originals inside.
    let holder = type_id(schema, Some(NS), "holder");
    assert_eq!(element_names(schema, holder), ["a", "b"]);
    let TypeKind::Complex(h) = &schema.type_entry(holder).expect("holder").kind else { panic!("complex") };
    let mut names: Vec<String> = h.attributes.iter().map(|u| schema.attribute(u.attribute).expect("a").name.local.clone()).collect();
    names.sort();
    assert_eq!(names, ["id", "lang"]);
}

#[test]
fn a_document_without_a_namespace_is_redefined_into_the_redefining_one() {
    let a = assembled(
        "<xs:redefine schemaLocation=\"plain.xsd\">\
           <xs:complexType name=\"person\"><xs:complexContent><xs:restriction base=\"t:person\"><xs:sequence><xs:element name=\"name\" type=\"xs:token\"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>\
         </xs:redefine>",
        &[("/s/plain.xsd", document(None, &ORIGINAL.replace("t:", "")))],
    );
    assert!(a.diagnostics.is_empty(), "{:?}", messages(&a));
    let who = a.schema.element(a.schema.element_by_name(&QName::new(Some(NS), "who")).expect("who in the namespace")).expect("who");
    assert_eq!(who.type_id, type_id(&a.schema, Some(NS), "person"));
    assert_eq!(a.schema.type_entry(who.type_id).and_then(|t| t.derivation), Some(DerivationMethod::Restriction));
}

#[test]
fn a_chain_of_redefinitions_ends_with_the_outermost() {
    let middle = document(
        Some(NS),
        "<xs:redefine schemaLocation=\"old.xsd\"><xs:group name=\"parts\"><xs:sequence><xs:group ref=\"t:parts\"/><xs:element name=\"b\"/></xs:sequence></xs:group></xs:redefine>",
    );
    let a = assembled(
        "<xs:redefine schemaLocation=\"middle.xsd\"><xs:group name=\"parts\"><xs:sequence><xs:group ref=\"t:parts\"/><xs:element name=\"c\"/></xs:sequence></xs:group></xs:redefine>",
        &[("/s/middle.xsd", middle), ("/s/old.xsd", document(Some(NS), ORIGINAL))],
    );
    assert!(a.diagnostics.is_empty(), "{:?}", messages(&a));
    assert_eq!(element_names(&a.schema, type_id(&a.schema, Some(NS), "holder")), ["a", "b", "c"]);
}

#[test]
fn what_is_wrong_with_a_redefinition_is_reported_where_it_was_written() {
    let old = [("/s/old.xsd", document(Some(NS), ORIGINAL))];
    let check = |redefinitions: &str| {
        let a = assembled(&format!("<xs:redefine schemaLocation=\"old.xsd\">{redefinitions}</xs:redefine>"), &old);
        (keys(&a), messages(&a))
    };
    // A type that is not derived from the type it redefines (src-redefine 5).
    let (k, m) = check("<xs:simpleType name=\"code\"><xs:restriction base=\"xs:string\"/></xs:simpleType>");
    assert_eq!(k, ["xsd.redefine"], "{m:?}");
    let (k, m) = check("<xs:complexType name=\"person\"><xs:sequence><xs:element name=\"x\"/></xs:sequence></xs:complexType>");
    assert_eq!(k, ["xsd.redefine"], "{m:?}");
    // A group that refers to itself twice, or with other occurrences than one (src-redefine 6.1).
    let (k, m) = check("<xs:group name=\"parts\"><xs:sequence><xs:group ref=\"t:parts\"/><xs:group ref=\"t:parts\"/></xs:sequence></xs:group>");
    assert!(k.contains(&"xsd.redefine") && m.iter().any(|m| m.contains("only once")), "{m:?}");
    let (k, m) = check("<xs:group name=\"parts\"><xs:sequence><xs:group ref=\"t:parts\" maxOccurs=\"2\"/></xs:sequence></xs:group>");
    assert!(k.contains(&"xsd.redefine") && m.iter().any(|m| m.contains("minOccurs and maxOccurs 1")), "{m:?}");
    // A group that does not refer to itself must restrict the original (6.2).
    let (k, m) = check("<xs:group name=\"parts\"><xs:sequence><xs:element name=\"zzz\"/></xs:sequence></xs:group>");
    assert_eq!(k, ["xsd.redefine"], "{m:?}");
    let (k, m) = check("<xs:group name=\"parts\"><xs:sequence><xs:element name=\"a\" type=\"xs:string\" minOccurs=\"1\"/></xs:sequence></xs:group>");
    assert!(k.is_empty(), "a restriction of the original is a valid redefinition: {m:?}");
    // An attribute group that refers to itself twice (7.1), or that does not restrict the original (7.2).
    let (k, m) =
        check("<xs:attributeGroup name=\"common\"><xs:attributeGroup ref=\"t:common\"/><xs:attributeGroup ref=\"t:common\"/></xs:attributeGroup>");
    assert!(k.contains(&"xsd.redefine"), "{m:?}");
    let (k, m) = check("<xs:attributeGroup name=\"common\"><xs:attribute name=\"other\"/></xs:attributeGroup>");
    assert_eq!(k, ["xsd.redefine"], "{m:?}");
    let (k, m) = check("<xs:attributeGroup name=\"common\"><xs:attribute name=\"id\" type=\"xs:NCName\"/></xs:attributeGroup>");
    assert!(k.is_empty(), "{m:?}");
    // A name the redefined document does not define.
    let (k, m) = check("<xs:simpleType name=\"missing\"><xs:restriction base=\"t:missing\"/></xs:simpleType>");
    assert!(k.first() == Some(&"xsd.redefine") && m[0].contains("has no type"), "{m:?}");
    // Redefined twice in one document.
    let (k, m) = check(
        "<xs:simpleType name=\"code\"><xs:restriction base=\"t:code\"/></xs:simpleType><xs:simpleType name=\"code\"><xs:restriction base=\"t:code\"/></xs:simpleType>",
    );
    assert!(k.contains(&"xsd.duplicate-definition"), "{m:?}");
}

#[test]
fn redefinitions_of_damaged_or_missing_documents_do_not_panic() {
    // The redefined document cannot be loaded: that is the one mistake.
    let mut files = Files(Vec::new());
    let documents = load(
        &document(
            Some(NS),
            "<xs:redefine schemaLocation=\"gone.xsd\"><xs:simpleType name=\"a\"><xs:restriction base=\"t:a\"/></xs:simpleType></xs:redefine>",
        ),
        "/s/root.xsd",
        &mut files,
    );
    let load_keys: Vec<&str> = documents.diagnostics.iter().map(|d| d.diagnostic.code.key()).collect();
    assert_eq!(load_keys, ["xsd.document-not-loaded"]);
    let a = assemble(&documents);
    assert!(a.diagnostics.is_empty(), "nothing more is said about what could not be loaded: {:?}", messages(&a));
    // A document that redefines the document that redefines it: each redefinition takes the one before it as its original, and the
    // two top-level definitions of the name are the one mistake.
    let b = document(
        Some(NS),
        "<xs:redefine schemaLocation=\"root.xsd\"><xs:group name=\"g\"><xs:sequence><xs:group ref=\"t:g\"/></xs:sequence></xs:group></xs:redefine><xs:group name=\"g\"><xs:sequence/></xs:group>",
    );
    let root = document(
        Some(NS),
        "<xs:redefine schemaLocation=\"b.xsd\"><xs:group name=\"g\"><xs:sequence><xs:group ref=\"t:g\"/></xs:sequence></xs:group></xs:redefine><xs:group name=\"g\"><xs:choice/></xs:group>",
    );
    let documents = load(&root, "/s/root.xsd", &mut Files(vec![("/s/b.xsd", b), ("/s/root.xsd", root.clone())]));
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    assert_eq!(documents.list[1].redefines, [(0, 0)], "b redefines the root");
    let a = assemble(&documents);
    assert_eq!(keys(&a), ["xsd.duplicate-definition"], "{:?}", messages(&a));
}

#[test]
fn a_name_redefined_from_a_document_that_does_not_define_it_is_a_duplicate_even_through_a_cycle() {
    // The root includes x, which defines g, and redefines b, which (with c, which includes it back) never reaches x: the root's
    // redefinition of g is a second definition, found without going round the cycle of b and c for ever.
    let x = document(Some(NS), "<xs:group name=\"g\"><xs:sequence/></xs:group>");
    let b = document(Some(NS), "<xs:redefine schemaLocation=\"c.xsd\"/>");
    let c = document(Some(NS), "<xs:include schemaLocation=\"b.xsd\"/>");
    let root = document(
        Some(NS),
        "<xs:include schemaLocation=\"x.xsd\"/><xs:redefine schemaLocation=\"b.xsd\"><xs:group name=\"g\"><xs:sequence><xs:group ref=\"t:g\"/></xs:sequence></xs:group></xs:redefine>",
    );
    let documents = load(&root, "/s/root.xsd", &mut Files(vec![("/s/x.xsd", x), ("/s/b.xsd", b), ("/s/c.xsd", c)]));
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    let a = assemble(&documents);
    assert_eq!(keys(&a), ["xsd.duplicate-definition"], "{:?}", messages(&a));
    assert_eq!(a.diagnostics[0].source, 0, "reported in the root, where the redefinition was written");
}

#[test]
fn a_name_redefined_twice_by_one_document_is_a_duplicate() {
    let b = document(Some(NS), "<xs:simpleType name=\"s\"><xs:restriction base=\"xs:string\"/></xs:simpleType>");
    let redefine = "<xs:redefine schemaLocation=\"b.xsd\"><xs:simpleType name=\"s\"><xs:restriction base=\"t:s\"/></xs:simpleType></xs:redefine>";
    let root = document(Some(NS), &format!("{redefine}{redefine}"));
    let documents = load(&root, "/s/root.xsd", &mut Files(vec![("/s/b.xsd", b)]));
    let a = assemble(&documents);
    assert_eq!(keys(&a), ["xsd.duplicate-definition"], "{:?}", messages(&a));
}
