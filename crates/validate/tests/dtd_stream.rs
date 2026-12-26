//! A document read in pieces is checked against its DTD as its syntax tree is: the same problems, at the same places, with the same
//! declarations.

use proptest::prelude::*;
use xmlcraft_dtd::{DtdDiagnostic, LoadRequest, Loaded, NoLoader, SubsetLoader};
use xmlcraft_syntax::{Severity, parse};
use xmlcraft_validate::{Declaration, DtdStream, Limits, StreamDtd, StreamLimits, StreamStop, StreamedDtd, XsdLimits, check};

/// Element content, mixed content, empty and any; every attribute type and default; entities that bring elements, text, further
/// entities and nothing that can be read; namespaces declared by defaults and by values that are normalised.
const DTD: &str = r#"<!DOCTYPE r [
<!ELEMENT r (a | b | m | e | x | n)*>
<!ELEMENT a (b?, m*)>
<!ELEMENT b EMPTY>
<!ELEMENT m (#PCDATA | b | e)*>
<!ELEMENT e ANY>
<!ELEMENT n (#PCDATA)>
<!ATTLIST a id ID #IMPLIED ref IDREF #IMPLIED refs IDREFS #IMPLIED kind (p|q) "p" v CDATA #FIXED "1">
<!ATTLIST b need NMTOKEN #REQUIRED pic ENTITY #IMPLIED>
<!ATTLIST n xmlns:s NMTOKEN #IMPLIED xmlns:t CDATA #IMPLIED s:k CDATA #IMPLIED t:k CDATA #IMPLIED>
<!NOTATION png SYSTEM "png">
<!ENTITY pic SYSTEM "p.png" NDATA png>
<!ENTITY t "text">
<!ENTITY el "<b need='1'/>">
<!ENTITY two "&el;&t;">
<!ENTITY bad "<a>">
<!ENTITY loop "&loop;">
<!ENTITY ext SYSTEM "ext.ent">
<!ENTITY u "urn:u">
]>
"#;

type Listed = Vec<(usize, usize, usize, &'static str, String, Option<Declaration>)>;

#[derive(Debug, PartialEq)]
struct Outcome {
    well_formedness: Listed,
    validity: Listed,
}

fn listed(problems: &[DtdDiagnostic], declarations: &[Option<Declaration>]) -> Listed {
    let declarations = declarations.iter().cloned().chain(std::iter::repeat(None));
    let mut out: Listed = problems
        .iter()
        .zip(declarations)
        .map(|(p, declared)| (p.source, p.diagnostic.span.start, p.diagnostic.span.end, p.diagnostic.code.key(), p.diagnostic.message(), declared))
        .collect();
    out.sort_by(|a, b| (a.0, a.1, a.2, a.3, &a.4).cmp(&(b.0, b.1, b.2, b.3, &b.4)));
    out
}

fn from_the_tree(xml: &str) -> Outcome {
    let parsed = parse(xml);
    let found = check(&parsed.syntax(), xml, parsed.diagnostics(), "", &mut NoLoader);
    Outcome { well_formedness: listed(&found.well_formedness, &[]), validity: listed(&found.validity, &found.declarations) }
}

/// Check `xml` given in the pieces that `sizes` (repeated) cut it into.
fn streamed(xml: &str, sizes: &[usize], limits: StreamLimits) -> Result<StreamedDtd, StreamStop> {
    let head = parse(xml);
    let dtd = StreamDtd::read(&head.syntax(), xml, "", &mut NoLoader).expect("a DOCTYPE");
    let mut loader = NoLoader;
    let mut stream = DtdStream::new(&dtd, &head.syntax(), "", &mut loader, limits, &Limits::default());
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

fn outcome(found: &StreamedDtd) -> Outcome {
    Outcome {
        well_formedness: listed(&found.problems.well_formedness, &[]),
        validity: listed(&found.problems.validity, &found.problems.declarations),
    }
}

fn assert_same(xml: &str, sizes: &[usize]) {
    let tree = from_the_tree(xml);
    let stream = streamed(xml, sizes, StreamLimits::default()).expect("nothing is too long");
    assert_eq!(outcome(&stream), tree, "{xml:?} in {sizes:?}");
    assert_eq!(stream.found, tree.validity.len(), "{xml:?}");
}

#[test]
fn documents_with_every_kind_of_problem_give_the_same_problems() {
    for body in [
        "<r/>",
        "<r><a><b need='1'/><m>one &t; &#32; <b need='x y'/><![CDATA[2]]></m></a></r>",
        "<r><a id='i' ref='j' refs='i k' v='2' kind='z'/><a id='i'/><a ref='later'/><a id='later'/></r>",
        "<r><b/><b need='1' pic='pic'/><b need='1' pic='nope' extra='1'>x</b><nope/><a>text<b need='2'/><b need='3'/></a></r>",
        "<r>&el;<a>&el;</a><m>&two;</m><b need='1'>&t;</b><e>&el;&two;&ext;</e></r>",
        "<r><m>&nope;</m></r>",
        "<r><m>&bad;</m></r>",
        "<r><m>&loop;</m></r>",
        "<r><a id='&loop;'/></r>",
        "<r><a id='&ext;'/></r>",
        "<r><n xmlns:s=' urn:u ' xmlns:t='urn:u' s:k='1' t:k='2'/></r>",
        "<r><n xmlns:s='&u;' xmlns:t='urn:u' s:k='1' t:k='2'/></r>",
        "<r>\r\n  <a\r\n     ref='nothing'>\r\n  </a>\r\n  <!-- c --><?pi x?>\r\n  &#x20;\r\n  <a><!-- c --></a>\r\n  <b need='1'><!-- c --></b>\r\n</r>",
        "<x><a/></x>",
    ] {
        let xml = format!("{DTD}{body}");
        for size in [1, 3, 17, 1 << 20] {
            assert_same(&xml, &[size]);
        }
    }
    // A document that says it is standalone, with an external subset that cannot be read.
    let xml = "<?xml version=\"1.0\" standalone=\"yes\"?><!DOCTYPE r SYSTEM \"r.dtd\" [<!ELEMENT r ANY>]><r>&who;<s/></r>";
    for size in [1, 7, 1 << 20] {
        assert_same(xml, &[size]);
    }
}

/// Gives one external entity, whatever is asked for.
struct Part(&'static str);

impl SubsetLoader for Part {
    fn load(&mut self, _: &LoadRequest<'_>) -> Result<Loaded, String> {
        Ok(Loaded { text: self.0.to_owned(), location: "mem:part.ent".to_owned() })
    }
}

#[test]
fn an_external_entity_is_validated_in_a_document_read_in_pieces_too() {
    let xml = "<!DOCTYPE r [<!ENTITY part SYSTEM 'part.ent'><!ELEMENT r (a)><!ELEMENT a EMPTY><!ELEMENT c EMPTY>]><r>&part;</r>";
    let head = parse(xml);
    let dtd = StreamDtd::read(&head.syntax(), xml, "", &mut Part("<c/>")).expect("a DOCTYPE");
    let mut loader = Part("<c/>");
    let mut stream = DtdStream::new(&dtd, &head.syntax(), "", &mut loader, StreamLimits::default(), &Limits::default());
    for c in xml.chars() {
        stream.push(c.encode_utf8(&mut [0; 4])).expect("goes on");
    }
    let found = stream.finish().problems;
    let tree = check(&head.syntax(), xml, head.diagnostics(), "", &mut Part("<c/>"));
    assert_eq!(listed(&found.validity, &found.declarations), listed(&tree.validity, &tree.declarations));
    let messages: Vec<String> = found.validity.iter().map(|p| p.diagnostic.message()).collect();
    assert!(messages.iter().any(|m| m.ends_with("(in the entity 'part').")), "{messages:?}");
}

#[test]
fn a_document_that_is_not_well_formed_is_not_validated() {
    for body in ["<r><a></r>", "<r/><r/>", "<r><a id=i/></r>", "<r><a>", "<r><m>&nope;</m><b></r>"] {
        for size in [1, 5, 1000] {
            let found = streamed(&format!("{DTD}{body}"), &[size], StreamLimits::default()).expect("short");
            assert!(found.problems.well_formedness.iter().any(|d| d.diagnostic.severity() == Severity::Error), "{body}");
            assert_eq!((found.problems.validity.len(), found.errors), (0, 0), "{body}");
        }
    }
}

#[test]
fn the_problems_listed_are_the_first_ones_and_all_are_counted() {
    let xml = format!("{DTD}<r>{}</r>", "<b need='a b'/>\n".repeat(100));
    let tree = from_the_tree(&xml);
    let few = StreamLimits { xsd: XsdLimits { problems: 7, ..XsdLimits::default() }, ..StreamLimits::default() };
    let found = streamed(&xml, &[64], few).expect("short");
    assert_eq!((found.found, found.errors), (tree.validity.len(), tree.validity.len()));
    assert_eq!(outcome(&found).validity, tree.validity[..7].to_vec());
}

#[test]
fn what_is_not_kept_is_said() {
    let mut xml = format!("{DTD}<r>");
    for i in 0..500 {
        xml.push_str(&format!("<a id='i{i}'/>"));
    }
    xml.push_str("<a ref='i499'/></r>");
    let small = StreamLimits { xsd: XsdLimits { tables: 2048, ..XsdLimits::default() }, ..StreamLimits::default() };
    let found = streamed(&xml, &[4096], small).expect("short");
    let codes: Vec<_> = found.problems.validity.iter().map(|d| d.diagnostic.code.key()).collect();
    assert_eq!(codes, ["dtd.limit"], "said once, and no reference is called unknown");
    assert_eq!(found.errors, 1);
    assert!(streamed(&xml, &[4096], StreamLimits::default()).expect("short").problems.validity.is_empty());
}

/// Elements past the depth a syntax tree nests are validated here, and are said not to be checked by the tree.
#[test]
fn deeply_nested_elements() {
    let dtd = "<!DOCTYPE n [<!ELEMENT n (n?)>]>";
    let nest = |depth: usize, inner: &str| format!("{dtd}{}{inner}{}", "<n>".repeat(depth), "</n>".repeat(depth));
    let xml = nest(1500, "<n/><n/>");
    let found = streamed(&xml, &[100], StreamLimits::default()).expect("short");
    let codes: Vec<_> = found.problems.validity.iter().map(|d| d.diagnostic.code.key()).collect();
    assert_eq!(codes, ["vc.child-not-allowed"], "the mistake deep down is found");
    let tree: Vec<_> = from_the_tree(&xml).validity.iter().map(|d| d.3).collect();
    assert_eq!(tree, ["dtd.limit"], "the tree does not see it, and says that it does not");
    // Nesting that a document does not exceed is checked by both.
    assert_same(&nest(1000, "<n/><n/>"), &[100]);
}

fn node() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(vec![
        "<b need='1'/>",
        "<b/>",
        "<b need='a b'/>",
        "<b need='1' pic='pic'/>",
        "text",
        " ",
        "\r\n",
        "&t;",
        "&el;",
        "&two;",
        "&ext;",
        "&amp;",
        "&#32;",
        "&#65;",
        "<![CDATA[ ]]>",
        "<!-- c -->",
        "<?p x?>",
        "<a id='i'/>",
        "<a id='j' ref='i'/>",
        "<a ref='z' refs='i j'/>",
    ])
    .prop_map(str::to_owned);
    leaf.prop_recursive(4, 40, 6, |inner| {
        let name = prop::sample::select(vec!["a", "a", "m", "m", "e", "b", "n", "nope"]);
        let attributes = prop::sample::select(vec!["", "", " id='k'", " ref='k'", " kind='z'", " v='1'", " other='&t;'"]);
        (name, attributes, prop::collection::vec(inner, 0..5)).prop_map(|(name, attributes, children)| {
            if children.is_empty() { format!("<{name}{attributes}/>") } else { format!("<{name}{attributes}>{}</{name}>", children.concat()) }
        })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]
    #[test]
    fn generated_documents_give_the_same_problems(
        body in prop::collection::vec(node(), 0..8),
        sizes in prop::collection::vec(1usize..80, 1..5),
    ) {
        assert_same(&format!("{DTD}<r>{}</r>", body.concat()), &sizes);
    }
}
