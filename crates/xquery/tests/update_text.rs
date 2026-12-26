//! XQuery Update Facility 3.0 applied to the document's text as minimal edits: each primitive edits only its target's bytes
//! (exact texts below), with the document's line ending and indentation where the layout is obvious; and, as a property, for
//! generated documents and updates the edited text gives the tree the updates give (checked by `update` itself) and no byte
//! outside the targets changes.

use proptest::prelude::*;
use xmlcraft_xquery::{Options, Update, UpdateKind, update};

fn edited(query: &str, doc: &str) -> String {
    match update(query, Some(doc), &Options::default()) {
        Ok(Update { text: Some(t), .. }) => t,
        Ok(_) => panic!("{query:?}: no text"),
        Err(e) => panic!("{query:?} failed: {} {}", e.code, e.message),
    }
}

const DOC: &str = "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n";

#[test]
fn deletes_take_their_line_when_they_stand_alone() {
    assert_eq!(edited("delete node /r/a", DOC), "<r>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("delete node /r/comment()", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <?p d?>\n</r>\n");
    // two neighbours
    assert_eq!(edited("delete nodes (/r/a, /r/b)", DOC), "<r>\n  <!--c-->\n  <?p d?>\n</r>\n");
    // not alone on its line: only its bytes
    assert_eq!(edited("delete node /r/b", "<r><a/><b/></r>"), "<r><a/></r>");
    assert_eq!(edited("delete node /r/b", "<r>text\n  <b/>\n</r>"), "<r>text\n  \n</r>");
    // an attribute takes the space before it; a text node its bytes
    assert_eq!(edited("delete node /r/a/@x", DOC), "<r>\n  <a>one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("delete node /r/a/text()", DOC), "<r>\n  <a x=\"1\"></a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
}

/// New markup beside a deleted node takes its line: no empty line stays behind.
#[test]
fn what_is_inserted_beside_a_deleted_node_takes_its_line() {
    let replaced = "<r>\n  <n/>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n";
    assert_eq!(edited("delete node /r/a, insert node <n/> after /r/a", DOC), replaced);
    assert_eq!(edited("delete node /r/a, insert node <n/> before /r/a", DOC), replaced);
    assert_eq!(
        edited("delete node /r/a, insert node <m/> before /r/a, insert node <n/> after /r/a", DOC),
        "<r>\n  <m/>\n  <n/>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n"
    );
    // the last child, and what is put into its parent
    assert_eq!(edited("delete node /r/a, insert node <n/> into /r", "<r>\r\n\t<a/>\r\n</r>"), "<r>\r\n\t<n/>\r\n</r>");
    // text takes no line of its own
    assert_eq!(edited("delete node /r/a, insert node 'x' after /r/a", DOC), "<r>\n  x\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
}

#[test]
fn inserts_follow_the_layout_where_it_is_obvious() {
    assert_eq!(edited("insert node <n/> after /r/a", DOC), "<r>\n  <a x=\"1\">one</a>\n  <n/>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("insert node <n/> before /r/a", DOC), "<r>\n  <n/>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("insert nodes (<n/>, <m/>) into /r", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n  <n/>\n  <m/>\n</r>\n");
    assert_eq!(edited("insert node <n/> as first into /r", DOC), "<r>\n  <n/>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    // the document's line ending
    assert_eq!(edited("insert node <n/> after /r/a", "<r>\r\n\t<a/>\r\n</r>"), "<r>\r\n\t<a/>\r\n\t<n/>\r\n</r>");
    // text, and places without an obvious layout: as they are
    assert_eq!(edited("insert node 'x' after /r/a", DOC), "<r>\n  <a x=\"1\">one</a>x\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("insert node <n/> after /r/a", "<r><a/><b/></r>"), "<r><a/><n/><b/></r>");
    assert_eq!(edited("insert node <n/> into /r/a", DOC), "<r>\n  <a x=\"1\">one<n/></a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    // an empty element written <b/> is opened
    assert_eq!(edited("insert node <n>t</n> into /r/b", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b><n>t</n></b>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(
        edited("insert node <f/> as first into /r/b, insert node <l/> as last into /r/b, insert node <i/> into /r/b, rename node /r/b as 'k'", DOC),
        "<r>\n  <a x=\"1\">one</a>\n  <k><f/><i/><l/></k>\n  <!--c-->\n  <?p d?>\n</r>\n"
    );
    // where layout white space would join text another change writes beside it, there is none
    assert_eq!(
        edited("replace node /r/e/e with 'txt', insert node <n/> as last into /r/e", "<r>\n<e>\n  <e/>\n</e>\n</r>"),
        "<r>\n<e>\n  txt\n<n/></e>\n</r>"
    );
    // several insertions at one place keep the tree's order (§8.2.3 leaves it to the implementation: each insertAfter and
    // insertAsFirst goes right next to its target, so the last one made comes first)
    assert_eq!(edited("insert node <x/> after /r/a, insert node <y/> after /r/a", "<r><a/></r>"), "<r><a/><y/><x/></r>");
    assert_eq!(edited("insert node <x/> as first into /r, insert node <y/> as first into /r", "<r><a/></r>"), "<r><y/><x/><a/></r>");
    assert_eq!(edited("insert node <x/> before /r/a, insert node <y/> before /r/a", "<r><a/></r>"), "<r><x/><y/><a/></r>");
    // new attributes after the last one
    assert_eq!(edited("insert node attribute y {'2'} into /r/a", DOC), "<r>\n  <a x=\"1\" y=\"2\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("insert node attribute y {'2'} into /r/b", "<r><b  /></r>"), "<r><b y=\"2\"  /></r>");
    // the document node
    assert_eq!(edited("insert node <!--end--> into /", "<r/>"), "<r/>\n<!--end-->");
    assert_eq!(edited("insert node <!--top--> as first into /", "<?xml version=\"1.0\"?>\n<r/>\n"), "<?xml version=\"1.0\"?>\n<!--top-->\n<r/>\n");
}

#[test]
fn replacements_write_only_over_their_target() {
    assert_eq!(edited("replace node /r/b with <k>x</k>", DOC), "<r>\n  <a x=\"1\">one</a>\n  <k>x</k>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(
        edited("replace node /r/a/@x with (attribute y {1}, attribute z {2})", DOC),
        "<r>\n  <a y=\"1\" z=\"2\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n"
    );
    assert_eq!(
        edited("replace value of node /r/a with 'x<y&amp;z'", DOC),
        "<r>\n  <a x=\"1\">x&lt;y&amp;z</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n"
    );
    assert_eq!(edited("replace value of node /r/b with 'v'", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b>v</b>\n  <!--c-->\n  <?p d?>\n</r>\n");
    // only the value inside the quotes, escaped for its quote
    assert_eq!(edited("replace value of node /r/a/@x with 'a\"b'", DOC), "<r>\n  <a x=\"a&quot;b\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("replace value of node /r/a/@x with \"a'b\"", "<r><a x='1'/></r>"), "<r><a x='a&apos;b'/></r>");
    assert_eq!(edited("replace value of node /r/a/@x with 'l1&#10;l2'", "<r><a x='1'/></r>"), "<r><a x='l1&#10;l2'/></r>");
    // text, comments, processing instructions
    assert_eq!(edited("replace value of node /r/a/text() with 'two'", DOC), "<r>\n  <a x=\"1\">two</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("replace value of node /r/a/text() with 'l1&#10;l2'", "<r>\r\n<a>x</a>\r\n</r>"), "<r>\r\n<a>l1\r\nl2</a>\r\n</r>");
    assert_eq!(edited("replace value of node /r/comment() with 'k'", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--k-->\n  <?p d?>\n</r>\n");
    assert_eq!(
        edited("replace value of node /r/processing-instruction() with 'e f'", DOC),
        "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p e f?>\n</r>\n"
    );
    // entity and character references in untouched text stay as written
    assert_eq!(edited("replace value of node /r/b with 'v'", "<r><a>&amp;&#65;</a><b>x</b></r>"), "<r><a>&amp;&#65;</a><b>v</b></r>");
}

#[test]
fn renames_write_only_the_names() {
    assert_eq!(edited("rename node /r/a as 'zz'", DOC), "<r>\n  <zz x=\"1\">one</zz>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("rename node /r/a/@x as 'w'", DOC), "<r>\n  <a w=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?p d?>\n</r>\n");
    assert_eq!(edited("rename node /r/processing-instruction() as 'q'", DOC), "<r>\n  <a x=\"1\">one</a>\n  <b/>\n  <!--c-->\n  <?q d?>\n</r>\n");
    assert_eq!(edited("rename node /r/a as 'zz'", "<r><a\n   x='1'  >one</a  ></r>"), "<r><zz\n   x='1'  >one</zz  ></r>");
    // a prefix not in scope is declared beside the name; one in scope is used
    assert_eq!(
        edited("declare namespace p = 'urn:p'; rename node /r/b as 'p:b'", DOC),
        "<r>\n  <a x=\"1\">one</a>\n  <p:b xmlns:p=\"urn:p\"/>\n  <!--c-->\n  <?p d?>\n</r>\n"
    );
    assert_eq!(edited("declare namespace p = 'urn:p'; rename node /r/b as 'p:b'", "<r xmlns:p='urn:p'><b/></r>"), "<r xmlns:p='urn:p'><p:b/></r>");
    assert_eq!(edited("rename node /r/a/@x as QName('urn:q', 'q:x')", "<r><a x='1'/></r>"), "<r><a xmlns:q=\"urn:q\" q:x='1'/></r>");
}

#[test]
fn new_nodes_get_the_namespaces_they_need_where_they_go() {
    // an element in no namespace inserted where a default namespace is in scope
    assert_eq!(edited("insert node <n/> into /*", "<r xmlns='urn:d'><a/></r>"), "<r xmlns='urn:d'><a/><n xmlns=\"\"/></r>");
    // one in the default namespace needs nothing
    assert_eq!(
        edited("declare default element namespace 'urn:d'; insert node <n/> into /r", "<r xmlns='urn:d'><a/></r>"),
        "<r xmlns='urn:d'><a/><n/></r>"
    );
    assert_eq!(edited("insert node <p:n xmlns:p='urn:p'/> into /r", "<r xmlns:p='urn:p'/>"), "<r xmlns:p='urn:p'><p:n/></r>");
    assert_eq!(edited("insert node <p:n xmlns:p='urn:p'/> into /r", "<r/>"), "<r><p:n xmlns:p=\"urn:p\"/></r>");
}

#[test]
fn the_changes_say_what_they_do() {
    let u = update("delete node /r/a, rename node /r/a as 'q', insert node <n/> into <x/>", Some(DOC), &Options::default())
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(u.changes.len(), 3);
    let kinds: Vec<UpdateKind> = u.changes.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [UpdateKind::Delete, UpdateKind::Rename, UpdateKind::InsertInto]);
    let delete = u.changes.first().unwrap_or_else(|| panic!("a change"));
    assert_eq!(delete.range, Some(4..23));
    assert_eq!(delete.before, "  <a x=\"1\">one</a>\n");
    assert_eq!(delete.after, "");
    assert_eq!(delete.target.path.as_deref(), Some("/r[1]/a[1]"));
    assert!(u.changes.get(1).is_some_and(|c| c.range.is_none() && c.note.is_some()), "the rename goes with the deleted node");
    assert!(u.changes.get(2).is_some_and(|c| c.range.is_none() && c.note.as_deref().is_some_and(|n| n.contains("not in the document"))));
    assert_eq!(u.edits.len(), 1);
    // without a document there is nothing to edit
    let u = update("insert node <n/> into <x/>", None, &Options::default()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((u.edits.len(), u.text, u.changes.len()), (0, None, 1));
    // only the edits' bytes differ
    let u = update("rename node /r/a as 'zz'", Some(DOC), &Options::default()).unwrap_or_else(|e| panic!("{e:?}"));
    let ranges: Vec<_> = u.edits.iter().map(|e| e.range.clone()).collect();
    assert_eq!(ranges, [7..8, 20..21]);
}

#[test]
fn a_bom_xml_declaration_and_doctype_stay() {
    let doc = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE r [<!ELEMENT r ANY>]>\n<r><a/></r>\n";
    assert_eq!(
        edited("rename node /r/a as 'b'", doc),
        "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE r [<!ELEMENT r ANY>]>\n<r><b/></r>\n"
    );
}

// --- the property ---

fn element(depth: u32) -> BoxedStrategy<String> {
    let leaf = prop_oneof![
        Just("<e/>".to_owned()),
        Just("<f k=\"v\">text</f>".to_owned()),
        Just("<!--note-->".to_owned()),
        Just("<?pi data?>".to_owned()),
        Just("t&amp;u".to_owned()),
        Just("<p:g p:k='1'/>".to_owned()),
    ];
    if depth == 0 {
        return leaf.boxed();
    }
    let layout = prop_oneof![Just(""), Just("\n  "), Just("\r\n\t"), Just(" ")];
    (
        prop_oneof![Just("e"), Just("f"), Just("p:g")],
        prop::collection::vec((layout, prop_oneof![3 => element(depth - 1), 1 => leaf]), 0..4),
        prop_oneof![Just(""), Just(" a=\"1\""), Just(" a='x' b=\"y\"")],
        prop_oneof![Just(""), Just("\n")],
    )
        .prop_map(|(name, children, attributes, end)| {
            if children.is_empty() {
                format!("<{name}{attributes}/>")
            } else {
                let inner: String = children.into_iter().map(|(l, c)| format!("{l}{c}")).collect();
                format!("<{name}{attributes}>{inner}{end}</{name}>")
            }
        })
        .boxed()
}

fn document() -> impl Strategy<Value = String> {
    element(3).prop_map(|e| format!("<?xml version=\"1.0\"?>\n<r xmlns:p=\"urn:p\">\n  {e}\n</r>\n"))
}

fn one_update() -> impl Strategy<Value = String> {
    let element = (1..6usize).prop_map(|n| format!("(//*)[{n}]"));
    let child = (1..8usize).prop_map(|n| format!("(/r//node())[{n}]"));
    let attribute = (1..4usize).prop_map(|n| format!("(//@*)[{n}]"));
    let pos = prop_oneof![Just("before"), Just("after")];
    let into = prop_oneof![Just("into"), Just("as first into"), Just("as last into")];
    let content = prop_oneof![Just("<n/>"), Just("(<n a='1'>x</n>, <m/>)"), Just("'txt'"), Just("<!--k-->"), Just("<p:q xmlns:p='urn:p'/>")];
    prop_oneof![
        child.clone().prop_map(|t| format!("delete node {t}")),
        attribute.clone().prop_map(|t| format!("delete node {t}")),
        (content.clone(), pos, child.clone()).prop_map(|(c, p, t)| format!("insert node {c} {p} {t}[not(. is /r)]")),
        (content.clone(), into, element.clone()).prop_map(|(c, p, t)| format!("insert node {c} {p} {t}")),
        element.clone().prop_map(|t| format!("insert node attribute z {{'<\"&amp;'}} into {t}")),
        (child.clone(), content).prop_map(|(t, c)| format!("replace node {t} with {c}")),
        attribute.clone().prop_map(|t| format!("replace node {t} with attribute q {{'w'}}")),
        child.clone().prop_map(|t| format!("replace value of node {t} with 'v<&amp;\"&#13;'")),
        attribute.clone().prop_map(|t| format!("replace value of node {t} with \"a'b\"")),
        element.clone().prop_map(|t| format!("rename node {t} as 'renamed'")),
        element.prop_map(|t| format!("declare namespace p = 'urn:p'; rename node {t} as 'p:renamed'")),
        attribute.prop_map(|t| format!("rename node {t} as 'ra'")),
    ]
}

/// The bytes around a target that its change may also edit: white space before it on its line and after it up to the line break.
fn widened(text: &str, r: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let bytes = text.as_bytes();
    let mut start = r.start;
    while start > 0 && matches!(bytes.get(start - 1), Some(b' ' | b'\t')) {
        start -= 1;
    }
    let mut end = r.end;
    while matches!(bytes.get(end), Some(b' ' | b'\t')) {
        end += 1;
    }
    if bytes.get(end) == Some(&b'\r') {
        end += 1;
    }
    if bytes.get(end) == Some(&b'\n') {
        end += 1;
    }
    start..end
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 600, ..ProptestConfig::default() })]

    #[test]
    fn edits_of_the_text_give_the_updated_tree_and_touch_only_the_targets(
        doc in document(),
        updates in prop::collection::vec(one_update(), 1..4),
    ) {
        // (Declarations first: the queries are joined into one.)
        let (prolog, bodies): (Vec<String>, Vec<String>) = updates.into_iter().map(|u| match u.split_once("; ") {
            Some((p, b)) => (format!("{p};"), b.to_owned()),
            None => (String::new(), u),
        }).unzip();
        let mut prolog: Vec<String> = prolog.into_iter().filter(|p| !p.is_empty()).collect();
        prolog.dedup();
        let query = format!("{} {}", prolog.join(" "), bodies.join(", "));
        match update(&query, Some(&doc), &Options::default()) {
            Ok(u) => {
                let text = u.text.clone().unwrap_or_default();
                // (`update` has checked that the text, read again, gives the tree the updates give.)
                let mut targets: Vec<std::ops::Range<usize>> = u.changes.iter().filter_map(|c| c.target.span.clone()).map(|r| widened(&doc, r)).collect();
                targets.sort_by_key(|r| r.start);
                // (Edits of neighbouring targets are joined into one edit: so are their ranges.)
                let mut allowed: Vec<std::ops::Range<usize>> = Vec::new();
                for r in targets {
                    match allowed.last_mut() {
                        Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                        _ => allowed.push(r),
                    }
                }
                for e in &u.edits {
                    prop_assert!(
                        allowed.iter().any(|a| a.start <= e.range.start && e.range.end <= a.end),
                        "{query}: the edit {:?} is outside every target ({allowed:?}) of {doc:?}", e
                    );
                }
                prop_assert!(u.edits.windows(2).all(|w| w[0].range.end < w[1].range.start), "{query}: edits sorted, apart");
                if u.edits.is_empty() {
                    prop_assert_eq!(&text, &doc);
                }
            }
            // The only errors these lists can meet: a target the document does not have (XUDY0027), and incompatible
            // primitives: two renames, replacements or new values of one node (XUDY0015–0017), two attributes of one name
            // (XUDY0021), a prefix bound to two namespaces (XUDY0023, XUDY0024).
            Err(e) => prop_assert!(
                matches!(e.code.as_str(), "XUDY0015" | "XUDY0016" | "XUDY0017" | "XUDY0021" | "XUDY0023" | "XUDY0024" | "XUDY0027"),
                "{query} on {doc:?}: {} {}", e.code, e.message
            ),
        }
    }
}
