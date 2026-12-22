//! Reading and writing object container files, with the encodings of the specification's own examples.

use proptest::prelude::*;
use xmlcraft_avro::{MAGIC, read, write};

/// The zig-zag encoding of a number.
fn long(n: i64) -> Vec<u8> {
    let mut rest = ((n << 1) ^ (n >> 63)) as u64;
    let mut out = Vec::new();
    while rest >= 0x80 {
        out.push((rest & 0x7f) as u8 | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
    out
}

fn string(s: &[u8]) -> Vec<u8> {
    [long(s.len() as i64), s.to_vec()].concat()
}

const SYNC: [u8; 16] = *b"0123456789abcdef";

/// A file of the schema with these blocks (how many records, and their bytes), not compressed.
fn file(schema: &str, blocks: &[(i64, Vec<u8>)]) -> Vec<u8> {
    let mut out = [MAGIC.to_vec(), long(1), string(b"avro.schema"), string(schema.as_bytes()), long(0), SYNC.to_vec()].concat();
    for (count, data) in blocks {
        out.extend([long(*count), string(data), SYNC.to_vec()].concat());
    }
    out
}

const RECORD: &str = r#"{"type": "record", "name": "test", "fields": [{"name": "a", "type": "long"}, {"name": "b", "type": "string"}]}"#;

#[test]
fn the_examples_of_the_specification_are_read() {
    // "the value 3 … 27 … "foo"": 36 06 66 6f 6f.
    let container = read(&file(RECORD, &[(1, vec![0x36, 0x06, 0x66, 0x6f, 0x6f])])).expect("reads");
    assert_eq!(container.text().lines().nth(1), Some(r#"{"a": 27, "b": "foo"}"#));
    for (n, bytes) in [(0, vec![0x00]), (-1, vec![0x01]), (1, vec![0x02]), (-64, vec![0x7f]), (64, vec![0x80, 0x01])] {
        assert_eq!(long(n), bytes);
        assert_eq!(read(&file("\"long\"", &[(1, bytes)])).expect("reads").text().lines().nth(1), Some(n.to_string().as_str()));
    }
    let array = read(&file(r#"{"type": "array", "items": "long"}"#, &[(1, vec![0x04, 0x06, 0x36, 0x00])])).expect("reads");
    assert_eq!(array.text().lines().nth(1), Some("[3, 27]"));
    let union = read(&file(r#"["null", "string"]"#, &[(2, vec![0x00, 0x02, 0x02, 0x61])])).expect("reads");
    assert_eq!(union.text().lines().skip(1).collect::<Vec<_>>(), ["null", r#"{"string": "a"}"#]);
}

const ALL: &str = r#"{"avro.schema": {"type": "record", "name": "All", "namespace": "n", "fields": [{"name": "nothing", "type": "null"}, {"name": "yes", "type": "boolean"}, {"name": "int", "type": "int"}, {"name": "long", "type": "long"}, {"name": "float", "type": "float"}, {"name": "double", "type": "double"}, {"name": "bytes", "type": "bytes"}, {"name": "text", "type": "string"}, {"name": "list", "type": {"type": "array", "items": "int"}}, {"name": "map", "type": {"type": "map", "values": "double"}}, {"name": "either", "type": ["null", {"type": "enum", "name": "Colour", "symbols": ["RED", "GREEN"]}]}, {"name": "hash", "type": {"type": "fixed", "name": "Hash", "size": 2}}, {"name": "when", "type": {"type": "long", "logicalType": "timestamp-millis"}}, {"name": "next", "type": ["null", "All"]}]}, "avro.codec": "deflate", "written.by": "hand"}
{"nothing": null, "yes": true, "int": -2147483648, "long": 9223372036854775807, "float": 1.5, "double": -0.0, "bytes": "\u0000ÿ", "text": "a\nb \"c\" é", "list": [1, 2], "map": {"x": "NaN", "y": 1e300}, "either": {"n.Colour": "GREEN"}, "hash": "ab", "when": 0, "next": {"n.All": {"nothing": null, "yes": false, "int": 0, "long": 0, "float": "Infinity", "double": "-Infinity", "bytes": "", "text": "", "list": [], "map": {}, "either": null, "hash": "cd", "when": 1, "next": null}}}
"#;

#[test]
fn every_type_is_written_and_read_back_and_an_unchanged_text_gives_the_same_bytes() {
    let bytes = write(ALL, None).expect("writes");
    let container = read(&bytes).expect("reads");
    // (The text is shown with U+0000 escaped, as it was written here.)
    assert_eq!(container.text(), ALL);
    assert_eq!(write(container.text(), Some(&container)).expect("writes"), bytes);
}

#[test]
fn a_block_nobody_edited_keeps_its_bytes() {
    // Two blocks, the second with a length written longer than it needs to be: encoding it again would change it.
    let long_way = vec![0x02, 0x82, 0x00, b'x'];
    let bytes = file(RECORD, &[(1, vec![0x02, 0x02, b'a']), (1, long_way.clone())]);
    let container = read(&bytes).expect("reads");
    let edited = container.text().replace(r#"{"a": 1, "b": "a"}"#, r#"{"a": 5, "b": "a"}"#);
    let written = write(&edited, Some(&container)).expect("writes");
    let expected = file(RECORD, &[(1, vec![0x0a, 0x02, b'a']), (1, long_way.clone())]);
    assert_eq!(written, expected);
    // A record added between them is a block of its own; taken away again, the file is as it was.
    let added = container.text().replace("\"a\"}\n", "\"a\"}\n{\"a\": 0, \"b\": \"\"}\n");
    assert_eq!(write(&added, Some(&container)).expect("writes"), file(RECORD, &[(1, vec![0x02, 0x02, b'a']), (1, vec![0, 0]), (1, long_way)]));
    // A file that is known by the text it was written from is written again as it is, however its lines are spaced.
    let spaced = container.text().replace(r#"{"a": 1, "b": "a"}"#, "\n{\"a\":1,\"b\":\"a\"}");
    let written = write(&spaced, Some(&container)).expect("writes");
    let known = read(&written).expect("reads").with_text(spaced.clone());
    assert_eq!(write(&format!("{spaced}\n"), Some(&known)).expect("writes"), written);
    // Under another schema every record is encoded again.
    let renamed = container.text().replace("\"test\"", "\"other\"");
    let again = read(&write(&renamed, Some(&container)).expect("writes")).expect("reads");
    assert_eq!(again.text(), renamed);
}

#[test]
fn what_does_not_fit_the_schema_is_refused_with_its_line() {
    let header = format!("{{\"avro.schema\": {RECORD}}}\n{{\"a\": 1, \"b\": \"x\"}}\n");
    for (record, why) in [
        ("{\"a\": \"1\", \"b\": \"x\"}", "a: a whole number is expected"),
        ("{\"a\": 1}", "the field b is missing"),
        ("{\"a\": 1, \"b\": \"x\", \"c\": 2}", "the record has no field c"),
        ("{\"a\": 1, \"b\": \"x\", \"b\": \"y\"}", "a field is there twice"),
        ("{\"a\": 1.5, \"b\": \"x\"}", "1.5 is not a long"),
        ("[", "not JSON"),
    ] {
        let error = write(&format!("{header}{record}\n"), None).expect_err(record);
        assert_eq!(error.line, Some(3), "{record}: {error}");
        assert!(error.message.contains(why), "{record}: {error}");
    }
    for (text, why) in [
        ("", "the first line"),
        ("{\"a\": 1}", "has no schema"),
        ("{\"avro.schema\": \"Nothing\"}", "does not declare"),
        ("{\"avro.schema\": \"long\", \"avro.codec\": \"snappy\"}", "not supported"),
    ] {
        let error = write(text, None).expect_err(text);
        assert!(error.message.contains(why), "{text:?}: {error}");
    }
}

#[test]
fn a_file_that_asks_for_too_much_is_refused() {
    // A billion nulls take no bytes, and nor does a record that holds itself.
    for (schema, block) in [
        (r#"{"type": "array", "items": "null"}"#, (1, [long(1_000_000_000), long(0)].concat())),
        ("\"null\"", (i64::MAX, Vec::new())),
        (r#"{"type": "record", "name": "R", "fields": [{"name": "r", "type": "R"}]}"#, (1, Vec::new())),
    ] {
        assert!(read(&file(schema, &[block])).is_err(), "{schema}");
    }
    assert!(read(b"not avro").is_err());
}

proptest! {
    /// A file that was cut or changed is refused or read, and never crashes.
    #[test]
    fn a_damaged_file_does_not_crash(at in 0usize..4000, byte in any::<u8>(), cut in 0usize..4000) {
        let mut bytes = write(ALL, None).expect("writes");
        let place = at % bytes.len();
        bytes[place] = byte;
        bytes.truncate(1 + cut % bytes.len());
        if let Ok(container) = read(&bytes) {
            let _ = write(container.text(), None);
        }
    }

    #[test]
    fn any_records_survive_bytes_and_text(records in proptest::collection::vec((any::<i64>(), ".*"), 0..50)) {
        let mut text = format!("{{\"avro.schema\": {RECORD}, \"avro.codec\": \"deflate\"}}\n");
        for (a, b) in &records {
            let b = serde_free_string(b);
            text.push_str(&format!("{{\"a\": {a}, \"b\": {b}}}\n"));
        }
        let bytes = write(&text, None).expect("writes");
        let container = read(&bytes).expect("reads");
        prop_assert_eq!(container.text().lines().count(), records.len() + 1);
        prop_assert_eq!(write(container.text(), Some(&container)).expect("writes"), bytes);
    }
}

/// A JSON string.
fn serde_free_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
