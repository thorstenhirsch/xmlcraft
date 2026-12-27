//! The outline of a document: each path, how often it occurs and one value it has. Enough to write a query or a transformation
//! against, and far less than the document.

use std::collections::HashMap;
use std::fmt::Write as _;

use xmlcraft_json_syntax::{Data, Dialect, Options as JsonOptions, Value};
use xmlcraft_syntax::parse;
use xmlcraft_xsd::dom;

/// The most paths listed.
pub const MAX_PATHS: usize = 200;
/// The most characters of an example value.
const MAX_VALUE_CHARS: usize = 40;

struct Entry {
    path: String,
    count: usize,
    example: Option<String>,
}

fn example(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut short: String = value.chars().take(MAX_VALUE_CHARS).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if short.len() < value.len() {
        short.push('…');
    }
    Some(short)
}

/// The paths met so far, in the order they were first met.
#[derive(Default)]
struct Outline {
    entries: Vec<Entry>,
    known: HashMap<String, usize>,
    left_out: bool,
}

impl Outline {
    fn note(&mut self, path: &str, value: &str) {
        match self.known.get(path) {
            Some(at) => {
                if let Some(entry) = self.entries.get_mut(*at) {
                    entry.count = entry.count.saturating_add(1);
                    if entry.example.is_none() {
                        entry.example = example(value);
                    }
                }
            }
            None if self.entries.len() < MAX_PATHS => {
                self.known.insert(path.to_owned(), self.entries.len());
                self.entries.push(Entry { path: path.to_owned(), count: 1, example: example(value) });
            }
            None => self.left_out = true,
        }
    }

    /// One path to a line, after what `out` already says.
    fn written(&self, mut out: String) -> String {
        for entry in &self.entries {
            // Writing to a String does not fail.
            let _ = write!(out, "{} ({})", entry.path, entry.count);
            if let Some(value) = &entry.example {
                let _ = write!(out, " \"{value}\"");
            }
            out.push('\n');
        }
        if self.left_out {
            out.push_str("… and more\n");
        }
        out
    }
}

/// The outline of the XML `text`, one path to a line, with the namespaces its names are in first.
pub fn shape(text: &str) -> String {
    let tree = dom::build(&parse(text).syntax());
    let mut outline = Outline::default();
    let mut paths: Vec<String> = Vec::with_capacity(tree.elements.len());
    let mut namespaces: Vec<(String, String)> = Vec::new();
    for element in &tree.elements {
        // Elements come in document order, so a parent's path is there already.
        let above = element.parent.and_then(|p| paths.get(p)).map(String::as_str).unwrap_or_default();
        let path = format!("{above}/{}", element.qname);
        let leaf = element.children.is_empty();
        outline.note(&path, if leaf { &element.text } else { "" });
        for attribute in &element.attrs {
            outline.note(&format!("{path}/@{}", attribute.qname), &attribute.value);
        }
        if let Some(namespace) = element.namespace.as_deref() {
            let prefix = element.qname.split_once(':').map_or("", |(prefix, _)| prefix).to_owned();
            if namespaces.len() < MAX_PATHS && !namespaces.iter().any(|(p, n)| *p == prefix && n == namespace) {
                namespaces.push((prefix, namespace.to_owned()));
            }
        }
        paths.push(path);
    }
    let mut out = String::new();
    for (prefix, namespace) in &namespaces {
        let named = if prefix.is_empty() { "names without a prefix".to_owned() } else { format!("{prefix}:") };
        let _ = writeln!(out, "namespace of {named} {namespace}");
    }
    outline.written(out)
}

/// The outline of the JSON `text`: `$` is the whole, `.name` a member and `[]` the items of an array, each with how often it
/// occurs and, for a simple value, one of them.
pub fn json_shape(text: &str) -> String {
    let read = xmlcraft_json_syntax::parse(text, &JsonOptions { dialect: Dialect::Json5, ..JsonOptions::default() });
    let mut outline = Outline::default();
    // The reader bounds how deep a value nests; this walks it without recursion all the same.
    let mut waiting: Vec<(String, &Value)> = read.root.iter().map(|root| ("$".to_owned(), root)).collect();
    while let Some((path, value)) = waiting.pop() {
        match &value.data {
            Data::Object(members) => {
                outline.note(&path, "");
                waiting.extend(members.iter().rev().map(|m| (format!("{path}.{}", m.key), &m.value)));
            }
            Data::Array(items) => {
                outline.note(&path, "");
                waiting.extend(items.iter().rev().map(|item| (format!("{path}[]"), item)));
            }
            Data::String(string) => outline.note(&path, string),
            Data::Number(number) => outline.note(&path, number),
            Data::Bool(value) => outline.note(&path, if *value { "true" } else { "false" }),
            Data::Null => outline.note(&path, "null"),
        }
    }
    outline.written(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_is_listed_once_with_its_count_and_a_value() {
        let text = "<order date=\"2027-01-01\">\n <item id=\"A\"><qty>2</qty></item>\n <item id=\"B\"><qty> </qty></item>\n</order>";
        assert_eq!(
            shape(text),
            "/order (1)\n/order/@date (1) \"2027-01-01\"\n/order/item (2)\n/order/item/@id (2) \"A\"\n/order/item/qty (2) \"2\"\n"
        );
    }

    #[test]
    fn json_paths_are_listed_the_same_way() {
        let text = r#"{"items": [{"id": "A", "n": 2, "ok": true}, {"id": "B", "n": null}], "note": ""}"#;
        assert_eq!(
            json_shape(text),
            "$ (1)\n$.items (1)\n$.items[] (2)\n$.items[].id (2) \"A\"\n$.items[].n (2) \"2\"\n$.items[].ok (1) \"true\"\n$.note (1)\n"
        );
        let many = format!("[{}]", (0..300).map(|i| format!("{{\"k{i}\": 1}}")).collect::<Vec<_>>().join(","));
        assert!(json_shape(&many).ends_with("… and more\n"));
        assert_eq!(json_shape(""), "");
    }

    #[test]
    fn namespaces_are_named_and_long_values_and_long_documents_are_cut() {
        let long = "é".repeat(100);
        let text = format!("<a:r xmlns:a=\"urn:a\" xmlns=\"urn:d\"><x>{long}</x></a:r>");
        let shown = shape(&text);
        assert!(shown.starts_with("namespace of a: urn:a\nnamespace of names without a prefix urn:d\n"), "{shown}");
        assert!(shown.contains(&format!("/a:r/x (1) \"{}…\"", "é".repeat(MAX_VALUE_CHARS))), "{shown}");
        let many: String = (0..300).map(|i| format!("<e{i}/>")).collect();
        let shown = shape(&format!("<r>{many}</r>"));
        assert_eq!(shown.lines().count(), MAX_PATHS + 1);
        assert!(shown.ends_with("… and more\n"), "{shown}");
        assert_eq!(shape("not xml <"), "");
    }
}
