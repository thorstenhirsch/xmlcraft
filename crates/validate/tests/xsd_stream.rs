//! A document read in pieces is validated as its syntax tree is: the same problems, at the same places, with the same declarations.
//! And what reading in pieces leaves out, to keep its memory bounded, is said.

use proptest::prelude::*;
use xmlcraft_syntax::{Diagnostic, parse};
use xmlcraft_validate::{Declaration, StreamLimits, StreamStop, Streamed, XsdLimits, XsdStream, validate_against_schema_linked};
use xmlcraft_xsd::{Assembly, NoLoader, XSD_NAMESPACE, assemble, load};

/// The schema of the generated documents: a key over all items and a keyref to it, a unique on names, a unique in each group, IDs and
/// ID references, a recursive type, mixed content, `xsi:type` and `xsi:nil`, defaults and fixed values.
const SCHEMA: &str = r#"
  <xs:element name="root">
    <xs:complexType>
      <xs:choice minOccurs="0" maxOccurs="unbounded">
        <xs:element name="item" type="Item"/>
        <xs:element name="ref"><xs:complexType><xs:attribute name="to" type="xs:string"/><xs:attribute name="idref" type="xs:IDREFS"/></xs:complexType></xs:element>
        <xs:element name="group" type="Group"/>
        <xs:element name="note" nillable="true" type="xs:string"/>
        <xs:element name="money" type="Money" default="3"/>
      </xs:choice>
      <xs:attribute name="version" type="xs:int" fixed="1"/>
    </xs:complexType>
    <xs:key name="itemKey"><xs:selector xpath=".//item"/><xs:field xpath="@key"/></xs:key>
    <xs:keyref name="refs" refer="itemKey"><xs:selector xpath=".//ref"/><xs:field xpath="@to"/></xs:keyref>
    <xs:unique name="names"><xs:selector xpath=".//item|."/><xs:field xpath="name|@version"/></xs:unique>
  </xs:element>
  <xs:complexType name="Item">
    <xs:sequence>
      <xs:element name="name" type="xs:token" minOccurs="0"/>
      <xs:element name="qty" type="xs:int" minOccurs="0"/>
      <xs:element name="item" type="Item" minOccurs="0" maxOccurs="unbounded"/>
    </xs:sequence>
    <xs:attribute name="key" type="xs:string"/>
    <xs:attribute name="id" type="xs:ID"/>
    <xs:attribute name="link" type="xs:IDREF"/>
    <xs:attribute name="kind" type="xs:NMTOKEN" default="a"/>
  </xs:complexType>
  <xs:complexType name="Group" mixed="true">
    <xs:sequence><xs:element name="item" type="Item" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
  </xs:complexType>
  <xs:element name="other" type="xs:string"/>
  <xs:simpleType name="Money"><xs:restriction base="xs:int"><xs:minInclusive value="0"/></xs:restriction></xs:simpleType>
  <xs:simpleType name="Big"><xs:restriction base="Money"><xs:minInclusive value="100"/></xs:restriction></xs:simpleType>
"#;

fn assembled(body: &str) -> Assembly {
    let text = format!("<xs:schema xmlns:xs=\"{XSD_NAMESPACE}\">{body}</xs:schema>");
    let documents = load(&text, "/s/root.xsd", &mut NoLoader);
    assert!(documents.diagnostics.is_empty(), "{:?}", documents.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    let assembly = assemble(&documents);
    assert!(assembly.diagnostics.is_empty(), "{:?}", assembly.diagnostics.iter().map(|d| d.diagnostic.message()).collect::<Vec<_>>());
    assembly
}

type Found = Vec<(Diagnostic, Option<Declaration>)>;

fn in_order(mut found: Found) -> Found {
    found.sort_by_key(|(d, _)| (d.span.start, d.span.end));
    found
}

fn from_the_tree(assembly: &Assembly, xml: &str) -> Found {
    let parsed = parse(xml);
    let (diagnostics, declarations) = validate_against_schema_linked(&parsed.syntax(), &assembly.schema);
    in_order(diagnostics.into_iter().zip(declarations).collect())
}

/// Validate `xml` given in the pieces that `sizes` (repeated) cut it into.
fn streamed(assembly: &Assembly, xml: &str, sizes: &[usize], limits: StreamLimits) -> Result<Streamed, StreamStop> {
    let head = parse(xml);
    let mut stream = XsdStream::new(&assembly.schema, &head.syntax(), limits);
    let mut at = 0;
    let mut sizes = sizes.iter().copied().cycle();
    while at < xml.len() {
        let mut end = at.saturating_add(sizes.next().unwrap_or(1).max(1)).min(xml.len());
        while !xml.is_char_boundary(end) {
            end += 1;
        }
        stream.push(&xml[at..end])?;
        at = end;
    }
    Ok(stream.finish())
}

fn all_of(streamed: Streamed) -> Found {
    let found = streamed.found;
    let mut all: Found = found.diagnostics.into_iter().zip(found.declarations).collect();
    all.extend(found.notes);
    in_order(all)
}

fn assert_same(assembly: &Assembly, xml: &str, sizes: &[usize]) {
    let tree = from_the_tree(assembly, xml);
    let stream = streamed(assembly, xml, sizes, StreamLimits::default()).expect("nothing is too long");
    assert!(stream.is_well_formed(), "{xml:?}: {:?}", stream.well_formedness);
    assert_eq!(stream.found.errors, tree.len(), "{xml:?}");
    assert_eq!(all_of(stream), tree, "{xml:?} in {sizes:?}");
}

#[test]
fn documents_with_every_kind_of_problem_give_the_same_problems() {
    let assembly = assembled(SCHEMA);
    let xsi = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    for xml in [
        "<root/>".to_owned(),
        "<root version=\"2\"><item key=\"1\"><name>a</name><qty>x</qty></item><ref to=\"2\"/></root>".to_owned(),
        "<root><item key=\"1\" id=\"a\"><name>n</name></item><item key=\"1\" id=\"a\" link=\"zz\"><name>n</name></item></root>".to_owned(),
        "<root><ref to=\"9\"/><ref to=\"1\" idref=\"x y x\"/><item key=\"1\"><item key=\"9\"/></item><item key=\"9\"/></root>".to_owned(),
        "<root><group>text <item key=\"1\" id=\"x\"><name>n</name></item> more &amp; &#65; <![CDATA[<c>]]></group></root>".to_owned(),
        format!("<root {xsi}><note xsi:nil=\"true\"/><note xsi:nil=\"true\">x</note><money xsi:type=\"Big\">7</money><money/><money xsi:type=\"nope\">1</money></root>"),
        "<root>\r\n  <item\r\n     key=\"1\"\r\n     kind=\"a b\">\r\n    <name> a\r\n b </name>\r\n    <item/>\r\n    <name/>\r\n  </item>\r\n  <unknown><item/></unknown>\r\n</root>".to_owned(),
        "<root><item><name>n</name></item><item><name>n</name></item><item key=\"1\"/><item key=\"1\"/></root>".to_owned(),
        // Unknown root, an entity reference in text, comments and processing instructions inside values.
        "<nothing><a/></nothing>".to_owned(),
        "<!DOCTYPE other [<!ENTITY e 'v'>]><other>&e; <!-- c --> x<?pi y?></other>".to_owned(),
    ] {
        for size in [1, 3, 17, 1 << 20] {
            assert_same(&assembly, &xml, &[size]);
        }
    }
}

#[test]
fn a_document_that_is_not_well_formed_is_not_validated() {
    let assembly = assembled(SCHEMA);
    for xml in ["<root><item key=\"1\"></root>", "<root/><root/>", "<root><item key=1/></root>", "<root>&nope;</root>", "<root", ""] {
        for size in [1, 5, 1000] {
            let stream = streamed(&assembly, xml, &[size], StreamLimits::default()).expect("short");
            assert!(!stream.is_well_formed(), "{xml:?}");
            assert_eq!((stream.found.problems, stream.found.errors), (0, 0), "{xml:?}");
        }
    }
}

/// Elements past the depth a syntax tree nests are validated here, and are said not to be checked by the tree.
#[test]
fn deeply_nested_elements() {
    let assembly = assembled(
        "<xs:element name=\"n\" type=\"N\"/><xs:complexType name=\"N\"><xs:sequence><xs:element name=\"n\" type=\"N\" minOccurs=\"0\"/>\
         <xs:element name=\"v\" type=\"xs:int\" minOccurs=\"0\"/></xs:sequence></xs:complexType>",
    );
    let deep = 1500;
    let xml = format!("{}<v>x</v>{}", "<n>".repeat(deep), "</n>".repeat(deep));
    let stream = streamed(&assembly, &xml, &[100], StreamLimits::default()).expect("short");
    assert!(stream.is_well_formed());
    let codes: Vec<_> = all_of(stream).iter().map(|(d, _)| d.code.key()).collect();
    assert_eq!(codes, ["cvc.invalid-value"], "the wrong value deep down is found");
    let tree: Vec<_> = from_the_tree(&assembly, &xml).iter().map(|(d, _)| d.code.key()).collect();
    assert_eq!(tree, ["cvc.not-checked"], "the tree does not see it, and says that it does not");
    // Nesting that a document does not exceed is checked by both.
    let shallow = format!("{}<v>x</v>{}", "<n>".repeat(1000), "</n>".repeat(1000));
    assert_same(&assembly, &shallow, &[100]);
}

#[test]
fn what_is_not_kept_is_said_and_never_reported_as_a_problem_that_may_not_be_one() {
    let assembly = assembled(SCHEMA);
    let mut xml = String::from("<root>");
    for i in 0..2000 {
        xml.push_str(&format!("<item key=\"k{i}\" id=\"i{i}\"/>"));
    }
    xml.push_str("<ref to=\"k1999\" idref=\"i1999\"/></root>");
    let small = StreamLimits { xsd: XsdLimits { tables: 4096, ..XsdLimits::default() }, ..StreamLimits::default() };
    let stream = streamed(&assembly, &xml, &[4096], small).expect("short");
    assert!(stream.is_well_formed());
    let all = all_of(stream);
    assert_eq!(all.len(), 1, "{:?}", all.iter().map(|(d, _)| d.message()).collect::<Vec<_>>());
    assert_eq!(all[0].0.code.key(), "cvc.not-checked");
    // With room for them the document is valid.
    assert!(all_of(streamed(&assembly, &xml, &[4096], StreamLimits::default()).expect("short")).is_empty());
}

#[test]
fn the_problems_listed_are_the_first_ones_and_all_are_counted() {
    let assembly = assembled(SCHEMA);
    let mut xml = String::from("<root>");
    for _ in 0..100 {
        xml.push_str("<item key=\"1\"><qty>x</qty></item>\n");
    }
    xml.push_str("<ref to=\"2\"/></root>");
    let tree = from_the_tree(&assembly, &xml);
    let few = StreamLimits { xsd: XsdLimits { problems: 7, ..XsdLimits::default() }, ..StreamLimits::default() };
    let stream = streamed(&assembly, &xml, &[64], few).expect("short");
    assert_eq!(stream.found.errors, tree.len());
    assert_eq!(all_of(stream), tree[..7].to_vec());
}

#[test]
fn a_value_too_long_to_keep_is_said() {
    let assembly = assembled(SCHEMA);
    let xml = format!("<root><item key=\"1\"><name>{}</name></item></root>", "long line\n".repeat(400));
    let short = StreamLimits { xsd: XsdLimits { text: 1000, ..XsdLimits::default() }, ..StreamLimits::default() };
    let all = all_of(streamed(&assembly, &xml, &[64], short).expect("cut at the line ends"));
    assert_eq!(all.iter().map(|(d, _)| d.code.key()).collect::<Vec<_>>(), ["cvc.not-checked"]);
}

#[test]
fn reading_stops_at_what_is_too_long_or_too_deep() {
    let assembly = assembled(SCHEMA);
    let comment = format!("<root><!-- {} --></root>", "x".repeat(10_000));
    let limits = StreamLimits { construct: 1000, ..StreamLimits::default() };
    assert!(matches!(streamed(&assembly, &comment, &[100], limits), Err(StreamStop::TooLong(_))));
    let deep = format!("<root>{}", "<item>".repeat(1000));
    let limits = StreamLimits { depth: 500, ..StreamLimits::default() };
    assert_eq!(streamed(&assembly, &deep, &[100], limits).err(), Some(StreamStop::TooDeep(500)));
}

/// Elements of the generated documents: valid and invalid ones alike (two attributes of a name make some not well-formed).
fn element() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(vec![
        "<name>n</name>",
        "<name>m</name>",
        "<qty>1</qty>",
        "<qty>x</qty>",
        "<qty/>",
        "text",
        " ",
        "&amp;",
        "&#48;",
        "<![CDATA[7]]>",
        "<!-- c -->",
        "<?p x?>",
        "<money>5</money>",
        "<money>-1</money>",
        "<note/>",
        "<name> m\r\n n </name>",
    ])
    .prop_map(str::to_owned);
    leaf.prop_recursive(4, 40, 6, |inner| {
        let name = prop::sample::select(vec!["item", "item", "item", "group", "ref", "money", "note", "name", "nope"]);
        (name, prop::sample::subsequence(attribute_list(), 0..3), prop::collection::vec(inner, 0..5)).prop_map(|(name, attributes, children)| {
            let attributes: String = attributes.concat();
            if children.is_empty() { format!("<{name}{attributes}/>") } else { format!("<{name}{attributes}>{}</{name}>", children.concat()) }
        })
    })
}

/// A child of the root that the schema allows, with anything inside: what follows a wrong element is not checked, so the elements
/// right under the root are mostly ones it may have.
fn top() -> impl Strategy<Value = String> {
    let name = prop::sample::select(vec!["item", "item", "item", "group", "ref", "money", "note"]);
    (name, prop::sample::subsequence(attribute_list(), 0..3), prop::collection::vec(element(), 0..4)).prop_map(|(name, attributes, children)| {
        let attributes: String = attributes.concat();
        format!("<{name}{attributes}>{}</{name}>", children.concat())
    })
}

fn attribute_list() -> Vec<&'static str> {
    vec![
        " key=\"1\"",
        " key=\"2\"",
        " key=\"3\"",
        " id=\"a\"",
        " id=\"b\"",
        " link=\"a\"",
        " link=\"zz\"",
        " to=\"1\"",
        " to=\"2\"",
        " to=\"7\"",
        " idref=\"a b\"",
        " kind=\"q\"",
        " kind=\"q q\"",
        " bad=\"1\"",
        " version=\"1\"",
        " version=\"9\"",
        " xsi:nil=\"true\"",
        " xsi:type=\"Big\"",
        " xsi:type=\"Item\"",
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]
    #[test]
    fn generated_documents_give_the_same_problems(
        body in prop::collection::vec(top(), 0..8),
        sizes in prop::collection::vec(1usize..80, 1..5),
    ) {
        let assembly = assembled(SCHEMA);
        let xml = format!("<root xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">{}</root>", body.concat());
        if parse(&xml).diagnostics().is_empty() {
            assert_same(&assembly, &xml, &sizes);
        } else {
            let stream = streamed(&assembly, &xml, &sizes, StreamLimits::default()).expect("short");
            prop_assert!(!stream.is_well_formed());
            prop_assert_eq!(stream.found.problems, 0);
        }
    }
}
