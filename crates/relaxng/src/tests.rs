//! Tests of the crate as a whole: compiling schemas and validating documents against them. (The specification test suite of James
//! Clark is run by `cargo xtask conformance relaxng`.)

use std::collections::HashMap;

use xmlcraft_syntax::parse;

use super::*;

/// Documents by name, relative to one another like files.
struct Files(HashMap<&'static str, &'static str>);

impl Loader for Files {
    fn load(&mut self, href: &str, base: &str) -> Result<Loaded, String> {
        let location = xmlcraft_resolve::join(base, href);
        self.0.get(location.as_str()).map(|text| Loaded { text: (*text).to_owned(), location }).ok_or_else(|| "no such file".to_owned())
    }
}

fn compiled(text: &str, syntax: Syntax) -> Schema {
    let out = compile(text, "main", syntax, &mut NoLoader);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    out.schema.expect("a correct schema")
}

fn rng(body: &str) -> String {
    format!(
        r#"<element name="book" xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://www.w3.org/2001/XMLSchema-datatypes">{body}</element>"#
    )
}

/// The problems of `document`, each as "text of its place: message".
fn problems(schema: &Schema, document: &str) -> Vec<String> {
    let parsed = parse(document);
    assert!(parsed.diagnostics().is_empty(), "{:?}", parsed.diagnostics());
    schema.validate(&parsed.syntax()).into_iter().map(|p| format!("{}: {}", document.get(p.span).unwrap_or_default(), p.message)).collect()
}

fn errors(text: &str) -> Vec<String> {
    let out = compile(text, "main", Syntax::Xml, &mut NoLoader);
    assert!(out.schema.is_none());
    out.errors.into_iter().map(|e| e.message).collect()
}

const BOOK: &str = r#"<attribute name="isbn"><data type="token"><param name="pattern">[0-9]{3}-[0-9]</param></data></attribute>
  <optional><attribute name="lang"><choice><value>en</value><value>de</value></choice></attribute></optional>
  <element name="title"><text/></element>
  <oneOrMore><element name="author"><text/></element></oneOrMore>
  <optional><element name="year"><data type="gYear"/></element></optional>"#;

#[test]
fn a_document_that_matches_has_no_problems() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let ok = "<book isbn=\"123-4\" lang=\"de\">\n  <!-- note -->\n  <title>T</title><author>A</author><author>B</author><year>2001</year>\n</book>";
    assert_eq!(problems(&schema, ok), Vec::<String>::new());
    assert_eq!(problems(&schema, "<book isbn=\"123-4\"><title/><author/></book>"), Vec::<String>::new());
}

#[test]
fn problems_say_what_was_expected_and_where() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book lang="fr" extra="1"><title>T</title><year>x</year></book>"#);
    assert_eq!(
        found,
        [
            r#"book: <book> lacks the required attribute 'isbn'"#,
            r#"lang="fr": the value 'fr' of the attribute 'lang' is not valid; expected 'en' or 'de'"#,
            r#"extra="1": the attribute 'extra' is not allowed on <book>; allowed: 'isbn'"#,
            "year: <year> is not allowed here yet: <book> expects <author> first",
            "x: the text 'x' is not valid in <year>; expected a value of type gYear ('x' is not a valid gYear)",
        ],
        "{found:#?}"
    );
}

#[test]
fn what_is_missing_at_the_end_is_named() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4"><title>T</title></book>"#);
    assert_eq!(found, ["</book>: <book> is not complete; expected <author>"]);
    let found = problems(&schema, r#"<book isbn="123-4"/>"#);
    assert_eq!(found, ["book: <book> is not complete; expected <title>"]);
}

#[test]
fn an_unknown_element_is_skipped_and_the_rest_is_checked() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4"><title/><nope><deeper/></nope><author/></book>"#);
    assert_eq!(found, ["nope: <nope> is not allowed here; expected <author>"]);
    let found = problems(&schema, r#"<novel/>"#);
    assert_eq!(found, ["novel: the root element <novel> is not allowed; expected <book>"]);
}

#[test]
fn text_where_no_text_is_allowed_is_said() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let found = problems(&schema, r#"<book isbn="123-4">oops<title/><author/></book>"#);
    assert_eq!(found, ["oops: text is not allowed in <book> here; expected <title>"]);
}

#[test]
fn namespaces_are_part_of_names() {
    let schema = compiled(
        r#"<element name="a" ns="urn:x" xmlns="http://relaxng.org/ns/structure/1.0"><element name="b"><empty/></element></element>"#,
        Syntax::Xml,
    );
    assert!(problems(&schema, r#"<p:a xmlns:p="urn:x"><p:b/></p:a>"#).is_empty());
    let found = problems(&schema, r#"<a xmlns="urn:x"><b xmlns=""/></a>"#);
    assert_eq!(found.first().map(String::as_str), Some("b: <b> is not allowed here; expected <b> (namespace urn:x)"), "{found:?}");
}

#[test]
fn ids_are_checked() {
    let schema = compiled(
        r#"<element name="r" xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://relaxng.org/ns/compatibility/datatypes/1.0">
          <zeroOrMore><element name="e">
            <optional><attribute name="id"><data type="ID"/></attribute></optional>
            <optional><attribute name="to"><data type="IDREFS"/></attribute></optional>
          </element></zeroOrMore></element>"#,
        Syntax::Xml,
    );
    let found = problems(&schema, r#"<r><e id="a"/><e id="b" to="a c"/><e id="a"/></r>"#);
    assert_eq!(found, [r#"to="a c": no element has the ID 'c' that this refers to"#, r#"id="a": the ID 'a' is used on more than one element"#]);
}

#[test]
fn external_references_includes_and_overrides() {
    let grammar = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0">
      <start><element name="r"><ref name="content"/></element></start>
      <define name="content"><element name="old"><empty/></element></define>
    </grammar>"#;
    let part = r#"<element name="x" xmlns="http://relaxng.org/ns/structure/1.0"><empty/></element>"#;
    let main = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0" ns="urn:n">
      <include href="sub/base.rng">
        <define name="content"><element name="new"><externalRef href="sub/part.rng"/></element></define>
      </include>
    </grammar>"#;
    let mut files = Files(HashMap::from([("dir/sub/base.rng", grammar), ("dir/sub/part.rng", part)]));
    let out = compile(main, "dir/main.rng", Syntax::Xml, &mut files);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    let mut read = out.read.clone();
    read.sort();
    assert_eq!(read, ["dir/sub/base.rng", "dir/sub/part.rng"]);
    let schema = out.schema.expect("a schema");
    // The `ns` of the including grammar reaches what it includes.
    assert!(problems(&schema, r#"<r xmlns="urn:n"><new><x/></new></r>"#).is_empty());
    assert!(!problems(&schema, r#"<r xmlns="urn:n"><old/></r>"#).is_empty());
}

#[test]
fn a_schema_that_includes_itself_is_refused() {
    let looping = r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><include href="a.rng"/></grammar>"#;
    let mut files = Files(HashMap::from([("a.rng", looping)]));
    let out = compile(looping, "a.rng", Syntax::Xml, &mut files);
    assert!(out.schema.is_none());
    assert!(out.errors.iter().any(|e| e.message.contains("includes itself")), "{:?}", out.errors);
}

#[test]
fn the_restrictions_are_checked() {
    let grammar = |body: &str| {
        format!(
            r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0" datatypeLibrary="http://www.w3.org/2001/XMLSchema-datatypes">{body}</grammar>"#
        )
    };
    // Recursion without an element.
    let found = errors(&grammar(
        r#"<start><ref name="a"/></start><define name="a"><group><ref name="a"/><element name="e"><empty/></element></group></define>"#,
    ));
    assert!(found.iter().any(|m| m.contains("refers to itself")), "{found:?}");
    // Two combines of different kinds.
    let found = errors(&grammar(
        r#"<start><element name="e"><empty/></element></start><define name="a" combine="choice"><empty/></define><define name="a" combine="interleave"><empty/></define>"#,
    ));
    assert!(!found.is_empty());
    for body in [
        r#"<attribute name="a"><attribute name="b"/></attribute>"#,
        r#"<oneOrMore><group><attribute name="a"/><element name="b"><empty/></element></group></oneOrMore>"#,
        r#"<list><element name="b"><empty/></element></list>"#,
        r#"<data type="int"/><element name="b"><empty/></element>"#,
        r#"<attribute name="a"/><attribute name="a"/>"#,
        r#"<attribute><anyName/></attribute>"#,
        r#"<interleave><element name="b"><empty/></element><element name="b"><empty/></element></interleave>"#,
        r#"<interleave><text/><text/></interleave>"#,
    ] {
        let found = errors(&rng(body));
        assert!(!found.is_empty(), "{body} is correct?");
    }
    let found = errors(
        r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><optional><element name="a"><empty/></element></optional></start></grammar>"#,
    );
    assert!(!found.is_empty());
}

#[test]
fn a_schema_with_mistakes_says_where() {
    let out = compile("<element xmlns=\"http://relaxng.org/ns/structure/1.0\" name=\"a\"><bogus/></element>", "s.rng", Syntax::Xml, &mut NoLoader);
    let first = out.errors.first().expect("an error");
    assert_eq!((first.location.as_str(), first.message.as_str()), ("s.rng", "'bogus' is not a RELAX NG element"));
    assert!(first.span.start > 0);
    let out = compile("<element", "s.rng", Syntax::Xml, &mut NoLoader);
    assert!(out.errors.iter().any(|e| e.message.contains("not well-formed")), "{:?}", out.errors);
    let out = compile("<a/>", "s.rng", Syntax::Xml, &mut NoLoader);
    assert!(out.errors.iter().any(|e| e.message.contains("not a RELAX NG schema")), "{:?}", out.errors);
}

#[test]
fn hostile_schemas_are_refused_not_followed() {
    // A long chain of references, each inside the next.
    let mut body =
        String::from(r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><element name="r"><ref name="d0"/></element></start>"#);
    for n in 0..5000 {
        body.push_str(&format!(r#"<define name="d{n}"><ref name="d{}"/></define>"#, n + 1));
    }
    body.push_str(r#"<define name="d5000"><empty/></define></grammar>"#);
    assert!(!errors(&body).is_empty());
    // Elements nested far too deeply.
    let deep = format!(
        "<element name=\"r\" xmlns=\"http://relaxng.org/ns/structure/1.0\">{}<empty/>{}</element>",
        "<group>".repeat(5000),
        "</group>".repeat(5000)
    );
    assert!(!errors(&deep).is_empty());
    // Definitions that double what they expand to: each is expanded once.
    let mut body =
        String::from(r#"<grammar xmlns="http://relaxng.org/ns/structure/1.0"><start><element name="r"><ref name="d0"/></element></start>"#);
    for n in 0..60 {
        body.push_str(&format!(r#"<define name="d{n}"><ref name="d{m}"/><ref name="d{m}"/></define>"#, m = n + 1));
    }
    body.push_str(r#"<define name="d60"><element name="e"><empty/></element></define></grammar>"#);
    let schema = compiled(&body, Syntax::Xml);
    assert!(!problems(&schema, "<r><e/></r>").is_empty());
}

#[test]
fn many_interleaved_alternatives_and_a_long_document_stay_bounded() {
    let mut body = String::from("<interleave>");
    for n in 0..12 {
        body.push_str(&format!(r#"<zeroOrMore><element name="e{n}"><empty/></element></zeroOrMore>"#));
    }
    body.push_str("</interleave>");
    let schema = compiled(&rng(&body), Syntax::Xml);
    let mut document = String::from("<book>");
    for n in 0..20_000 {
        document.push_str(&format!("<e{}/>", n % 12));
    }
    document.push_str("</book>");
    assert!(problems(&schema, &document).is_empty());
}

const BOOK_COMPACT: &str = r#"# The same book in the compact syntax.
element book {
  attribute isbn { xsd:token { pattern = "[0-9]{3}-[0-9]" } },
  attribute lang { "en" | "de" }?,
  element title { text },
  element author { text }+,
  element year { xsd:gYear }?
}"#;

#[test]
fn the_compact_syntax_means_what_the_xml_syntax_does() {
    let compact = compiled(BOOK_COMPACT, Syntax::Compact);
    assert_eq!(compact.simple_form(), compiled(&rng(BOOK), Syntax::Xml).simple_form());
    let found = problems(&compact, r#"<book isbn="12"><title/></book>"#);
    assert_eq!(
        found,
        [
            r#"isbn="12": the value '12' of the attribute 'isbn' is not valid; expected a value of type token ('12' does not match the pattern '[0-9]{3}-[0-9]')"#,
            "</book>: <book> is not complete; expected <author>",
        ],
        "{found:#?}"
    );
}

#[test]
fn compact_schemas_include_override_and_inherit_namespaces() {
    let files = [("parts.rnc", "start = element list { item* }\nitem = element item { empty }"), ("any.rnc", "element extra { inherit }")];
    let main = r#"default namespace = "urn:a"
namespace b = "urn:b"
include "parts.rnc" inherit = b {
  item = element item { attribute n { xsd:int }, external "leaf.rnc" }
}"#;
    let mut loader = Files(files.into_iter().chain([("leaf.rnc", "element leaf { empty }")]).collect());
    let out = compile(main, "main.rnc", Syntax::Compact, &mut loader);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    let schema = out.schema.unwrap();
    // `list` comes from the included file, which inherits the namespace of `b`; `item` is written here.
    let ok = r#"<list xmlns="urn:b" xmlns:a="urn:a"><a:item n="1"><a:leaf/></a:item></list>"#;
    assert_eq!(problems(&schema, ok), Vec::<String>::new());
    assert!(!problems(&schema, r#"<list xmlns="urn:a"/>"#).is_empty());
}

#[test]
fn mistakes_in_compact_schemas_say_where() {
    let wrong = |text: &str| {
        let out = compile(text, "main.rnc", Syntax::Compact, &mut NoLoader);
        assert!(out.schema.is_none(), "{text}");
        let first = out.errors.into_iter().next().unwrap();
        (text.get(first.span).unwrap_or_default().to_owned(), first.message)
    };
    assert_eq!(wrong("element a { b:c }"), ("b:c".into(), "the datatypes prefix 'b' is not declared".into()));
    assert_eq!(wrong("element p:a { text }"), ("p:a".into(), "the namespace prefix 'p' is not declared".into()));
    assert_eq!(wrong("element a { text | empty, text }").0, ",");
    assert_eq!(wrong("start = element a { b }"), ("b".into(), "there is no definition of 'b'".into()));
    assert_eq!(wrong("element a { start }").1, "'start' cannot start a pattern");
    // A keyword is a fine name of an element.
    compiled("element element { text }", Syntax::Compact);
    assert_eq!(wrong("element a { text ").1, "expected '}', not the end of the schema");
    assert_eq!(wrong("element a { \"x\n}").1, "the quoted string is not closed on its line");
    assert!(wrong("a [ xmlns = \"x\" ] start = element a { empty }").1.contains("namespace declaration"));
}

#[test]
fn the_syntax_of_a_compact_schema_is_checked_without_reading_what_it_names() {
    assert_eq!(compact_syntax_errors("include \"x.rnc\" { start = external \"y.rnc\" }\nb = element b { c }"), []);
    let found = compact_syntax_errors("element a {\n  b:c\n}");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, "the datatypes prefix 'b' is not declared");
}

#[test]
fn hostile_compact_schemas_are_refused_not_followed() {
    let refused = |text: String| {
        let out = compile(&text, "main.rnc", Syntax::Compact, &mut NoLoader);
        assert!(out.schema.is_none());
        out.errors.first().map(|e| e.message.clone()).unwrap_or_default()
    };
    for (open, close) in [
        ("element a { ", " }"),
        ("(", ")"),
        ("list { ", " }"),
        ("grammar { start = ", " }"),
        ("element (", ") { text }"),
        ("element * - (", ") { text }"),
        ("xsd:string - (", ")"),
    ] {
        let why = refused(format!("{}text{}", open.repeat(20_000), close.repeat(20_000)));
        assert!(!why.is_empty(), "{open}");
    }
    assert!(refused("div { ".repeat(20_000)).contains("deep"));
    assert!(refused(format!("x [ {} ] start = text", "a [ ".repeat(20_000))).contains("deep"));
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2000))]

    /// Pieces of compact syntax put together at random are read or refused, without a panic.
    #[test]
    fn any_compact_text_is_read_or_refused(pieces in proptest::collection::vec(proptest::sample::select(&[
        "element", "attribute", "start", "include", "external", "grammar", "div", "namespace", "default", "datatypes", "inherit",
        "parent", "list", "mixed", "empty", "text", "string", "xsd:", "a", "p:", "{", "}", "(", ")", "[", "]", "=", "|=", "&=", "|",
        "&", ",", "*", "+", "?", "-", "~", ">>", "\"", "'", "\"\"\"", "##", "#", "\\", "\\x{", "41}", " ", "\n", "\r", "é", ":",
    ][..]), 0..48)) {
        let text = pieces.concat();
        let out = compile(&text, "main.rnc", Syntax::Compact, &mut NoLoader);
        // A schema, or the reasons why not: never neither, never both.
        proptest::prop_assert!(out.schema.is_some() == out.errors.is_empty());
        for e in out.errors {
            proptest::prop_assert!(e.span.start <= e.span.end && e.span.end <= text.len() && text.is_char_boundary(e.span.start));
        }
    }
}

#[test]
fn a_recursive_schema_does_not_double_its_alternatives_with_every_level() {
    // A binary tree: after each start tag either of the two `a?` may be the one that was met.
    let tree = compiled("start = a\na = element a { a?, a? }", Syntax::Compact);
    let nested = |levels: usize| format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels));
    assert_eq!(problems(&tree, &nested(200)), Vec::<String>::new());
    // The same where the two elements differ in what may follow.
    let two = compiled("start = a\na = element a { a?, element b { empty }? } | element a { a?, element c { empty }? }", Syntax::Compact);
    assert_eq!(problems(&two, &nested(200)), Vec::<String>::new());
    assert_eq!(problems(&two, "<a><a><c/></a><b/></a>"), Vec::<String>::new());
    assert!(!problems(&two, "<a><b/><c/></a>").is_empty());
}

#[test]
fn documents_up_to_and_past_the_nesting_limit_fit_a_small_stack() {
    // 1 MiB is what the main thread of a program has on Windows.
    let run = || {
        for schema in
            ["start = a\na = element a { a?, a? }", "start = a\na = element a { a?, element b { empty }? } | element a { a?, element c { empty }? }"]
        {
            let schema = compiled(schema, Syntax::Compact);
            for levels in [450, 1000, 1020] {
                let found = problems(&schema, &format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels)));
                // Past the limit the document is not reported valid.
                assert!(levels < 500 || found.is_empty() || found.iter().any(|p| p.contains("too complex")), "{found:?}");
            }
        }
    };
    std::thread::Builder::new().stack_size(1 << 20).spawn(run).expect("a thread").join().expect("no panic");
}

#[test]
fn a_problem_of_a_schema_never_cuts_a_character_in_two() {
    // Found by the fuzzer: a noncharacter, which is no token; its place was one byte long.
    for text in ["\u{fdd0}", "a = element a { \u{fdd0}", "start = element a { \"\u{65e5}\u{672c}", "\u{65e5}\u{672c} = ??? \u{1f600}"] {
        let out = compile(text, "main", Syntax::Compact, &mut NoLoader);
        assert!(!out.errors.is_empty(), "{text:?}");
        for error in out.errors.iter().chain(&compact_syntax_errors(text)) {
            assert!(text.get(error.span.clone()).is_some(), "{text:?}: {error:?}");
        }
    }
}

/// What is allowed where `|` stands in `document` (which is well-formed without it): in the deepest element around it.
fn at(schema: &Schema, document: &str) -> Allowed {
    let offset = document.find('|').expect("a place");
    let text = document.replacen('|', "", 1);
    let parsed = parse(&text);
    let root = parsed.syntax();
    let element = root
        .descendants()
        .filter(|n| n.kind() == xmlcraft_syntax::SyntaxKind::Element)
        .filter(|n| usize::from(n.text_range().start()) < offset && offset < usize::from(n.text_range().end()))
        .last()
        .expect("an element around the place");
    let start = element.children().find(|c| c.kind() == xmlcraft_syntax::SyntaxKind::StartTag).expect("a start tag");
    let spot = if offset < usize::from(start.text_range().end()) { Spot::StartTag(&element) } else { Spot::Content(&element, offset) };
    schema.at(&root, spot).expect("an answer")
}

fn names(allowed: &Allowed) -> Vec<String> {
    allowed
        .elements
        .iter()
        .map(|e| format!("{}{}{}", e.local, if e.mandatory { "!" } else { "" }, if e.blocked { " (blocked)" } else { "" }))
        .collect()
}

#[test]
fn the_elements_that_may_come_next_are_those_the_pattern_takes() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let start = r#"<book isbn="123-4">"#;
    assert_eq!(names(&at(&schema, &format!("{start}|</book>"))), ["title!"]);
    assert_eq!(names(&at(&schema, &format!("{start}<title/>|</book>"))), ["author!"]);
    assert_eq!(names(&at(&schema, &format!("{start}<title/><author/>|</book>"))), ["author", "year"]);
    assert_eq!(names(&at(&schema, &format!("{start}<title/><author/><year>2026</year>|</book>"))), Vec::<String>::new());
    // Between what is there: a second title has no room. (Whether it must come is said of the place, as for a DTD: what follows is
    // looked at only for what would be left without room.)
    assert_eq!(names(&at(&schema, &format!("{start}<title/>|<author/></book>"))), ["author!"]);
    // A year before the author would leave the author no room.
    assert_eq!(names(&at(&schema, &format!("{start}<title/><author/>|<author/></book>"))), ["author", "year (blocked)"]);
    // A mistake before the place is recovered from.
    assert_eq!(names(&at(&schema, &format!("{start}<nonsense/><title/>|</book>"))), ["author!"]);
}

#[test]
fn a_start_tag_is_offered_its_attributes_and_their_values() {
    let schema = compiled(&rng(BOOK), Syntax::Xml);
    let allowed = at(&schema, "<book |><title/><author/></book>");
    let attributes: Vec<(&str, bool, bool, Vec<String>)> =
        allowed.attributes.iter().map(|a| (a.local.as_str(), a.required, a.used, a.values.clone())).collect();
    assert_eq!(attributes, [("isbn", true, false, vec![]), ("lang", false, false, vec!["en".to_owned(), "de".to_owned()])]);
    let allowed = at(&schema, r#"<book lang="en" |><title/><author/></book>"#);
    assert!(allowed.attributes.iter().any(|a| a.local == "lang" && a.used));
    assert!(allowed.attributes.iter().any(|a| a.local == "isbn" && !a.used && a.required));
}

#[test]
fn a_choice_of_attributes_offers_only_what_still_fits() {
    let schema = compiled(
        &rng(r#"<choice><attribute name="url"/><attribute name="file"/></choice><optional><element name="note"><empty/></element></optional>"#),
        Syntax::Xml,
    );
    let offered = |document: &str| at(&schema, document).attributes.iter().map(|a| (a.local.clone(), a.required, a.used)).collect::<Vec<_>>();
    assert_eq!(offered("<book |></book>"), [("url".to_owned(), false, false), ("file".to_owned(), false, false)]);
    assert_eq!(offered(r#"<book url="x" |></book>"#), [("url".to_owned(), false, true)]);
    let empty = at(&schema, r#"<book url="x">|</book>"#);
    assert!(empty.elements.first().is_some_and(|e| e.local == "note" && e.empty));
}

#[test]
fn text_is_offered_the_values_listed_and_references_the_ids_there_are() {
    let body = r#"<oneOrMore><element name="item"><attribute name="id"><data type="ID" datatypeLibrary="http://relaxng.org/ns/compatibility/datatypes/1.0"/></attribute>
        <element name="open"><data type="boolean"/></element></element></oneOrMore>
        <element name="see"><attribute name="ref"><data type="IDREF" datatypeLibrary="http://relaxng.org/ns/compatibility/datatypes/1.0"/></attribute><empty/></element>"#;
    let schema = compiled(&rng(body), Syntax::Xml);
    let document = r#"<book><item id="a1"><open>|</open></item><see ref=""/></book>"#;
    assert_eq!(at(&schema, document).values, ["true", "false"]);
    let document = r#"<book><item id="a1"><open>true</open></item><see ref="" |/><item id="b2"><open>true</open></item></book>"#;
    let allowed = at(&schema, document);
    assert_eq!(allowed.attributes.first().map(|a| a.values.clone()), Some(vec!["a1".to_owned(), "b2".to_owned()]), "also the later one");
}

#[test]
fn what_an_element_must_have_comes_in_its_order_and_the_shortest_way() {
    let body = r#"<element name="entry"><attribute name="kind"><choice><value>a</value><value>b</value></choice></attribute>
        <element name="key"><text/></element>
        <choice><group><element name="low"><empty/></element><element name="high"><empty/></element></group><element name="exact"><text/></element></choice>
        <optional><element name="note"><text/></element></optional></element>"#;
    let schema = compiled(&rng(body), Syntax::Xml);
    let entry = at(&schema, "<book>|</book>").elements.into_iter().next().expect("entry");
    let needs = schema.needs(entry.definition);
    assert_eq!(needs.attributes, [(String::new(), "kind".to_owned(), "a".to_owned())]);
    assert_eq!(needs.children.iter().map(|c| c.local.as_str()).collect::<Vec<_>>(), ["key", "exact"]);
    assert!(!needs.empty);
}
