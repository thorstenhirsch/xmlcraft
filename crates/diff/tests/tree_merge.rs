//! Three-way merge by tree: theirs' changes made in ours, the rest of ours byte for byte.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use proptest::prelude::*;
use xmlcraft_diff::{Family, Node, Take, TreeMerge, TreeOptions, Whitespace, compare_documents, merge_trees};

fn merge(base: &str, ours: &str, theirs: &str, family: Family) -> TreeMerge {
    merge_trees(base, ours, theirs, family, &|_| Take::Ours).unwrap_or_else(|e| panic!("{e}\nbase: {base}\nours: {ours}\ntheirs: {theirs}"))
}

/// The merge is this text, with no conflict.
fn merges_to(base: &str, ours: &str, theirs: &str, family: Family, expected: &str) {
    let m = merge(base, ours, theirs, family);
    assert_eq!((m.text.as_str(), m.conflict_count), (expected, 0), "base: {base}\nours: {ours}\ntheirs: {theirs}");
}

#[test]
fn edits_of_different_nodes_on_one_line_are_both_kept() {
    merges_to(
        "<a><b x=\"1\" y=\"1\">t</b></a>",
        "<a><b x=\"2\" y=\"1\">t</b></a>",
        "<a><b x=\"1\" y=\"3\">u &amp; v</b></a>",
        Family::Xml,
        "<a><b x=\"2\" y=\"3\">u &amp; v</b></a>",
    );
    merges_to("{\"a\": 1, \"b\": 1}", "{\"a\": 2, \"b\": 1}", "{\"a\": 1, \"b\": 3}", Family::Json, "{\"a\": 2, \"b\": 3}");
}

#[test]
fn elements_theirs_adds_and_removes_are_made_in_ours_with_its_layout() {
    let base = "<r>\n  <a/>\n  <gone/>\n  <c/>\n</r>\n";
    let ours = "<?xml version='1.0'?>\n<r ours='1'>\n  <a/>\n  <gone/>\n  <c/>\n</r>\n";
    let theirs = "<r>\n    <a/>\n    <new k=\"v\">\n        <in/>\n    </new>\n    <c/>\n</r>\n";
    merges_to(base, ours, theirs, Family::Xml, "<?xml version='1.0'?>\n<r ours='1'>\n  <a/>\n  <new k=\"v\">\n      <in/>\n  </new>\n  <c/>\n</r>\n");
    // Windows line breaks stay Windows line breaks.
    merges_to(
        "<r>\r\n <a/>\r\n</r>",
        "<r>\r\n <a/>\r\n <o/>\r\n</r>",
        "<r>\n <t/>\n <a/>\n</r>",
        Family::Xml,
        "<r>\r\n <t/>\r\n <a/>\r\n <o/>\r\n</r>",
    );
    // An element written `<e/>` that gets content, and an attribute added to a tag.
    merges_to("<r><e/></r>", "<r><e a='1'/></r>", "<r><e><c/></e></r>", Family::Xml, "<r><e a='1'><c/></e></r>");
    merges_to("<r><e></e></r>", "<r x='1'><e></e></r>", "<r><e n='2'>text</e></r>", Family::Xml, "<r x='1'><e n='2'>text</e></r>");
    // The same addition by both is made once; different ones are both kept, ours first.
    merges_to("<r><a/></r>", "<r><a/><n/></r>", "<r><a/><n/></r>", Family::Xml, "<r><a/><n/></r>");
    merges_to("<r><a/></r>", "<r><a/><mine/></r>", "<r><a/><yours/></r>", Family::Xml, "<r><a/><mine/><yours/></r>");
}

#[test]
fn members_and_items_keep_their_commas_and_comments() {
    let base = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}\n";
    let ours = "{\n  \"a\": 10, // mine\n  \"b\": 2,\n  \"c\": 3\n}\n";
    let theirs = "{\n  \"a\": 1,\n  \"c\": 3,\n  \"d\": {\n    \"e\": []\n  }\n}\n";
    merges_to(base, ours, theirs, Family::Json, "{\n  \"a\": 10, // mine\n  \"c\": 3,\n  \"d\": {\n    \"e\": []\n  }\n}\n");
    // The last entry goes, with its comma.
    merges_to("[1, 2, 3]", "[0, 1, 2, 3]", "[1]", Family::Json, "[0, 1]");
    merges_to("[1, 2, 3]", "[1, 2, 3, 4]", "[2, 3]", Family::Json, "[2, 3, 4]");
    merges_to("[1]", "[1]", "[]", Family::Json, "[]");
    merges_to("{\"l\": [1, 2]}", "{\"l\": [1, 2], \"m\": 1}", "{\"l\": []}", Family::Json, "{\"l\": [], \"m\": 1}");
    merges_to("{\"l\": []}", "{\"l\": [], \"m\": 1}", "{\"l\": [1, 2]}", Family::Json, "{\"l\": [1, 2], \"m\": 1}");
    merges_to("[\n  1 // one\n]", "[\n  1 // one\n]", "[\n  1,\n  2\n]", Family::Json, "[\n  1, // one\n  2\n]");
}

#[test]
fn yaml_entries_are_whole_lines() {
    let base = "name: x\nlist:\n  - one\n  - two\nmap:\n  k: 1\n";
    let ours = "# mine\nname: y\nlist:\n  - one\n  - two\nmap:\n  k: 1 # kept\n";
    let theirs = "name: x\nlist:\n  - one\n  - two\n  - three\nmap:\n  k: 1\n  j: 2\n";
    merges_to(base, ours, theirs, Family::Yaml, "# mine\nname: y\nlist:\n  - one\n  - two\n  - three\nmap:\n  k: 1 # kept\n  j: 2\n");
    merges_to(base, base, "name: x\nlist:\n  - two\nmap:\n  k: 2\n", Family::Yaml, "name: x\nlist:\n  - two\nmap:\n  k: 2\n");
    // A sequence of mappings: an item is added whole.
    merges_to("- id: 1\n  n: a\n", "- id: 1\n  n: b\n", "- id: 1\n  n: a\n- id: 2\n  n: c\n", Family::Yaml, "- id: 1\n  n: b\n- id: 2\n  n: c\n");
}

#[test]
fn what_both_changed_is_a_conflict_that_is_settled_as_asked() {
    let (base, ours, theirs) = ("<r><a v='1'/><b/></r>", "<r><a v='2'/><b/></r>", "<r><a v='3'/></r>");
    let with = |take: Take| merge_trees(base, ours, theirs, Family::Xml, &move |_| take).expect("merges");
    let m = with(Take::Ours);
    assert_eq!((m.text.as_str(), m.conflict_count, m.from_theirs), ("<r><a v='2'/></r>", 1, 1));
    let c = &m.conflicts[0];
    assert_eq!(
        (c.path.as_str(), c.base.as_deref(), c.ours.as_deref(), c.theirs.as_deref(), c.taken),
        ("/r[1]/a[1]/@v", Some("v='1'"), Some("v='2'"), Some("v='3'"), Take::Ours)
    );
    assert_eq!(with(Take::Theirs).text, "<r><a v='3'/></r>");
    assert_eq!(with(Take::Base).text, "<r><a v='1'/></r>");
    // Deleted by one and changed by the other, both ways round.
    for (ours, theirs, kept, taken) in
        [("[1]", "[9]", "[1]", "[9]"), ("{\"a\": 2}", "{}", "{\"a\": 2}", "{}"), ("{}", "{\"a\": 3}", "{}", "{\"a\": 3}")]
    {
        let base = if ours.starts_with('[') || theirs.starts_with('[') { "[0]" } else { "{\"a\": 1}" };
        let m = merge(base, ours, theirs, Family::Json);
        assert_eq!(m.text, kept, "{ours} {theirs}");
        let m2 = merge_trees(base, ours, theirs, Family::Json, &|_| Take::Theirs).expect("merges");
        assert_eq!(m2.conflict_count, m.conflict_count);
        if m.conflict_count > 0 {
            assert_eq!(m2.text, taken, "{ours} {theirs}");
        }
    }
}

#[test]
fn what_a_tree_does_not_hold_is_ours_and_said() {
    let m = merge("<!DOCTYPE r SYSTEM 'a'>\n<r/>", "<!DOCTYPE r SYSTEM 'a'>\n<r o='1'/>", "<!DOCTYPE r SYSTEM 'b'>\n<r/>", Family::Xml);
    assert_eq!(m.text, "<!DOCTYPE r SYSTEM 'a'>\n<r o='1'/>");
    assert_eq!(m.left_out.len(), 1, "{:?}", m.left_out);
    let m = merge("a: 1\n", "a: 2\n", "a: 1 # theirs\n", Family::Yaml);
    assert_eq!((m.text.as_str(), m.left_out.len()), ("a: 2\n", 1));
    assert!(merge("a: 1\n", "a: 2\n", "a: 1\n", Family::Yaml).left_out.is_empty());
}

#[test]
fn what_cannot_be_read_is_refused_by_name() {
    let why = merge_trees("<a/>", "<a>", "<a/>", Family::Xml, &|_| Take::Ours).expect_err("not well-formed");
    assert!(why.to_string().contains("ours"), "{why}");
    assert!(merge_trees("a: 1\n---\nb: 2\n", "a: 1\n", "a: 1\n", Family::Yaml, &|_| Take::Ours).is_err());
}

fn json_value() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![Just("1".to_owned()), Just("2".to_owned()), Just("null".to_owned()), Just("\"s\"".to_owned())];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            (prop::collection::vec(inner.clone(), 0..4), any::<bool>()).prop_map(|(items, lines)| {
                if lines && !items.is_empty() { format!("[\n  {}\n]", items.join(",\n  ")) } else { format!("[{}]", items.join(", ")) }
            }),
            (prop::collection::btree_map("[abc]", inner, 0..4), any::<bool>()).prop_map(|(members, lines)| {
                let members: Vec<String> = members.iter().map(|(k, v)| format!("\"{k}\": {v}")).collect();
                if lines && !members.is_empty() { format!("{{\n  {}\n}}", members.join(",\n  ")) } else { format!("{{{}}}", members.join(", ")) }
            }),
        ]
    })
}

fn same_tree(a: &str, b: &str, family: Family) -> bool {
    compare_documents(a, b, family, &TreeOptions::default()).expect("reads").is_empty()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// Every merge of JSON documents succeeds (with a result that reads as JSON); what only one side changed is that side's.
    #[test]
    fn json_merges_always_read_back(base in json_value(), ours in json_value(), theirs in json_value()) {
        let kept = merge(&base, &ours, &base, Family::Json);
        prop_assert_eq!(kept.text.as_str(), ours.as_str());
        let taken = merge(&base, &base, &theirs, Family::Json);
        prop_assert!(same_tree(&taken.text, &theirs, Family::Json), "{} is not {}", taken.text, theirs);
        for take in [Take::Ours, Take::Theirs, Take::Base] {
            let m = merge_trees(&base, &ours, &theirs, Family::Json, &move |_| take).expect("merges");
            prop_assert!(Node::from_json(&m.text).is_ok(), "{}", m.text);
        }
    }
}

fn xml_element() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![Just("<l/>".to_owned()), Just("text".to_owned()), Just("<!--c-->".to_owned()), Just("<m k=\"1\"/>".to_owned())];
    let content = leaf.prop_recursive(3, 24, 4, |inner| {
        (prop::sample::select(vec!["a", "b"]), prop::option::of("[12]"), prop::collection::vec(inner, 0..4), any::<bool>()).prop_map(
            |(name, attribute, children, lines)| {
                let attribute = attribute.map_or_else(String::new, |v| format!(" x=\"{v}\""));
                if children.is_empty() {
                    format!("<{name}{attribute}/>")
                } else if lines {
                    format!("<{name}{attribute}>\n  {}\n</{name}>", children.join("\n  "))
                } else {
                    format!("<{name}{attribute}>{}</{name}>", children.join(""))
                }
            },
        )
    });
    prop::collection::vec(content, 0..4).prop_map(|c| format!("<r>\n{}\n</r>\n", c.join("\n")))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// A merge of XML documents never panics, and what it writes is well-formed; what only ours changed stays byte for byte.
    #[test]
    fn xml_merges_are_well_formed(base in xml_element(), ours in xml_element(), theirs in xml_element()) {
        let kept = merge(&base, &ours, &base, Family::Xml);
        prop_assert_eq!(kept.text.as_str(), ours.as_str());
        let taken = merge(&base, &base, &theirs, Family::Xml);
        let options = TreeOptions { whitespace: Whitespace::Collapse, ..TreeOptions::default() };
        prop_assert!(compare_documents(&taken.text, &theirs, Family::Xml, &options).expect("reads").is_empty(), "{} is not {}", taken.text, theirs);
        for take in [Take::Ours, Take::Theirs, Take::Base] {
            if let Ok(m) = merge_trees(&base, &ours, &theirs, Family::Xml, &move |_| take) {
                prop_assert!(Node::from_xml(&m.text).is_ok(), "{}", m.text);
            }
        }
    }
}

/// A mapping in block style, with scalars, block mappings and block sequences in it.
fn yaml_mapping() -> impl Strategy<Value = String> {
    fn indent(text: &str) -> String {
        text.lines().map(|l| format!("\n  {l}")).collect()
    }
    let scalar = prop_oneof![Just(" 1".to_owned()), Just(" two".to_owned()), Just(" []".to_owned()), Just(" 3 # c".to_owned())];
    let value = scalar.prop_recursive(2, 12, 3, |inner| {
        prop_oneof![
            prop::collection::btree_map("[abc]", inner.clone(), 1..4)
                .prop_map(|m| indent(&m.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join("\n"))),
            prop::collection::vec(inner, 1..4).prop_map(|items| {
                indent(
                    &items
                        .iter()
                        .map(|v| format!("- {}", v.trim_start_matches(['\n', ' ']).replace("\n  ", "\n    ")))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }),
        ]
    });
    prop::collection::btree_map("[defg]", value, 1..5)
        .prop_map(|m| m.iter().map(|(k, v)| format!("{k}:{v}\n")).collect::<String>())
        .prop_filter("readable", |text| Node::from_yaml(text).is_ok())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// A merge of YAML never panics; what it writes reads as the merge meant, and most merges can be made.
    #[test]
    fn yaml_merges_read_back(base in yaml_mapping(), ours in yaml_mapping(), theirs in yaml_mapping()) {
        let kept = merge(&base, &ours, &base, Family::Yaml);
        prop_assert_eq!(kept.text.as_str(), ours.as_str());
        let taken = merge(&base, &base, &theirs, Family::Yaml);
        prop_assert!(same_tree(&taken.text, &theirs, Family::Yaml), "{} is not {}", taken.text, theirs);
        for take in [Take::Ours, Take::Theirs, Take::Base] {
            let m = merge_trees(&base, &ours, &theirs, Family::Yaml, &move |_| take);
            prop_assert!(m.is_ok(), "{:?}\nbase:\n{}\nours:\n{}\ntheirs:\n{}", m.err(), base, ours, theirs);
        }
    }
}
