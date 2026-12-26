//! Go to definition for `$ref` (and `$dynamicRef`, `$recursiveRef`) in JSON, JSONC, JSON5, BSON (Extended JSON) and YAML documents
//! (JSON Schema and OpenAPI), for the aliases of YAML, and the JSON Pointer of a place in a data document.
//!
//! A reference is a URI reference. It is resolved against the `$id` in effect where it stands; an address that a `$id` of the document
//! declares is that part of the document. Its fragment is a JSON Pointer (RFC 6901, `#/definitions/x`, with `~0` and `~1`,
//! percent-decoded) or a name that `$anchor`, `$dynamicAnchor` or an old-style `$id` (`#name`) declares. A reference to another
//! document (`other.json#/x`) is read through the resolver: the open documents, the bundled schemas, files (inside the root when the
//! session has one) and, when the session works online, the network, like every other reference of a grammar. Only one hop is
//! resolved, so no cycle can loop.

use std::collections::HashMap;

use xmlcraft_json_syntax::{Data, Dialect, Options, Segment, Value, parse, parse_lines};
use xmlcraft_resolve::{Budget, Request, Resolver, join};
use xmlcraft_text::Buffer;
use xmlcraft_text::encoding::{decode, sniff};

use crate::analysis::MAX_ANALYSED_BYTES;
use crate::language::{JsonFlavor, Language};
use crate::xsd_definition::{Definition, DefinitionKind};

/// The values a text holds (one, or one to a line, or one to a YAML document), as far as they could be read.
fn read_roots(text: &str, language: Language) -> Vec<Value> {
    match language {
        Language::Json(JsonFlavor::Lines) => {
            parse_lines(text, &Options { dialect: Dialect::Json, ..Options::default() }).into_iter().filter_map(|(_, read)| read.root).collect()
        }
        Language::Json(flavor) => parse(text, &Options { dialect: flavor.dialect(), ..Options::default() }).root.into_iter().collect(),
        Language::Bson => match xmlcraft_bson::layout_of_text(text) {
            xmlcraft_bson::Layout::Lines => read_roots(text, Language::Json(JsonFlavor::Lines)),
            xmlcraft_bson::Layout::Single => read_roots(text, Language::Json(JsonFlavor::Json)),
        },
        Language::Yaml => xmlcraft_yaml_syntax::parse(text, &xmlcraft_yaml_syntax::Options::default()).documents,
        Language::Xml | Language::Html | Language::XQuery | Language::Dtd | Language::RelaxNgCompact => Vec::new(),
    }
}

/// The root that holds `offset` and the path to the innermost value at it.
fn path_at(roots: &[Value], offset: usize) -> Option<(&Value, Vec<Segment>)> {
    roots.iter().find_map(|root| root.path_at(offset).map(|path| (root, path)))
}

/// The JSON Pointer (RFC 6901) of the value at `offset` of a JSON, JSONC, JSON5, BSON or YAML document (relative to the line, for
/// JSON Lines, and to the document of a YAML stream), `""` for the root; none for another language, a text that is too large or
/// a place outside every value.
pub fn json_pointer_at(text: &str, language: Language, offset: usize) -> Option<String> {
    if !language.is_data() || text.len() > MAX_ANALYSED_BYTES {
        return None;
    }
    let roots = read_roots(text, language);
    let (_, mut path) = path_at(&roots, offset)?;
    if language == Language::Bson {
        // A type wrapper (`{"$numberInt": "5"}`) is one value: the pointer stops at it.
        if let Some(at) = path.iter().position(|s| matches!(s, Segment::Key(k) if xmlcraft_bson::is_wrapper_name(k))) {
            path.truncate(at);
        }
    }
    Some(pointer_of(&path))
}

/// The pointer for a path: `~` is `~0` and `/` is `~1` in a key.
fn pointer_of(path: &[Segment]) -> String {
    let mut out = String::new();
    for segment in path {
        out.push('/');
        match segment {
            Segment::Index(i) => out.push_str(&i.to_string()),
            Segment::Key(key) => {
                for c in key.chars() {
                    match c {
                        '~' => out.push_str("~0"),
                        '/' => out.push_str("~1"),
                        other => out.push(other),
                    }
                }
            }
        }
    }
    out
}

/// `%41` read as the bytes it stands for; none when a `%` is not followed by two hexadecimal digits or the result is not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        if b == b'%' {
            let digits = text.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            out.push(b);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The parts of a document that have addresses and names of their own.
#[derive(Default)]
struct Ids {
    /// Where each `$id` is: its address, and the path of the object that declares it.
    resources: HashMap<String, Vec<Segment>>,
    /// Where each `$anchor` is: the address it is a name under and the name, and the path of the object that declares it.
    anchors: HashMap<(String, String), Vec<Segment>>,
}

/// The string member `name` of an object.
fn string_of<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    match &value.get(name)?.data {
        Data::String(text) => Some(text),
        _ => None,
    }
}

/// The address in effect inside `value`, when it is `base` around it.
fn base_within(value: &Value, base: &str) -> String {
    match string_of(value, "$id").map(|id| id.split('#').next().unwrap_or_default()) {
        Some(address) if !address.is_empty() => join(base, address),
        _ => base.to_owned(),
    }
}

impl Ids {
    fn of(root: &Value, location: &str) -> Self {
        let mut ids = Self::default();
        ids.walk(root, &mut Vec::new(), location);
        ids
    }

    /// (The reader bounds how deep a value nests, and so how deep this goes.)
    fn walk(&mut self, value: &Value, path: &mut Vec<Segment>, base: &str) {
        match &value.data {
            Data::Object(members) => {
                let inner = base_within(value, base);
                if inner != base {
                    self.resources.entry(inner.clone()).or_insert_with(|| path.clone());
                }
                let old_style = string_of(value, "$id").and_then(|id| id.split_once('#')).map(|(_, name)| name);
                for name in [string_of(value, "$anchor"), string_of(value, "$dynamicAnchor"), old_style].into_iter().flatten() {
                    if !name.is_empty() {
                        self.anchors.entry((inner.clone(), name.to_owned())).or_insert_with(|| path.clone());
                    }
                }
                for member in members {
                    path.push(Segment::Key(member.key.clone()));
                    self.walk(&member.value, path, &inner);
                    path.pop();
                }
            }
            Data::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(Segment::Index(i));
                    self.walk(item, path, base);
                    path.pop();
                }
            }
            _ => {}
        }
    }
}

/// The address in effect at the value `path` leads to from `root`, the document at `location`.
fn base_at(root: &Value, path: &[Segment], location: &str) -> String {
    let mut base = base_within(root, location);
    let mut value = root;
    for segment in path {
        let next = match (segment, &value.data) {
            (Segment::Key(key), Data::Object(_)) => value.get(key),
            (Segment::Index(i), Data::Array(items)) => items.get(*i),
            _ => None,
        };
        let Some(next) = next else { break };
        value = next;
        base = base_within(value, &base);
    }
    base
}

/// The keywords whose value is a reference.
const REFERENCES: &[&str] = &["$ref", "$dynamicRef", "$recursiveRef"];

/// The `&name` that the YAML alias at `offset` stands for.
fn alias_definition(text: &str, location: &str, offset: usize) -> Option<Definition> {
    let place = xmlcraft_yaml_syntax::anchor_of_alias(text, offset)?;
    let selected = text.get(place.clone())?.to_owned();
    let buffer = Buffer::from_text(text);
    let (from, to) = (buffer.position(place.start), buffer.position(place.end));
    Some(Definition {
        kind: DefinitionKind::Reference,
        name: selected.replacen('&', "*", 1),
        selected,
        location: location.to_owned(),
        start: place.start,
        end: place.end,
        line: from.line,
        column: from.col,
        end_line: to.line,
        end_column: to.col,
    })
}

/// Where the `$ref` at `offset` of the document `text` (at `location`, if it has one) points, if there is one there. An `Err` says why a
/// reference there cannot be followed (the file is not available, the pointer names nothing); `Ok(None)` is a place that is no `$ref`.
pub fn definition(language: Language, text: &str, location: &str, offset: usize, resolver: &Resolver) -> Result<Option<Definition>, String> {
    if !language.is_data() {
        return Ok(None);
    }
    if text.len() > MAX_ANALYSED_BYTES {
        return Err("the text is too large to analyse".to_owned());
    }
    if language == Language::Yaml
        && let Some(found) = alias_definition(text, location, offset)
    {
        return Ok(Some(found));
    }
    let roots = read_roots(text, language);
    let Some((root, path)) = path_at(&roots, offset) else { return Ok(None) };
    if !matches!(path.last(), Some(Segment::Key(key)) if REFERENCES.contains(&key.as_str())) {
        return Ok(None);
    }
    let Some(Data::String(reference)) = root.pointer(&pointer_of(&path)).map(|v| &v.data) else { return Ok(None) };
    let (file, fragment) = reference.split_once('#').unwrap_or((reference.as_str(), ""));
    let fragment =
        percent_decode(fragment).ok_or_else(|| format!("the reference {reference} has a % that is not followed by two hexadecimal digits"))?;
    // What the reference names, resolved against the address in effect where it stands.
    let base = base_at(root, &path, location);
    let address = if file.is_empty() { base.clone() } else { join(&base, file) };
    let ids = Ids::of(root, location);
    // A part of this document that declares that address, or the document itself.
    let here = ids
        .resources
        .get(&address)
        .cloned()
        .or_else(|| (file.is_empty() || address == location || address == base_within(root, location)).then(Vec::new));
    // The document the reference is followed in: this one, or the one it names.
    let (target_location, target_text, target_roots, resource, ids) = match here {
        Some(resource) => (location.to_owned(), text.to_owned(), roots.clone(), resource, ids),
        None => {
            // (An `$id` often names an address that nothing is served at: the file as written, next to this one, is tried too.)
            let found = resolver
                .resolve(&Request::uri(&address, location), &mut Budget::default())
                .or_else(|first| resolver.resolve(&Request::uri(file, location), &mut Budget::default()).map_err(|_| first))
                .map_err(|f| f.message)?;
            if found.bytes.len() > MAX_ANALYSED_BYTES {
                return Err(format!("{} is too large to analyse", found.location));
            }
            let decoded = decode(&found.bytes, &sniff(&found.bytes));
            if decoded.lossy {
                return Err(format!("{}: it has bytes that are not valid in its encoding", found.location));
            }
            let kind = match Language::of_name(&found.location) {
                Language::Yaml => Language::Yaml,
                // (Comments and trailing commas are read, as for a schema: editors allow them.)
                _ => Language::Json(JsonFlavor::Json5),
            };
            let target_roots = read_roots(&decoded.text, kind);
            let ids = target_roots.first().map(|r| Ids::of(r, &found.location)).unwrap_or_default();
            let resource = ids.resources.get(&address).cloned().unwrap_or_default();
            (found.location, decoded.text, target_roots, resource, ids)
        }
    };
    let Some(target_root) = target_roots.first() else { return Err(format!("{} holds no value", shown(&target_location))) };
    let target = if fragment.is_empty() || fragment.starts_with('/') {
        format!("{}{fragment}", pointer_of(&resource))
    } else {
        let under = base_at(target_root, &resource, &target_location);
        let Some(at) = ids.anchors.get(&(under, fragment.clone())) else {
            return Err(format!("the reference {reference} names the anchor {fragment}, which {} does not declare", shown(&target_location)));
        };
        pointer_of(at)
    };
    let (start, end) = if target.is_empty() {
        (target_root.span.start, target_root.span.start)
    } else {
        let Some(place) = target_root.span_of_pointer(&target) else {
            return Err(format!("the reference {reference} points to {target}, which does not exist in {}", shown(&target_location)));
        };
        inside_quotes(&target_text, place)
    };
    let selected = target_text.get(start..end).unwrap_or_default().to_owned();
    let buffer = Buffer::from_text(&target_text);
    let (from, to) = (buffer.position(start), buffer.position(end));
    Ok(Some(Definition {
        kind: DefinitionKind::Reference,
        name: reference.clone(),
        selected,
        location: target_location,
        start,
        end,
        line: from.line,
        column: from.col,
        end_line: to.line,
        end_column: to.col,
    }))
}

fn shown(location: &str) -> &str {
    if location.is_empty() { "this document" } else { location }
}

/// A key's place without its quotes (a value's place stays as it is).
fn inside_quotes(text: &str, place: std::ops::Range<usize>) -> (usize, usize) {
    let Some(slice) = text.get(place.clone()) else { return (place.start, place.start) };
    for quote in ['"', '\''] {
        if slice.len() >= 2 && slice.starts_with(quote) && slice.ends_with(quote) {
            return (place.start + 1, place.end - 1);
        }
    }
    (place.start, place.end)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use xmlcraft_resolve::{Buffers, Environment, FileAccess, FixedClock, Policy};

    use super::*;

    struct Files(HashMap<String, Vec<u8>>);

    impl FileAccess for Files {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    struct NoBuffers;

    impl Buffers for NoBuffers {
        fn text(&self, _: &str) -> Option<Arc<str>> {
            None
        }
    }

    fn resolver(files: &[(&str, &str)]) -> Resolver {
        let files = Files(files.iter().map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec())).collect());
        let env = Environment { buffers: Arc::new(NoBuffers), files: Arc::new(files), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
    }

    const JSON: Language = Language::Json(JsonFlavor::Json);

    /// The definition of the reference whose text contains `needle` (the place is inside it).
    fn go(language: Language, text: &str, needle: &str, files: &[(&str, &str)]) -> Result<Option<Definition>, String> {
        let at = text.find(needle).expect("the needle") + 1;
        definition(language, text, "/w/a.json", at, &resolver(files))
    }

    #[test]
    fn anchors_and_ids_are_followed_inside_the_document() {
        let text = r##"{
  "$id": "https://example.com/schemas/root.json",
  "$defs": {
    "pet": {"$anchor": "pet", "type": "object"},
    "tag": {"$id": "tag.json", "$defs": {"name": {"$anchor": "name"}, "inner": {"$ref": "#name"}}},
    "old": {"$id": "#older"},
    "dyn": {"$dynamicAnchor": "node"}
  },
  "a": {"$ref": "#pet"},
  "b": {"$ref": "tag.json"},
  "c": {"$ref": "https://example.com/schemas/tag.json#name"},
  "d": {"$ref": "tag.json#/$defs/name"},
  "e": {"$ref": "#older"},
  "f": {"$dynamicRef": "#node"},
  "g": {"$ref": "root.json#pet"},
  "h": {"$ref": "#name"}
}"##;
        // What the reference written as `reference` selects.
        let at = |reference: &str| {
            // (The last of the same text: an `$id` may be written like the reference to it.)
            let written = format!("ef\": \"{reference}\"}}");
            let at = text.rfind(&written).expect("written") + 1;
            definition(JSON, text, "/w/a.json", at, &resolver(&[])).map(|found| found.expect("a reference").selected)
        };
        for (reference, selected) in [("#pet", "pet"), ("tag.json", "tag"), ("#older", "old"), ("#node", "dyn"), ("root.json#pet", "pet")] {
            assert_eq!(at(reference).as_deref(), Ok(selected), "{reference}");
        }
        assert_eq!(at("https://example.com/schemas/tag.json#name").as_deref(), Ok("name"));
        assert_eq!(at("tag.json#/$defs/name").as_deref(), Ok("name"));
        // A name belongs to the part that declares it: inside tag.json, `#name` is found; outside it, it is not.
        assert!(at("#name").expect_err("not under the root").contains("does not declare"));
        let inner = text.find("\"inner\": {\"$ref\": \"#name").expect("there") + "\"inner\": {\"$ref\": \"".len();
        let found = definition(JSON, text, "/w/a.json", inner, &resolver(&[])).expect("runs").expect("found");
        assert_eq!(found.selected, "name");
    }

    #[test]
    fn a_reference_to_an_id_of_another_document_and_its_anchor_are_followed() {
        let other = r##"{"$id": "https://example.com/other", "$defs": {"x": {"$anchor": "here"}}}"##;
        let text = r##"{"a": {"$ref": "other.json#here"}}"##;
        let found = go(JSON, text, "other.json#here", &[("/w/other.json", other)]).expect("runs").expect("found");
        assert_eq!((found.location.as_str(), found.selected.as_str()), ("/w/other.json", "x"));
        // The address the root declares is not served: the file as written next to the document is.
        let based = r##"{"$id": "https://example.com/s/root.json", "a": {"$ref": "other.json#here"}}"##;
        let found = go(JSON, based, "other.json#here", &[("/w/other.json", other)]).expect("runs").expect("found");
        assert_eq!(found.location, "/w/other.json");
    }

    #[test]
    fn a_yaml_alias_goes_to_its_anchor() {
        let yaml = "base: &base\n  a: 1\nuse:\n  <<: *base\n";
        let found = go(Language::Yaml, yaml, "*base", &[]).expect("runs").expect("found");
        assert_eq!((found.selected.as_str(), found.name.as_str(), found.line), ("&base", "*base", 0));
    }

    #[test]
    fn a_local_reference_goes_to_the_key_of_its_target() {
        let text = r##"{"definitions": {"pet": {"type": "object"}}, "properties": {"p": {"$ref": "#/definitions/pet"}}}"##;
        let found = go(JSON, text, "#/definitions/pet", &[]).expect("runs").expect("a definition");
        assert_eq!(found.selected, "pet");
        assert_eq!(text.get(found.start..found.end), Some("pet"), "the key without its quotes");
        assert_eq!((found.kind, found.name.as_str(), found.location.as_str()), (DefinitionKind::Reference, "#/definitions/pet", "/w/a.json"));
        assert_eq!((found.line, found.column), (0, text.find("pet").expect("key")));
        // The place may also be on the name `$ref`.
        let on_name = go(JSON, text, "$ref", &[]).expect("runs").expect("a definition");
        assert_eq!(on_name.start, found.start);
    }

    #[test]
    fn pointer_segments_are_unescaped_and_percent_decoded_and_array_items_are_found() {
        let text = r##"{"a/b": {"c~d": {"e f": 1}}, "list": [{"x": 1}, {"y": 2}], "r1": {"$ref": "#/a~1b/c~0d/e%20f"}, "r2": {"$ref": "#/list/1"}}"##;
        let found = go(JSON, text, "#/a~1b", &[]).expect("runs").expect("found");
        assert_eq!(found.selected, "e f");
        let item = go(JSON, text, "#/list/1", &[]).expect("runs").expect("found");
        assert_eq!(item.selected, "{\"y\": 2}", "an array item is selected as a whole");
        // The whole document.
        let whole = r##"{"self": {"$ref": "#"}}"##;
        let root = go(JSON, whole, "\"#\"", &[]).expect("runs").expect("found");
        assert_eq!((root.start, root.end), (0, 0));
    }

    #[test]
    fn yaml_references_are_followed_and_so_are_the_ones_of_other_documents() {
        let yaml = "components:\n  schemas:\n    Pet:\n      type: object\npaths:\n  /p:\n    get:\n      schema:\n        $ref: '#/components/schemas/Pet'\n";
        let found = go(Language::Yaml, yaml, "#/components", &[]).expect("runs").expect("found");
        assert_eq!(found.selected, "Pet");
        assert_eq!(yaml.get(found.start..found.end), Some("Pet"));
        // A file next to the document, JSON or YAML, read through the resolver.
        let text = r##"{"x": {"$ref": "defs.json#/shared/id"}, "y": {"$ref": "other.yaml#/k"}}"##;
        let files = [("/w/defs.json", "{\"shared\": {\"id\": {\"type\": \"string\"}}}"), ("/w/other.yaml", "k: 1\n")];
        let other = go(JSON, text, "defs.json", &files).expect("runs").expect("found");
        assert_eq!((other.location.as_str(), other.selected.as_str()), ("/w/defs.json", "id"));
        let yaml_file = go(JSON, text, "other.yaml", &files).expect("runs").expect("found");
        assert_eq!((yaml_file.location.as_str(), yaml_file.selected.as_str()), ("/w/other.yaml", "k"));
    }

    #[test]
    fn what_cannot_be_followed_says_why_and_a_place_that_is_no_reference_is_none() {
        let text =
            r##"{"a": 1, "r": {"$ref": "#/nothing/here"}, "f": {"$ref": "missing.json#/x"}, "n": {"$ref": "#anchor"}, "p": {"$ref": "#/a%zz"}}"##;
        let why = go(JSON, text, "#/nothing", &[]).expect_err("no such pointer");
        assert!(why.contains("#/nothing/here") && why.contains("does not exist"), "{why}");
        let file = go(JSON, text, "missing.json", &[]).expect_err("no such file");
        assert!(file.contains("missing.json"), "{file}");
        assert!(go(JSON, text, "#anchor", &[]).expect_err("anchors").contains("anchor"));
        assert!(go(JSON, text, "#/a%zz", &[]).expect_err("bad escape").contains('%'));
        // Not a $ref: a plain string, a number, a key, outside any value.
        for place in ["\"a\"", "1,", "\"r\""] {
            assert_eq!(go(JSON, text, place, &[]), Ok(None), "{place}");
        }
        assert_eq!(definition(JSON, text, "", text.len() + 5, &resolver(&[])), Ok(None));
        assert_eq!(definition(Language::Xml, "<a/>", "", 1, &resolver(&[])), Ok(None));
    }

    #[test]
    fn a_reference_to_a_reference_is_one_hop_and_a_cycle_does_not_loop() {
        let text = r##"{"a": {"$ref": "#/b"}, "b": {"$ref": "#/a"}}"##;
        let first = go(JSON, text, "#/b", &[]).expect("runs").expect("found");
        assert_eq!(first.selected, "b");
        let second = go(JSON, text, "#/a", &[]).expect("runs").expect("found");
        assert_eq!(second.selected, "a");
    }

    #[test]
    fn large_and_odd_documents_are_bounded() {
        let big = format!("{{\"a\": [{}], \"r\": {{\"$ref\": \"#/a/0\"}}}}", "0,".repeat(200_000) + "0");
        let at = big.find("#/a/0").expect("the reference");
        let found = definition(JSON, &big, "", at, &resolver(&[])).expect("runs").expect("found");
        assert_eq!(found.selected, "0");
        // Deep nesting is bounded by the reader, a broken text still answers.
        let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
        assert!(definition(JSON, &deep, "", 10, &resolver(&[])).is_ok());
        assert!(definition(Language::Yaml, "a: [1\n", "", 3, &resolver(&[])).is_ok());
        for text in ["", "{", "{\"$ref\":", "{\"$ref\": 5}", "{\"$ref\": \"é#/ü\"}", "[{\"$ref\": \"#/0\"}]"] {
            for at in 0..=text.len() {
                if text.is_char_boundary(at) {
                    let _ = definition(JSON, text, "", at, &resolver(&[]));
                }
            }
        }
    }

    #[test]
    fn the_pointer_of_a_place_escapes_keys_and_counts_items() {
        let text = "{\"a/b\": [10, {\"c~d\": true}], \"e\": null}";
        let at = |needle: &str| text.find(needle).expect("needle");
        assert_eq!(json_pointer_at(text, JSON, at("10")).as_deref(), Some("/a~1b/0"));
        assert_eq!(json_pointer_at(text, JSON, at("true")).as_deref(), Some("/a~1b/1/c~0d"));
        assert_eq!(json_pointer_at(text, JSON, at("\"c~d\"")).as_deref(), Some("/a~1b/1/c~0d"), "a name is its value's place");
        assert_eq!(json_pointer_at(text, JSON, 0).as_deref(), Some(""), "the root is the empty pointer");
        assert_eq!(json_pointer_at(text, JSON, text.len() + 1), None);
        let yaml = "a:\n  - x: 1\n    y: [2, 3]\n";
        assert_eq!(json_pointer_at(yaml, Language::Yaml, yaml.find('3').expect("3")).as_deref(), Some("/a/0/y/1"));
        let lines = "{\"a\": 1}\n{\"b\": [7]}\n";
        assert_eq!(json_pointer_at(lines, Language::Json(JsonFlavor::Lines), lines.find('7').expect("7")).as_deref(), Some("/b/0"));
        assert_eq!(json_pointer_at("<a/>", Language::Xml, 1), None);
        // BSON's text is Extended JSON: the pointer is the one of the text.
        assert_eq!(json_pointer_at("{\"n\": {\"$numberInt\": \"5\"}}", Language::Bson, 20).as_deref(), Some("/n"));
    }
}
