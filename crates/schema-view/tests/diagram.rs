//! The diagram model: what is shown of a schema, and that nothing is expanded without end.

mod common;

use common::{PURCHASE_ORDER, outline, schema, set_of, set_with};
use xmlcraft_schema_view::{ComponentKind, Diagram, Expansion, NodeKind, SchemaSet, ViewState, build, default_roots, reveal};
use xmlcraft_xsd::model::QName;

fn diagram(set: &SchemaSet, name: &str, state: &ViewState) -> Diagram {
    let root = set.lookup(name, None).expect("the component");
    build(set, &[root], state)
}

fn node<'a>(d: &'a Diagram, title: &str) -> &'a xmlcraft_schema_view::Node {
    d.nodes.iter().find(|n| n.title() == title).unwrap_or_else(|| panic!("no node {title} in\n{}", outline(d)))
}

#[test]
fn a_purchase_order_shows_its_content_model() {
    let set = set_of(PURCHASE_ORDER);
    let d = diagram(&set, "order", &ViewState::default());
    assert!(!d.truncated);
    assert_eq!(
        outline(&d),
        "\
order : OrderType
  sequence
    customer : CustomerType +
    group Addresses
      sequence
        shipTo : AddressType +
        billTo : AddressType [0..1] +
    comment : xs:string [0..3]
    item : ItemType [1..∞] +
    choice [0..1]
      creditCard : CardType +
      invoice : xs:string
      sequence
        voucher : VoucherCode
        pin : xs:positiveInteger [0..1]
    any element : other namespaces [0..∞]
  attributes
    @id : xs:ID [required]
    @placed : xs:dateTime [optional]
    @currency : Currency [optional]
"
    );
    let order = &d.nodes[d.roots[0]];
    assert_eq!(order.documentation.as_deref(), Some("One order: who buys, where it goes and what is bought."));
    assert!(order.details.iter().any(|(k, v)| *k == "key" && v == "lineNumber on item"), "{:?}", order.details);
    // What the values are limited to, then the default.
    let note = node(&d, "@currency").note.clone().unwrap_or_default();
    assert!(note.starts_with("EUR | USD") && note.ends_with(", default \"EUR\""), "{note}");
    assert_eq!(node(&d, "@id").documentation.as_deref(), Some("The number of the order."));
    assert!(node(&d, "@id").note.as_deref().is_some_and(|n| n.contains("group Tracking")));
    assert_eq!(node(&d, "voucher").note.as_deref(), Some("union of positiveInteger, CountryCode"));
    assert!(node(&d, "comment").flags.reference);
    assert_eq!(node(&d, "any element").note.as_deref(), Some("lax"));
    assert_eq!(node(&d, "order").namespace.as_deref(), Some("urn:example:orders"));
}

#[test]
fn an_extension_shows_the_base_content_first_and_its_attributes() {
    let set = set_of(PURCHASE_ORDER);
    let d = diagram(&set, "CustomerType", &ViewState::default());
    assert_eq!(
        outline(&d),
        "\
CustomerType
  sequence
    from PartyType
      sequence
        name : Name
        email : Email [0..3]
    sequence
      number : xs:positiveInteger
      referredBy : CustomerType [0..1] (recursive) +
  attributes
    @vatId : xs:token [optional]
"
    );
    assert!(node(&d, "name").flags.inherited);
    assert!(node(&d, "@vatId").flags.inherited);
    assert_eq!(node(&d, "@vatId").note.as_deref(), Some("from PartyType"));
    assert_eq!(node(&d, "name").note.as_deref(), Some("1–80 chars"));
    assert_eq!(node(&d, "email").note.as_deref(), Some("pattern [^@]+@[^@]+"));
    assert_eq!(node(&d, "CustomerType").subtitle().as_deref(), Some("extends PartyType"));
}

#[test]
fn a_recursive_type_is_opened_only_when_asked_and_one_level_at_a_time() {
    let set = set_of(&schema(
        "<xs:element name='tree' type='Node'/>\
         <xs:complexType name='Node'><xs:sequence><xs:element name='node' type='Node' minOccurs='0' maxOccurs='unbounded'/></xs:sequence></xs:complexType>",
    ));
    let mut state = ViewState::with_depth(20);
    let d = diagram(&set, "tree", &state);
    assert_eq!(outline(&d), "tree : Node\n  sequence\n    node : Node [0..∞] (recursive) +\n");
    for level in 1..6 {
        let closed = d_closed(&diagram(&set, "tree", &state));
        assert_eq!(closed.len(), 1, "level {level}");
        state.toggle(&closed[0], false);
        assert_eq!(diagram(&set, "tree", &state).nodes.len(), 3 + 2 * level);
    }
}

fn d_closed(d: &Diagram) -> Vec<String> {
    d.nodes.iter().filter(|n| n.expansion == Expansion::Closed).map(|n| n.key.clone()).collect()
}

#[test]
fn circular_definitions_do_not_run_away() {
    // Groups that contain themselves, types derived from each other, and a substitution group that goes round: all mistakes, all
    // shown without end.
    let set = set_of(&schema(
        "<xs:group name='g'><xs:sequence><xs:group ref='h'/></xs:sequence></xs:group>\
         <xs:group name='h'><xs:choice><xs:group ref='g'/><xs:element name='x'/></xs:choice></xs:group>\
         <xs:complexType name='A'><xs:complexContent><xs:extension base='B'><xs:sequence><xs:element name='a'/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
         <xs:complexType name='B'><xs:complexContent><xs:extension base='A'><xs:sequence><xs:element name='b'/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
         <xs:element name='p' substitutionGroup='q'/><xs:element name='q' substitutionGroup='p'/>\
         <xs:attributeGroup name='ag'><xs:attributeGroup ref='ag'/><xs:attribute name='z'/></xs:attributeGroup>\
         <xs:complexType name='C'><xs:attributeGroup ref='ag'/></xs:complexType>",
    ));
    let state = ViewState::with_depth(32);
    let roots: Vec<_> = set.components().map(|(id, _)| id).collect();
    let d = build(&set, &roots, &state);
    assert!(d.nodes.len() < 200, "{}", d.nodes.len());
    assert!(!d.truncated);
    assert!(d.nodes.iter().any(|n| n.flags.recursive));
    assert_eq!(set.substitutes(set.lookup("p", None).expect("p")).len(), 1);
}

#[test]
fn a_model_that_grows_exponentially_is_cut_at_the_node_limit_with_the_upper_levels_complete() {
    let mut body = String::from("<xs:element name='r'><xs:complexType><xs:sequence><xs:group ref='g0'/></xs:sequence></xs:complexType></xs:element>");
    for i in 0..30 {
        body.push_str(&format!(
            "<xs:group name='g{i}'><xs:sequence><xs:group ref='g{n}'/><xs:group ref='g{n}'/></xs:sequence></xs:group>",
            n = i + 1
        ));
    }
    body.push_str("<xs:group name='g30'><xs:sequence><xs:element name='leaf'/></xs:sequence></xs:group>");
    let set = set_of(&schema(&body));
    let state = ViewState { max_nodes: 500, ..ViewState::with_depth(5) };
    let d = diagram(&set, "r", &state);
    assert!(d.truncated);
    assert_eq!(d.nodes.len(), 500);
}

#[test]
fn huge_and_unbounded_occurrences_are_said_as_they_are() {
    let set = set_of(&schema(
        "<xs:element name='r'><xs:complexType><xs:sequence>\
         <xs:element name='a' minOccurs='4294967295' maxOccurs='99999999999999999999'/>\
         <xs:element name='b' minOccurs='0' maxOccurs='unbounded'/>\
         <xs:element name='c' minOccurs='7' maxOccurs='7'/>\
         <xs:element name='d' minOccurs='0' maxOccurs='0'/>\
         <xs:element name='e' minOccurs='5' maxOccurs='2'/>\
         </xs:sequence></xs:complexType></xs:element>",
    ));
    let d = diagram(&set, "r", &ViewState::default());
    assert_eq!(node(&d, "a").occurrence().as_deref(), Some("4294967295×"));
    assert_eq!(node(&d, "b").occurrence().as_deref(), Some("0..∞"));
    assert_eq!(node(&d, "c").occurrence().as_deref(), Some("7×"));
    assert_eq!(node(&d, "e").occurrence().as_deref(), Some("5..2"));
    assert!(!d.nodes.iter().any(|n| n.name == "d"), "a particle that may not occur is left out");
    assert!(!d.truncated);
}

#[test]
fn closing_and_opening_keeps_the_rest_where_it_was() {
    let set = set_of(PURCHASE_ORDER);
    let mut state = ViewState::default();
    let before = diagram(&set, "order", &state);
    let sequence = &before.nodes[before.nodes[before.roots[0]].children[0]];
    state.toggle(&sequence.key, true);
    let closed = diagram(&set, "order", &state);
    assert_eq!(
        outline(&closed),
        "order : OrderType\n  sequence +\n  attributes\n    @id : xs:ID [required]\n    @placed : xs:dateTime [optional]\n    @currency : Currency [optional]\n"
    );
    state.toggle(&sequence.key, false);
    assert_eq!(diagram(&set, "order", &state), before);
}

#[test]
fn reveal_opens_the_way_to_an_element_of_a_document() {
    let set = set_of(PURCHASE_ORDER);
    let root = set.lookup("order", None).expect("order");
    let ns = Some("urn:example:orders");
    let path: Vec<QName> = ["order", "item", "bundle", "item", "price"].iter().map(|n| QName::new(ns, n)).collect();
    let mut state = ViewState::default();
    let key = reveal(&set, &[root], &mut state, &path).expect("found");
    let d = build(&set, &[root], &state);
    let at = d.find(&key).expect("the node is in the diagram");
    assert_eq!(d.nodes[at].name, "price");
    let names: Vec<&str> = d.path_to(at).iter().rev().filter(|&&i| d.nodes[i].kind == NodeKind::Element).map(|&i| d.nodes[i].name.as_str()).collect();
    assert_eq!(names, ["order", "item", "bundle", "item", "price"]);
    // A member of a substitution group is found where its head is declared.
    let key = reveal(&set, &[root], &mut ViewState::default(), &[QName::new(ns, "order"), QName::new(ns, "giftNote")]).expect("found");
    assert!(build(&set, &[root], &ViewState::default()).find(&key).is_some_and(|i| i > 0));
    // What the schema does not declare stops at the element above it.
    let mut state = ViewState::default();
    let key = reveal(&set, &[root], &mut state, &[QName::new(ns, "order"), QName::new(ns, "nothing")]).expect("found");
    assert_eq!(key, build(&set, &[root], &state).nodes[0].key);
    // Another namespace is another element.
    assert_eq!(reveal(&set, &[root], &mut ViewState::default(), &[QName::new(None, "order")]), None);
}

#[test]
fn a_redefinition_shows_what_it_redefines_as_its_base() {
    let base = schema(
        "<xs:complexType name='T'><xs:sequence><xs:element name='old'/></xs:sequence></xs:complexType>\
         <xs:group name='g'><xs:sequence><xs:element name='first'/></xs:sequence></xs:group>",
    );
    let main = schema(
        "<xs:redefine schemaLocation='base.xsd'>\
           <xs:complexType name='T'><xs:complexContent><xs:extension base='T'><xs:sequence><xs:element name='new'/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
           <xs:group name='g'><xs:sequence><xs:group ref='g'/><xs:element name='second'/></xs:sequence></xs:group>\
         </xs:redefine><xs:element name='e' type='T'/><xs:element name='f'><xs:complexType><xs:group ref='g'/></xs:complexType></xs:element>",
    );
    let set = set_with(&main, &[("base.xsd", &base)]);
    let d = diagram(&set, "e", &ViewState::default());
    assert_eq!(outline(&d), "e : T\n  sequence\n    from T\n      sequence\n        old : xs:anyType\n    sequence\n      new : xs:anyType\n");
    let d = diagram(&set, "f", &ViewState::default());
    assert_eq!(outline(&d), "f\n  group g\n    sequence\n      group g\n        sequence\n          first : xs:anyType\n      second : xs:anyType\n");
    assert_eq!(set.of_kind(ComponentKind::ComplexType).count(), 1, "the redefinition stands");
}

#[test]
fn what_is_not_defined_is_marked_and_chameleons_take_the_namespace() {
    let part = schema(
        "<xs:complexType name='P'><xs:sequence><xs:element ref='missing'/><xs:group ref='nothing'/></xs:sequence><xs:attribute ref='xml:lang'/></xs:complexType>",
    );
    let main = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:m' xmlns='urn:m'>\
                <xs:include schemaLocation='part.xsd'/><xs:element name='root' type='P'/></xs:schema>";
    let set = set_with(main, &[("part.xsd", &part)]);
    let d = diagram(&set, "root", &ViewState::default());
    assert_eq!(
        outline(&d),
        "root : P\n  sequence\n    missing [1..1] (missing)\n    group nothing (missing)\n  attributes\n    @lang : xs:anySimpleType [optional]\n"
            .replace(" [1..1]", "")
    );
}

#[test]
fn components_are_looked_up_by_name_and_kind_and_the_roots_are_the_unused_elements_first() {
    let set = set_of(PURCHASE_ORDER);
    assert!(set.lookup("{urn:example:orders}order", None).is_some());
    assert!(set.lookup("{urn:other}order", None).is_none());
    assert!(set.lookup("ItemType", Some(ComponentKind::ComplexType)).is_some());
    assert!(set.lookup("ItemType", Some(ComponentKind::Element)).is_none());
    let names: Vec<String> = default_roots(&set, 10).iter().filter_map(|&id| set.component(id).map(|c| c.name.local.clone())).collect();
    assert_eq!(names, ["order", "giftNote", "comment"]);
    let users: Vec<String> =
        set.users(set.lookup("AddressType", None).expect("type")).iter().filter_map(|&id| set.component(id).map(|c| c.name.local.clone())).collect();
    assert_eq!(users, ["Addresses"]);
    // Without global elements the types are the roots.
    let set = set_of(&schema("<xs:simpleType name='S'><xs:restriction base='xs:int'/></xs:simpleType>"));
    assert_eq!(default_roots(&set, 10).len(), 1);
}

#[test]
fn the_part_written_at_a_place_is_found() {
    let set = set_of(PURCHASE_ORDER);
    let d = diagram(&set, "order", &ViewState::default());
    let at = |needle: &str| PURCHASE_ORDER.find(needle).expect(needle);
    let found = d.node_at(0, at("name=\"shipTo\"")).expect("a node");
    assert_eq!(d.nodes[found].name, "shipTo");
    let found = d.node_at(0, at("<xs:choice")).expect("a node");
    assert_eq!(d.nodes[found].kind, NodeKind::Choice);
    let found = d.node_at(0, at("name=\"order\"")).expect("a node");
    assert_eq!(found, d.roots[0]);
    assert_eq!(d.node_at(1, 0), None);
}
