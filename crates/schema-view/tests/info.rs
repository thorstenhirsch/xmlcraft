//! What a schema says about one element, attribute or type: its type and bases, rules about values, content, attributes and places.

mod common;

use common::{PURCHASE_ORDER, schema, set_of};
use xmlcraft_schema_view::{
    AttributeAnswer, Info, NodeKind, Place, SchemaSet, ViewState, attribute_info, attribute_written_at, info, reveal, root_key,
};
use xmlcraft_xsd::model::QName;

fn name(namespace: Option<&str>, local: &str) -> QName {
    QName { namespace: namespace.map(str::to_owned), local: local.to_owned() }
}

fn order_name(local: &str) -> QName {
    name(Some("urn:example:orders"), local)
}

/// The facts of the element at the end of `path` (local names of the purchase order's namespace), and the view they are of.
fn at(set: &SchemaSet, path: &[&str]) -> (Info, ViewState, String) {
    let path: Vec<QName> = path.iter().map(|p| order_name(p)).collect();
    let root = set.lookup(&path[0].local, None).expect("the root");
    let mut state = ViewState::default();
    let key = if path.len() == 1 {
        let c = set.component(root).expect("a component");
        root_key(c.kind, &c.name)
    } else {
        reveal(set, &[root], &mut state, &path).expect("revealed")
    };
    let found = info(set, root, &state, &key, None).expect("a node");
    (found, state, key)
}

fn text<'t>(source: &'t str, place: Option<&Place>) -> &'t str {
    place.map_or("", |p| source.get(p.start..p.end).unwrap_or("?"))
}

fn bases(found: &Info) -> Vec<&str> {
    found.bases.iter().map(|b| b.name.as_str()).collect()
}

fn facets(found: &Info) -> Vec<(&str, &str, &str)> {
    found.facets.iter().map(|f| (f.name, f.value.as_str(), f.from.as_str())).collect()
}

#[test]
fn an_element_says_its_type_what_it_is_derived_from_and_where() {
    let set = set_of(PURCHASE_ORDER);
    let (found, ..) = at(&set, &["order", "item", "quantity"]);
    assert_eq!((found.kind, found.name.as_str(), found.namespace.as_deref()), (NodeKind::Element, "quantity", Some("urn:example:orders")));
    assert_eq!(found.type_label.as_deref(), Some("Quantity"));
    assert_eq!(found.occurs.as_deref(), Some("1"));
    let chain = bases(&found);
    assert_eq!(chain[..2], ["Quantity", "xs:positiveInteger"], "{chain:?}");
    assert_eq!(chain.last(), Some(&"xs:anySimpleType"), "{chain:?}");
    assert_eq!(found.bases[0].derivation.as_deref(), Some("restriction"));
    assert!(!found.bases[0].builtin && found.bases[1].builtin);
    assert_eq!(facets(&found), [("maxInclusive", "999", "Quantity")]);
    assert_eq!(text(PURCHASE_ORDER, found.declaration.as_ref()), "quantity");
    assert_eq!(text(PURCHASE_ORDER, found.bases[0].declaration.as_ref()), "Quantity");
    assert_eq!(text(PURCHASE_ORDER, found.facets[0].declaration.as_ref()), "<xs:maxInclusive value=\"999\"/>");
    assert_eq!(found.content, None, "the type says it");
}

#[test]
fn the_facets_of_every_step_count() {
    let set = set_of(PURCHASE_ORDER);
    let (found, ..) = at(&set, &["order", "customer", "email"]);
    assert_eq!(facets(&found), [("pattern", "[^@]+@[^@]+", "Email"), ("minLength", "1", "Name"), ("maxLength", "80", "Name")]);
    assert_eq!(found.occurs.as_deref(), Some("0..3"));
}

#[test]
fn an_element_says_what_it_holds_and_carries() {
    let set = set_of(PURCHASE_ORDER);
    let (order, ..) = at(&set, &["order"]);
    assert_eq!(order.occurs, None, "a global declaration has no occurrences");
    assert_eq!(order.content.as_deref(), Some("(customer, (shipTo, billTo?), comment{0,3}, item+, (creditCard | invoice | (voucher, pin?))?, any*)"));
    assert!(order.any_element && !order.any_attribute);
    let attributes: Vec<_> = order.attributes.iter().map(|a| (a.name.as_str(), a.type_label.as_str(), a.required)).collect();
    assert_eq!(attributes, [("id", "xs:ID", true), ("placed", "xs:dateTime", false), ("currency", "Currency", false)]);
    assert_eq!(order.attributes[2].value, Some(("default", "EUR".to_owned())));
    assert_eq!(order.documentation.as_deref(), Some("One order: who buys, where it goes and what is bought."));
    assert!(order.notes.iter().any(|(k, v)| *k == "key" && v == "lineNumber on item"), "{:?}", order.notes);

    // A base type's content comes first.
    let (customer, ..) = at(&set, &["order", "customer"]);
    assert_eq!(customer.content.as_deref(), Some("(name, email{0,3}, number, referredBy?)"));
    assert_eq!(bases(&customer)[..2], ["CustomerType", "PartyType"]);
    assert_eq!(customer.bases[0].derivation.as_deref(), Some("extension"));
    assert_eq!(customer.type_documentation.as_deref(), Some("A party with a customer number."));
}

#[test]
fn simple_content_is_text_of_a_type_with_attributes() {
    let set = set_of(PURCHASE_ORDER);
    let (price, ..) = at(&set, &["order", "item", "price"]);
    assert_eq!(price.content.as_deref(), Some("text: Amount"));
    assert_eq!(bases(&price)[..3], ["PriceType", "Amount", "xs:decimal"]);
    assert_eq!(facets(&price), [("minInclusive", "0", "Amount"), ("fractionDigits", "2", "Amount")]);
    assert_eq!(price.attributes.len(), 1);
    assert_eq!(price.attributes[0].value, Some(("default", "0.19".to_owned())));
}

#[test]
fn an_element_in_a_choice_says_so() {
    let set = set_of(PURCHASE_ORDER);
    let (card, ..) = at(&set, &["order", "creditCard"]);
    assert_eq!((card.occurs.as_deref(), card.within.as_deref()), (Some("1"), Some("in a choice (0..1)")));
}

#[test]
fn an_attribute_says_its_type_values_and_default() {
    let set = set_of(PURCHASE_ORDER);
    let (_, state, key) = at(&set, &["order"]);
    let root = set.lookup("order", None).expect("order");
    let answer = attribute_info(&set, root, &state, &key, None, &name(None, "currency")).expect("a node");
    let AttributeAnswer::Declared(found) = answer else { panic!("{answer:?}") };
    assert_eq!((found.kind, found.type_label.as_deref(), found.occurs.as_deref()), (NodeKind::Attribute, Some("Currency"), Some("optional")));
    assert_eq!(found.values, ["EUR", "USD", "GBP", "CHF", "SEK"]);
    assert_eq!(found.default.as_deref(), Some("EUR"));
    assert_eq!(text(PURCHASE_ORDER, found.declaration.as_ref()), "currency");
    assert_eq!(attribute_info(&set, root, &state, &key, None, &name(None, "colour")), Some(AttributeAnswer::NotAllowed));
}

#[test]
fn the_type_an_instance_gives_stands_for_the_declared_one() {
    let body = schema(
        "<xs:element name=\"party\" type=\"Party\"/>\
<xs:complexType name=\"Party\"><xs:sequence><xs:element name=\"name\"/></xs:sequence></xs:complexType>\
<xs:complexType name=\"Person\"><xs:complexContent><xs:extension base=\"Party\"><xs:sequence><xs:element name=\"born\" type=\"xs:date\"/>\
</xs:sequence><xs:anyAttribute/></xs:extension></xs:complexContent></xs:complexType>",
    );
    let set = set_of(&body);
    let root = set.lookup("party", None).expect("party");
    let c = set.component(root).expect("a component");
    let key = root_key(c.kind, &c.name);
    let state = ViewState::default();
    let declared = info(&set, root, &state, &key, None).expect("a node");
    assert_eq!(declared.content.as_deref(), Some("(name)"));
    let person = name(None, "Person");
    let given = info(&set, root, &state, &key, Some(&person)).expect("a node");
    assert_eq!(given.type_label.as_deref(), Some("Person"));
    assert_eq!(given.content.as_deref(), Some("(name, born)"));
    assert_eq!(bases(&given)[..2], ["Person", "Party"]);
    assert!(given.any_attribute);
    assert_eq!(attribute_info(&set, root, &state, &key, Some(&person), &name(None, "x")), Some(AttributeAnswer::Wildcard));
    // A built-in type given to an element.
    let builtin = name(Some("http://www.w3.org/2001/XMLSchema"), "int");
    let given = info(&set, root, &state, &key, Some(&builtin)).expect("a node");
    assert_eq!(bases(&given)[0], "xs:int");
    assert!(given.attributes.is_empty());
}

#[test]
fn a_type_and_an_attribute_written_in_a_schema_say_the_same() {
    let set = set_of(PURCHASE_ORDER);
    let quantity = set.lookup("Quantity", None).expect("the type");
    let c = set.component(quantity).expect("a component");
    let found = info(&set, quantity, &ViewState::default(), &root_key(c.kind, &c.name), None).expect("a node");
    assert_eq!((found.kind, found.name.as_str()), (NodeKind::SimpleType, "Quantity"));
    assert_eq!(facets(&found), [("maxInclusive", "999", "Quantity")]);
    assert_eq!(found.occurs, None);

    let party = set.lookup("PartyType", None).expect("the type");
    let c = set.component(party).expect("a component");
    let key = root_key(c.kind, &c.name);
    let found = info(&set, party, &ViewState::default(), &key, None).expect("a node");
    assert_eq!(found.content.as_deref(), Some("(name, email{0,3})"));
    let offset = PURCHASE_ORDER.find("name=\"vatId\"").expect("the attribute");
    let attribute = attribute_written_at(&set, party, &ViewState::default(), &key, 0, offset).expect("the attribute");
    assert_eq!((attribute.name.as_str(), attribute.type_label.as_deref()), ("vatId", Some("xs:token")));
    assert_eq!(attribute_written_at(&set, party, &ViewState::default(), &key, 0, 0), None);
}

#[test]
fn recursion_and_what_is_missing_have_answers() {
    let set = set_of(PURCHASE_ORDER);
    let (found, ..) = at(&set, &["order", "item", "bundle", "item", "bundle", "item", "price"]);
    assert_eq!(found.name, "price");
    // A type that nothing defines, and one derived from itself.
    let body = schema(
        "<xs:element name=\"r\" type=\"Missing\"/>\
<xs:simpleType name=\"Loop\"><xs:restriction base=\"Loop\"/></xs:simpleType><xs:element name=\"l\" type=\"Loop\"/>",
    );
    let set = set_of(&body);
    for (root, first) in [("r", "Missing"), ("l", "Loop")] {
        let id = set.lookup(root, None).expect("the element");
        let c = set.component(id).expect("a component");
        let found = info(&set, id, &ViewState::default(), &root_key(c.kind, &c.name), None).expect("a node");
        assert_eq!(bases(&found)[0], first);
        assert!(found.bases.len() <= 70, "the walk is bounded");
    }
    assert_eq!(info(&set, set.lookup("r", None).expect("r"), &ViewState::default(), "no such key", None), None);
}
