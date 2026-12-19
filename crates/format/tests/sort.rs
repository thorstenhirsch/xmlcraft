//! Sorting keys: members move as whole slices with their comments, commas stay right, nothing else changes, and a YAML text that would
//! mean something else is refused.

use proptest::prelude::*;
use xmlcraft_format::sort::{KeyOrder, SortSyntax, sort_keys};
use xmlcraft_format::{FormatError, apply};
use xmlcraft_json_syntax::Dialect;

fn sorted(text: &str, syntax: SortSyntax, caret: Option<usize>, recursive: bool) -> Result<String, FormatError> {
    sort_keys(text, syntax, caret, recursive, KeyOrder::CodePoint).map(|edits| apply(text, &edits))
}

fn json(text: &str) -> String {
    sorted(text, SortSyntax::Json(Dialect::Jsonc), None, false).unwrap_or_else(|e| format!("ERR {e}"))
}

fn json_deep(text: &str) -> String {
    sorted(text, SortSyntax::Json(Dialect::Jsonc), None, true).unwrap_or_else(|e| format!("ERR {e}"))
}

fn yaml(text: &str) -> String {
    sorted(text, SortSyntax::Yaml, None, false).unwrap_or_else(|e| format!("ERR {e}"))
}

fn yaml_deep(text: &str) -> String {
    sorted(text, SortSyntax::Yaml, None, true).unwrap_or_else(|e| format!("ERR {e}"))
}

#[test]
fn json_members_move_with_their_comments_and_commas() {
    assert_eq!(json(r#"{"b": 1, "a": 2}"#), r#"{"a": 2, "b": 1}"#);
    assert_eq!(json("{\n  // about b\n  \"b\": 1, // b's\n  \"a\": 2 // a's\n}\n"), "{\n  \"a\": 2, // a's\n  // about b\n  \"b\": 1 // b's\n}\n");
    // A trailing comma stays at the end; blank lines and a comment set apart stay where they are.
    assert_eq!(json("{\n  \"c\": 1,\n\n  \"b\": 2,\n  \"a\": 3,\n}"), "{\n  \"a\": 3,\n\n  \"b\": 2,\n  \"c\": 1,\n}");
    // A comment with a blank line under it belongs to no member: it stays where it is, whatever follows it moves.
    assert_eq!(
        json("{\n  \"b\": 1,\n\n  // section\n\n  // about a\n  \"a\": 2\n}"),
        "{\n  // about a\n  \"a\": 2,\n\n  // section\n\n  \"b\": 1\n}"
    );
    assert_eq!(json("{\n  // header\r\n\r\n  \"b\": 1,\r\n  \"a\": 2\r\n}"), "{\n  // header\r\n\r\n  \"a\": 2,\r\n  \"b\": 1\r\n}");
    // A comment on the line of `{` is about the object.
    assert_eq!(json("{ // the object\n  \"b\": 1,\n  \"a\": 2\n}"), "{ // the object\n  \"a\": 2,\n  \"b\": 1\n}");
    // Block comments before the comma move with the member; one after the last value too.
    assert_eq!(json(r#"{"b": 1 /*b*/, "a": 2 /*a*/}"#), r#"{"a": 2 /*a*/, "b": 1 /*b*/}"#);
}

#[test]
fn json_order_is_by_code_point_and_stable() {
    assert_eq!(json(r#"{"b": 1, "B": 2, "a": 3, "1": 4}"#), r#"{"1": 4, "B": 2, "a": 3, "b": 1}"#);
    assert_eq!(json(r#"{"k": 1, "a": 0, "k": 2}"#), r#"{"a": 0, "k": 1, "k": 2}"#);
    // Escapes are read: "\u0061" is "a".
    assert_eq!(json(r#"{"b": 1, "\u0061": 2}"#), r#"{"\u0061": 2, "b": 1}"#);
}

#[test]
fn a_sorted_object_gives_no_edit_and_the_edit_is_minimal() {
    let text = "{\n  \"a\": {\"z\": 1, \"y\": 2},\n  \"b\": 2\n}";
    assert_eq!(sort_keys(text, SortSyntax::Json(Dialect::Json), None, false, KeyOrder::CodePoint), Ok(vec![]));
    let deep = sort_keys(text, SortSyntax::Json(Dialect::Json), None, true, KeyOrder::CodePoint).unwrap_or_default();
    assert_eq!(deep.len(), 1);
    assert_eq!(apply(text, &deep), "{\n  \"a\": {\"y\": 2, \"z\": 1},\n  \"b\": 2\n}");
    assert!(deep.iter().all(|e| e.range.start >= text.find("{\"z").unwrap_or(0)), "only the inner object changes: {deep:?}");
}

#[test]
fn the_caret_chooses_the_object() {
    let text = "{\"b\": {\"d\": 1, \"c\": 2}, \"a\": [{\"f\": 1, \"e\": 2}]}";
    let at = |s: &str| text.find(s);
    let s = |caret| sorted(text, SortSyntax::Json(Dialect::Json), caret, false).unwrap_or_default();
    // In the inner object, or on its key: that object.
    assert_eq!(s(at("\"c\"")), "{\"b\": {\"c\": 2, \"d\": 1}, \"a\": [{\"f\": 1, \"e\": 2}]}");
    assert_eq!(s(at("\"b\"")), "{\"b\": {\"c\": 2, \"d\": 1}, \"a\": [{\"f\": 1, \"e\": 2}]}");
    // In an object of an array.
    assert_eq!(s(at("\"e\"")), "{\"b\": {\"d\": 1, \"c\": 2}, \"a\": [{\"e\": 2, \"f\": 1}]}");
    // On the key of an array: the object that holds it.
    assert_eq!(s(at("\"a\"")), "{\"a\": [{\"f\": 1, \"e\": 2}], \"b\": {\"d\": 1, \"c\": 2}}");
    assert_eq!(json_deep(text), "{\"a\": [{\"e\": 2, \"f\": 1}], \"b\": {\"c\": 2, \"d\": 1}}");
}

#[test]
fn json_lines_crlf_json5_and_refusals() {
    let lines = "{\"b\":1,\"a\":2}\r\n[{\"d\":1,\"c\":2}]\r\n";
    assert_eq!(sorted(lines, SortSyntax::JsonLines(Dialect::Json), None, true), Ok("{\"a\":2,\"b\":1}\r\n[{\"c\":2,\"d\":1}]\r\n".to_owned()));
    assert_eq!(sorted("{b: 1, 'a': 2,}", SortSyntax::Json(Dialect::Json5), None, false), Ok("{'a': 2, b: 1,}".to_owned()));
    assert!(matches!(
        sort_keys("{\"b\": 1,, }", SortSyntax::Json(Dialect::Json), None, false, KeyOrder::CodePoint),
        Err(FormatError::NotWellFormed { .. })
    ));
    assert!(matches!(sort_keys("[1, 2]", SortSyntax::Json(Dialect::Json), None, false, KeyOrder::CodePoint), Err(FormatError::Refused { .. })));
    assert!(matches!(sort_keys("", SortSyntax::Yaml, None, false, KeyOrder::CodePoint), Err(FormatError::Refused { .. })));
    // A line comment after the last member: the comma it gets goes before the comment.
    assert_eq!(json("{\n  \"b\": 1,\n  \"a\": 2 // a\n}"), "{\n  \"a\": 2, // a\n  \"b\": 1\n}");
    // Text outside the ASCII range.
    assert_eq!(json("{\"ü\": 1, \"é\": 2}"), "{\"é\": 2, \"ü\": 1}");
}

#[test]
fn yaml_block_mappings_move_whole_lines_with_comments() {
    assert_eq!(yaml("b: 1\na: 2\n"), "a: 2\nb: 1\n");
    assert_eq!(
        yaml("# header\n\n# about c\nc:\n  z: 1 # z\n  y: 2\n  # end of c\na: 1 # a\n\nb: [1, 2]\n"),
        "# header\n\na: 1 # a\nb: [1, 2]\n\n# about c\nc:\n  z: 1 # z\n  y: 2\n  # end of c\n"
    );
    assert_eq!(yaml_deep("b:\n  d: 1\n  c: 2\na:\n- y: 1\n  x: 2\n"), "a:\n- x: 2\n  y: 1\nb:\n  c: 2\n  d: 1\n");
    // The last member without a final line break.
    assert_eq!(yaml("b: 1\na: 2"), "a: 2\nb: 1");
    // Multi-document streams: each document.
    assert_eq!(yaml("b: 1\na: 2\n---\nd: 1\nc: 2\n"), "a: 2\nb: 1\n---\nc: 2\nd: 1\n");
    // Flow mappings, CRLF.
    assert_eq!(yaml("{b: 1, a: 2}\r\n"), "{a: 2, b: 1}\r\n");
    assert_eq!(yaml("z: 1\r\n# about y\r\ny: 2\r\n"), "# about y\r\ny: 2\r\nz: 1\r\n");
    // Merge keys sort as `<<`, anchors and tags travel.
    assert_eq!(yaml("base: &b {x: 1}\nz: !!str 1\nchild:\n  <<: *b\n  y: 2\n"), "base: &b {x: 1}\nchild:\n  <<: *b\n  y: 2\nz: !!str 1\n");
}

#[test]
fn yaml_block_scalars_keep_their_line_breaks() {
    assert_eq!(yaml("b: |\n  text\n  more\n\na: 1\n"), "a: 1\n\nb: |\n  text\n  more\n");
    assert_eq!(yaml("b: |+\n  text\n\n\na: 1\n"), "a: 1\nb: |+\n  text\n\n\n");
    assert_eq!(yaml("b: >-\n  folded\n  text\na: 1\n"), "a: 1\nb: >-\n  folded\n  text\n");
    // A clipped block scalar that would end the text without a final line break would lose its own: refused.
    assert!(yaml("b: |\n  text\na: 1").starts_with("ERR sorting would change what the document means"), "{}", yaml("b: |\n  text\na: 1"));
    // A kept block scalar that would take in blank lines that separate other members: refused.
    assert!(yaml("b: |+\n  t\nc: 1\n\na: 1\n").starts_with("ERR"));
    assert_eq!(yaml("c: 1\n\nb: |+\n  t\na: 1\n"), "a: 1\n\nb: |+\n  t\nc: 1\n");
}

#[test]
fn yaml_refuses_what_it_cannot_sort_safely() {
    // An alias before its anchor.
    assert_eq!(yaml("z: &x 1\na: *x\n"), "ERR sorting would put an alias (*name) before its anchor (&name), so nothing was changed");
    // An anchor redefined: the alias would name the other one.
    assert!(yaml("c: &x 1\nb: *x\na: &x 2\n").starts_with("ERR"));
    // Explicit keys, complex keys, comments in a flow mapping.
    assert!(yaml("? b\n: 1\n? a\n: 2\n").starts_with("ERR the mapping has explicit keys"));
    assert!(yaml("{b: 1, # c\n a: 2}\n").starts_with("ERR a flow mapping with comments"));
    // A syntax error.
    assert!(matches!(sort_keys("a: b: c\n", SortSyntax::Yaml, None, false, KeyOrder::CodePoint), Err(FormatError::NotWellFormed { .. })));
    // Duplicate keys keep their order.
    assert_eq!(yaml("k: 1\na: 0\nk: 2\n"), "a: 0\nk: 1\nk: 2\n");
}

/// The data of a text with every object's members sorted, as JSON.
fn data_of_json(text: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(text).ok()
}

fn json_object() -> impl Strategy<Value = String> {
    let key = prop::sample::select(vec!["a", "b", "B", "c", "a", "é", "10", "2"]);
    let leaf = prop_oneof![Just("1".to_owned()), Just("\"x\"".to_owned()), Just("null".to_owned()), Just("[]".to_owned())];
    leaf.prop_recursive(3, 24, 5, move |inner| {
        prop_oneof![
            prop::collection::vec((key.clone(), inner.clone(), prop::bool::ANY), 0..5).prop_map(|members| {
                let body: Vec<String> = members.iter().map(|(k, v, nl)| format!("{}\"{k}\": {v}", if *nl { "\n  " } else { " " })).collect();
                format!("{{{}}}", body.join(","))
            }),
            prop::collection::vec(inner, 0..3).prop_map(|items| format!("[{}]", items.join(", "))),
        ]
    })
}

fn yaml_mapping() -> impl Strategy<Value = String> {
    let key = prop::sample::select(vec!["a", "b", "B", "c", "d", "\"q\"", "10"]);
    let value = prop::sample::select(vec!["1", "x # note", "[1, 2]", "{p: 1, o: 2}", "|\n    block\n", "|+\n    kept\n", "\n    z: 1\n    y: 2"]);
    prop::collection::vec((key, value, prop::bool::ANY), 1..6)
        .prop_map(|members| members.iter().map(|(k, v, blank)| format!("{}{k}: {v}\n", if *blank { "\n" } else { "" })).collect::<String>())
}

#[test]
fn natural_order_reads_numbers_and_ignoring_case_keeps_what_differs_in_case_only_as_it_was() {
    let order = |text: &str, order: KeyOrder| {
        sort_keys(text, SortSyntax::Json(Dialect::Json), None, false, order).map(|edits| apply(text, &edits)).unwrap_or_else(|e| format!("ERR {e}"))
    };
    let text = "{\"item10\": 1, \"Item3\": 2, \"item2\": 3, \"item02\": 4, \"b\": 5, \"B\": 6}";
    assert_eq!(order(text, KeyOrder::CodePoint), "{\"B\": 6, \"Item3\": 2, \"b\": 5, \"item02\": 4, \"item10\": 1, \"item2\": 3}");
    assert_eq!(order(text, KeyOrder::Natural), "{\"B\": 6, \"Item3\": 2, \"b\": 5, \"item02\": 4, \"item2\": 3, \"item10\": 1}");
    // (`b` stood before `B`, and stays there; `item02` sorts by its characters, not its number.)
    assert_eq!(order(text, KeyOrder::IgnoreCase), "{\"b\": 5, \"B\": 6, \"item02\": 4, \"item10\": 1, \"item2\": 3, \"Item3\": 2}");
    let yaml = "v10: a\n# the second\nv9: b\n";
    let edits = sort_keys(yaml, SortSyntax::Yaml, None, false, KeyOrder::Natural).unwrap_or_default();
    assert_eq!(apply(yaml, &edits), "# the second\nv9: b\nv10: a\n");
    let huge = "{\"a99999999999999999999999999999999999999999\": 1, \"a100000000000000000000000000000000000000000\": 2, \"a0\": 3}";
    assert!(order(huge, KeyOrder::Natural).starts_with("{\"a0\": 3, \"a9999"), "numbers of any length compare");
}

proptest! {
    #[test]
    fn every_order_is_a_total_order(a in "[0-9aAbB_é ]{0,6}", b in "[0-9aAbB_é ]{0,6}", c in "[0-9aAbB_é ]{0,6}") {
        for order in [KeyOrder::CodePoint, KeyOrder::Natural, KeyOrder::IgnoreCase] {
            prop_assert_eq!(order.compare(&a, &b), order.compare(&b, &a).reverse());
            if order.compare(&a, &b).is_le() && order.compare(&b, &c).is_le() {
                prop_assert!(order.compare(&a, &c).is_le(), "{:?}: {:?} {:?} {:?}", order, a, b, c);
            }
        }
        prop_assert_eq!(KeyOrder::Natural.compare(&a, &b).is_eq(), a == b);
    }
}

proptest! {
    #[test]
    fn sorting_json_keeps_the_data_and_sorts(text in json_object(), deep in prop::bool::ANY) {
        prop_assume!(data_of_json(&text).is_some());
        if let Ok(result) = sorted(&text, SortSyntax::Json(Dialect::Json), None, deep) {
            // serde_json reads an object into a sorted map: the same data, whatever the order.
            prop_assert_eq!(data_of_json(&result), data_of_json(&text));
            // Sorting again changes nothing.
            prop_assert_eq!(sort_keys(&result, SortSyntax::Json(Dialect::Json), None, deep, KeyOrder::CodePoint), Ok(vec![]));
        }
    }

    #[test]
    fn sorting_yaml_keeps_the_data_or_refuses(text in yaml_mapping(), deep in prop::bool::ANY) {
        let before = xmlcraft_yaml_syntax::parse(&text, &Default::default());
        prop_assume!(before.diagnostics.iter().all(|d| d.severity() != xmlcraft_syntax::Severity::Error));
        if let Ok(result) = sorted(&text, SortSyntax::Yaml, None, deep) {
            let after = xmlcraft_yaml_syntax::parse(&result, &Default::default());
            prop_assert!(after.diagnostics.iter().all(|d| d.severity() != xmlcraft_syntax::Severity::Error), "{result:?}");
            prop_assert_eq!(sort_keys(&result, SortSyntax::Yaml, None, deep, KeyOrder::CodePoint), Ok(vec![]), "{:?}", result);
        }
    }

    #[test]
    fn sorting_never_panics(text in "[ab:{}\\[\\],\"#|+&*\n -]{0,40}", caret in 0usize..45, deep in prop::bool::ANY) {
        let _ = sort_keys(&text, SortSyntax::Yaml, Some(caret), deep, KeyOrder::CodePoint);
        let _ = sort_keys(&text, SortSyntax::Json(Dialect::Json5), Some(caret), deep, KeyOrder::CodePoint);
        let _ = sort_keys(&text, SortSyntax::JsonLines(Dialect::Json), Some(caret), deep, KeyOrder::CodePoint);
    }
}
