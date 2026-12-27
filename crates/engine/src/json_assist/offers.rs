//! What the schema offers where the caret is, for the panel beside the text: the members of the object the caret is in, wherever in
//! it the caret is, and the values of the value it is on. Each offer comes with the edits that put it in: the commas, the
//! indentation and the line ending of what is there already.

use std::ops::Range;

use xmlcraft_json::{PropertyHint, SchemaSet};
use xmlcraft_json_syntax::{Data, Segment, Value};
use xmlcraft_text::Edit;

use super::{MAX_SCANNED_BYTES, Role, context_at, one_to_a_line, property_text, roots_at};
use crate::language::Language;

/// How the document is laid out, for what is written into it.
#[derive(Clone, Copy, Debug)]
pub struct Layout<'a> {
    pub eol: &'a str,
    /// One step of indentation.
    pub indent: &'a str,
}

/// The edits that put an offer into the text, and where the caret is after them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    /// Ascending, not overlapping, in the places of the text as it is.
    pub edits: Vec<Edit>,
    pub caret: usize,
}

/// A member the schema declares for an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberOffer {
    pub name: String,
    /// The types the schema says its value has.
    pub types: Vec<String>,
    /// The values the schema lists for it (`enum`, `const`), as JSON text; the first dozen.
    pub values: Vec<String>,
    pub documentation: Option<String>,
    pub required: bool,
    pub deprecated: bool,
    /// The object has it already.
    pub present: bool,
    /// What adds it; none when it is there, or the object cannot be written into (it is not closed).
    pub add: Option<Insertion>,
}

/// A value the schema lists for a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueOffer {
    pub label: String,
    /// Why it is offered: `enum`, `const`, `default`, `example` or `type`.
    pub source: &'static str,
    /// The value is this already.
    pub current: bool,
    pub put: Insertion,
}

/// What the panel has for the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// The object the caret is in, by the name it is the value of (empty for the document itself), and what may be in it.
    pub object: Option<(String, Vec<MemberOffer>)>,
    /// The value at the caret, by its name, and what it may be.
    pub value: Option<(String, Vec<ValueOffer>)>,
}

/// What the schema offers at `offset` of `text`.
pub fn offers(set: &SchemaSet, text: &str, language: Language, offset: usize, layout: &Layout) -> Offers {
    if text.len() > MAX_SCANNED_BYTES || !text.is_char_boundary(offset) {
        return Offers::default();
    }
    let context = context_at(text, language, offset);
    let roots = roots_at(text, language, offset);
    // The one the caret is in; after the last there is (a new line at the end), the last.
    let root = roots.iter().find(|r| r.span.start <= offset && offset <= r.span.end).or_else(|| roots.iter().rfind(|r| r.span.end <= offset));
    let under = root.and_then(|r| r.path_at(offset)).unwrap_or_default();

    let object_path = match &context {
        Some(c) if c.role == Role::Key => Some(c.path.clone()),
        // (Outside every bracket, as when a file has just been opened, it is the document that is told of.)
        _ => root.and_then(|r| innermost_object(r, &under, text, offset).or_else(|| matches!(r.data, Data::Object(_)).then(Vec::new))),
    };
    let object = object_path.and_then(|path| {
        let found = root.and_then(|r| value_at(r, &path)).filter(|v| matches!(v.data, Data::Object(_)));
        let present: Vec<&str> = match (found, &context) {
            (Some(Value { data: Data::Object(members), .. }), _) => members.iter().map(|m| m.key.as_str()).collect(),
            (_, Some(c)) => c.present.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        let hints = set.properties_at(&path, &[]);
        // Nothing to say of an object the schema does not reach.
        if hints.is_empty() && set.describe_at(&path).is_none() {
            return None;
        }
        let offered = hints
            .into_iter()
            .take(super::MAX_COMPLETIONS)
            .map(|hint| {
                let here = present.contains(&hint.name.as_str());
                let add = found.filter(|_| !here).and_then(|object| add_member(text, language, object, &hint, layout));
                let mut of_it = path.clone();
                of_it.push(Segment::Key(hint.name.clone()));
                let mut values = set.describe_at(&of_it).map(|docs| docs.values).unwrap_or_default();
                values.truncate(12);
                MemberOffer {
                    values,
                    present: here,
                    add,
                    name: hint.name,
                    types: hint.types,
                    documentation: hint.description,
                    required: hint.required,
                    deprecated: hint.deprecated,
                }
            })
            .collect();
        Some((name_of(&path), offered))
    });

    let target: Option<(Vec<Segment>, Range<usize>)> = match &context {
        Some(c) if c.role == Role::Value => Some((c.path.clone(), c.replace.clone())),
        _ => root.and_then(|r| {
            let value = value_at(r, &under)?;
            let scalar = !matches!(value.data, Data::Object(_) | Data::Array(_));
            (scalar && value.span.start <= offset && offset <= value.span.end).then(|| (under.clone(), value.span.clone()))
        }),
    };
    let value = target.and_then(|(path, replace)| {
        let now = text.get(replace.clone())?;
        let offered: Vec<ValueOffer> = set
            .values_at(&path)
            .into_iter()
            .take(super::MAX_COMPLETIONS)
            .map(|v| {
                let shown = if language == Language::Yaml { crate::yaml_assist::value_text(&v.text) } else { v.text };
                // (After a colon with nothing behind it, the value needs its space.)
                let space = if replace.is_empty() && text.get(..replace.start).is_some_and(|t| t.ends_with(':')) { " " } else { "" };
                let put = format!("{space}{shown}");
                let caret = replace.start + put.len();
                ValueOffer {
                    current: now == shown,
                    label: shown,
                    source: v.source,
                    put: Insertion { edits: vec![Edit::replace(replace.clone(), put)], caret },
                }
            })
            .collect();
        (!offered.is_empty()).then(|| (name_of(&path), offered))
    });
    Offers { object, value }
}

/// What the value at the end of `path` is called: its name, with the place of an item of a list; empty for the document.
fn name_of(path: &[Segment]) -> String {
    let mut name = String::new();
    for segment in path {
        match segment {
            Segment::Key(key) => name.clone_from(key),
            Segment::Index(i) => name.push_str(&format!("[{i}]")),
        }
    }
    name
}

fn value_at<'v>(root: &'v Value, path: &[Segment]) -> Option<&'v Value> {
    path.iter().try_fold(root, |value, segment| match (&value.data, segment) {
        (Data::Object(members), Segment::Key(k)) => members.iter().rfind(|m| &m.key == k).map(|m| &m.value),
        (Data::Array(items), Segment::Index(i)) => items.get(*i),
        _ => None,
    })
}

/// The path of the innermost object the caret is inside: between its braces, or (a YAML block) from its first name to the end of its
/// last value.
fn innermost_object(root: &Value, under: &[Segment], text: &str, offset: usize) -> Option<Vec<Segment>> {
    let inside = |value: &Value| {
        matches!(value.data, Data::Object(_))
            && if text.get(value.span.start..).is_some_and(|t| t.starts_with('{')) {
                value.span.start < offset && (offset < value.span.end || !text.get(..value.span.end).is_some_and(|t| t.ends_with('}')))
            } else {
                true
            }
    };
    (0..=under.len()).rev().filter_map(|length| under.get(..length)).find(|path| value_at(root, path).is_some_and(inside)).map(<[_]>::to_vec)
}

/// What adds the member `hint` at the end of `object`.
fn add_member(text: &str, language: Language, object: &Value, hint: &PropertyHint, layout: &Layout) -> Option<Insertion> {
    let Data::Object(members) = &object.data else { return None };
    let yaml = language == Language::Yaml;
    let (member, cursor) = if yaml {
        crate::yaml_assist::property_text(&hint.name, &hint.types, hint.default.as_deref(), true)
    } else {
        property_text(&hint.name, &hint.types, hint.default.as_deref(), true)
    };
    // One edit, with the caret `cursor` bytes into the member that follows `before`.
    let one = |range: Range<usize>, before: String, after: &str| {
        let caret = range.start + before.len() + cursor;
        Some(Insertion { edits: vec![Edit::replace(range, format!("{before}{member}{after}"))], caret })
    };
    let flow = text.get(object.span.start..)?.starts_with('{');
    let line_start = |at: usize| text.get(..at).and_then(|t| t.rfind(['\n', '\r'])).map_or(0, |i| i + 1);
    let line_end = |at: usize| text.get(at..).and_then(|t| t.find(['\n', '\r'])).map_or(text.len(), |i| at + i);
    if !flow {
        // A YAML block: a new line after the last, its name under the first name.
        let first = members.first()?;
        let column: String = text.get(line_start(first.key_span.start)..first.key_span.start)?.chars().map(|_| ' ').collect();
        let content = text.get(..object.span.end)?.trim_end().len();
        let at = line_end(content);
        return one(at..at, format!("{}{column}", layout.eol), "");
    }
    let open = object.span.start + 1;
    let close = object.span.end.checked_sub(1)?;
    if close < open || !text.get(close..)?.starts_with('}') {
        return None;
    }
    let indent_of = |at: usize| -> String {
        let line = text.get(line_start(at)..).unwrap_or_default();
        line.chars().take_while(|c| matches!(c, ' ' | '\t')).collect()
    };
    let Some(last) = members.last() else {
        let empty = text.get(open..close)?.trim().is_empty();
        // In a document of one line (or a file with one value to a line) the braces stay on it.
        if yaml || one_to_a_line(text, language) || !text.trim_end().contains(['\n', '\r']) {
            return if empty { one(open..close, String::new(), "") } else { one(open..open, String::new(), ", ") };
        }
        let base = indent_of(object.span.start);
        let before = format!("{}{base}{}", layout.eol, layout.indent);
        return if empty { one(open..close, before, &format!("{}{base}", layout.eol)) } else { one(open..open, before, "") };
    };
    let after_last = last.value.span.end;
    let comma = comma_in(text.get(after_last..close)?).map(|i| after_last + i);
    let key_line = line_start(last.key_span.start);
    let lead = text.get(key_line..last.key_span.start)?;
    if !lead.trim().is_empty() {
        // Several members to a line: the new one follows on it.
        return match comma {
            Some(at) => one(at + 1..at + 1, " ".to_owned(), ""),
            None => one(after_last..after_last, ", ".to_owned(), ""),
        };
    }
    // Under the last one; a comment behind it stays on its line.
    let behind = comma.map_or(after_last, |at| at + 1);
    let end = line_end(behind);
    let at = if end <= close { end } else { behind };
    let before = format!("{}{lead}", layout.eol);
    match comma {
        // A trailing comma is the file's way: keep it.
        Some(_) => one(at..at, before, ","),
        None if at == after_last => one(at..at, format!(",{before}"), ""),
        None => {
            let caret = at + 1 + before.len() + cursor;
            Some(Insertion { edits: vec![Edit::insert(after_last, ","), Edit::insert(at, format!("{before}{member}"))], caret })
        }
    }
}

/// Where the comma is in what follows a value (white space and comments, and a comma the file ends its lists with).
fn comma_in(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            ',' => return Some(i),
            '/' => match chars.peek() {
                Some((_, '/')) => while chars.next_if(|(_, c)| !matches!(c, '\n' | '\r')).is_some() {},
                Some((_, '*')) => {
                    chars.next();
                    let mut star = false;
                    for (_, c) in chars.by_ref() {
                        if star && c == '/' {
                            break;
                        }
                        star = c == '*';
                    }
                }
                _ => return None,
            },
            _ => {}
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use proptest::prelude::*;
    use xmlcraft_text::apply_edits;

    use super::*;
    use crate::language::JsonFlavor;

    const SCHEMA: &str = r##"{"type":"object","required":["name"],"properties":{
        "name":{"type":"string","description":"Who"},
        "role":{"enum":["admin","user"]},
        "tags":{"type":"array","items":{"type":"string"}},
        "home":{"type":"object","properties":{"city":{"type":"string"},"open":{"type":"boolean"}}},
        "count":{"type":"integer","default":1}}}"##;

    const JSON: Language = Language::Json(JsonFlavor::Json);
    const LAYOUT: Layout = Layout { eol: "\n", indent: "  " };

    fn set() -> SchemaSet {
        let read = xmlcraft_json_syntax::parse(SCHEMA, &xmlcraft_json_syntax::Options::default());
        SchemaSet::new(read.root.expect("a schema"), "s.json", xmlcraft_json::Draft::D2020_12, &xmlcraft_json::NoLoader)
    }

    fn at(marked: &str, language: Language, layout: &Layout) -> (String, Offers) {
        let offset = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        let found = offers(&set(), &text, language, offset, layout);
        (text, found)
    }

    /// The text after adding the member `name` offered at the caret, with `|` where the caret is then.
    fn added(marked: &str, language: Language, name: &str) -> String {
        let layout = if marked.contains("\r\n") { Layout { eol: "\r\n", ..LAYOUT } } else { LAYOUT };
        let (text, found) = at(marked, language, &layout);
        let (_, members) = found.object.expect("an object");
        let insertion = members.iter().find(|m| m.name == name).and_then(|m| m.add.clone()).expect("an offer");
        let mut after = apply_edits(&text, &insertion.edits);
        after.insert(insertion.caret, '|');
        after
    }

    #[test]
    fn a_member_is_added_at_the_end_of_the_object_the_caret_is_in_with_the_commas_it_needs() {
        for (before, after) in [
            ("{\n  \"name\": \"a|\"\n}\n", "{\n  \"name\": \"a\",\n  \"role\": |\n}\n"),
            ("{\r\n\t\"name\": \"a\"|\r\n}", "{\r\n\t\"name\": \"a\",\r\n\t\"role\": |\r\n}"),
            // One line stays one line.
            ("{\"name\": \"a\"|}", "{\"name\": \"a\", \"role\": |}"),
            ("{|}", "{\"role\": |}"),
            // An empty object in a document of several lines is opened.
            ("{\n  \"name\": \"a\",\n  \"home\": {|}\n}", "{\n  \"name\": \"a\",\n  \"home\": {\n    \"city\": \"|\"\n  }\n}"),
        ] {
            let name = if after.contains("\"city\"") { "city" } else { "role" };
            assert_eq!(added(before, JSON, name), after, "{before:?}");
        }
        // A comment behind the last value stays behind it, and a trailing comma stays the file's way.
        let jsonc = Language::Json(JsonFlavor::Jsonc);
        assert_eq!(added("{\n  \"name\": \"a\" // who|\n}", jsonc, "role"), "{\n  \"name\": \"a\", // who\n  \"role\": |\n}");
        assert_eq!(added("{\n  \"name\": \"a\", /* , */|\n}", jsonc, "role"), "{\n  \"name\": \"a\", /* , */\n  \"role\": |,\n}");
    }

    #[test]
    fn a_yaml_member_goes_under_the_others() {
        assert_eq!(added("name: a|\n", Language::Yaml, "role"), "name: a\nrole: |\n");
        assert_eq!(added("name: a\nhome:\n  city: x|\n", Language::Yaml, "open"), "name: a\nhome:\n  city: x\n  open: |\n");
        assert_eq!(added("home:\n  city: x\nname: |a\n", Language::Yaml, "count"), "home:\n  city: x\nname: a\ncount: 1|\n");
        assert_eq!(added("home: {city: x|}\n", Language::Yaml, "open"), "home: {city: x, open: |}\n");
    }

    #[test]
    fn the_object_and_the_value_at_the_caret_are_told() {
        let (_, found) = at("{\n  \"name\": \"a\",\n  \"role\": \"ad|min\"\n}", JSON, &LAYOUT);
        let (name, members) = found.object.expect("an object");
        assert_eq!(name, "");
        assert_eq!(
            members.iter().map(|m| (m.name.as_str(), m.present)).collect::<Vec<_>>(),
            [("name", true), ("role", true), ("tags", false), ("home", false), ("count", false)]
        );
        assert!(members[0].required && members[0].add.is_none() && members[0].documentation.as_deref() == Some("Who"));
        assert_eq!(members[1].values, ["\"admin\"", "\"user\""]);
        let (name, values) = found.value.expect("a value");
        assert_eq!(name, "role");
        assert_eq!(values.iter().map(|v| (v.label.as_str(), v.current)).collect::<Vec<_>>(), [("\"admin\"", true), ("\"user\"", false)]);
        // Choosing the other one replaces the value whole, wherever in it the caret was.
        let text = "{\n  \"name\": \"a\",\n  \"role\": \"admin\"\n}";
        assert_eq!(apply_edits(text, &values[1].put.edits), "{\n  \"name\": \"a\",\n  \"role\": \"user\"\n}");

        // An inner object, by its name; a boolean after its colon gets its space.
        let (text, found) = at("{\"home\": {\"open\":|}}", JSON, &LAYOUT);
        assert_eq!(found.object.map(|(name, _)| name).as_deref(), Some("home"));
        let (_, values) = found.value.expect("values");
        let put = values.iter().find(|v| v.label == "true").expect("true");
        assert_eq!(apply_edits(&text, &put.put.edits), "{\"home\": {\"open\": true}}");

        // Before the braces (a file just opened) it is the document's members; nothing where the schema does not reach, nor in an empty
        // file.
        assert_eq!(at("|{\"name\": \"a\"}", JSON, &LAYOUT).1.object.map(|(name, members)| (name, members.len())), Some((String::new(), 5)));
        assert_eq!(at("{\"other\": {|}}", JSON, &LAYOUT).1.object, None);
        assert_eq!(at("|", JSON, &LAYOUT).1, Offers::default());
    }

    #[test]
    fn an_object_that_is_not_closed_lists_but_does_not_add() {
        let (_, found) = at("{\"name\": \"a\", |", JSON, &LAYOUT);
        let (_, members) = found.object.expect("an object");
        assert!(members.iter().all(|m| m.add.is_none()));
    }

    proptest! {
        /// Whatever the text and the caret, the offers' edits fit the text, and adding a member to well-formed JSON gives well-formed JSON.
        #[test]
        fn offers_fit_any_text(text in "[ \n{}\\[\\]:,\"a-z0-9/*é-]{0,60}", at in any::<usize>(), yaml in any::<bool>()) {
            let language = if yaml { Language::Yaml } else { Language::Json(JsonFlavor::Jsonc) };
            let mut offset = at % (text.len() + 1);
            while !text.is_char_boundary(offset) {
                offset -= 1;
            }
            let found = offers(&set(), &text, language, offset, &LAYOUT);
            let members = found.object.iter().flat_map(|(_, m)| m.iter().filter_map(|m| m.add.as_ref()));
            let values = found.value.iter().flat_map(|(_, v)| v.iter().map(|v| &v.put));
            for insertion in members.chain(values) {
                let mut end = 0;
                for edit in &insertion.edits {
                    prop_assert!(edit.range.start >= end && text.get(edit.range.clone()).is_some(), "{insertion:?}");
                    end = edit.range.end;
                }
                let after = apply_edits(&text, &insertion.edits);
                prop_assert!(after.is_char_boundary(insertion.caret) && insertion.caret <= after.len(), "{insertion:?} {after:?}");
            }
        }

        #[test]
        fn a_member_added_to_well_formed_json_leaves_it_well_formed(
            keys in prop::collection::vec("[a-z]{1,3}", 0..4),
            pretty in any::<bool>(),
            at in any::<usize>(),
        ) {
            let object: serde_json::Map<String, serde_json::Value> = keys.into_iter().map(|k| (k, serde_json::json!({ "name": [1, "}"] }))).collect();
            let value = serde_json::Value::Object(object);
            let text = if pretty { serde_json::to_string_pretty(&value).expect("writes") } else { value.to_string() };
            let offset = at % (text.len() + 1);
            let found = offers(&set(), &text, JSON, offset, &LAYOUT);
            for member in found.object.iter().flat_map(|(_, m)| m) {
                if let Some(insertion) = &member.add {
                    let mut after = apply_edits(&text, &insertion.edits);
                    // (A member whose value is still to be typed is completed to check the rest.)
                    if member.types.is_empty() || member.types.iter().any(|t| t == "integer") && member.name != "count" {
                        after.insert(insertion.caret, '0');
                    }
                    prop_assert!(serde_json::from_str::<serde_json::Value>(&after).is_ok(), "{} -> {after:?}", text);
                }
            }
        }
    }
}
