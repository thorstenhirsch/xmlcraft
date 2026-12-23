//! What a driver tells the XSD validator, worked out from what is written: the namespace declarations in scope, the expanded names, and
//! the values of attributes and the text as XML reads them. The driver over a syntax tree (`xsd_document`) and the one over a text read
//! in pieces (`xsd_stream`) both feed the validator through this, so they cannot differ in what they say of the same document.

use std::borrow::Cow;
use std::ops::Range;

use xmlcraft_datatypes::NamespaceContext;
use xmlcraft_syntax::char_ref_value;
use xmlcraft_xsd::model::QName;

use crate::xsd_validator::{XsdAttribute, XsdValidator};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// The namespace declarations in scope: the innermost last. An empty namespace name undeclares the default namespace.
#[derive(Default)]
pub(crate) struct Scope(pub(crate) Vec<(Option<String>, String)>);

impl NamespaceContext for Scope {
    fn resolve(&self, prefix: Option<&str>) -> Option<String> {
        if prefix == Some("xml") {
            return Some(XML_NAMESPACE.to_owned());
        }
        let found = self.0.iter().rev().find(|(p, _)| p.as_deref() == prefix).map(|(_, uri)| uri.clone());
        found.filter(|uri| !uri.is_empty())
    }

    fn in_scope(&self) -> Vec<(Option<String>, String)> {
        let mut out: Vec<(Option<String>, String)> = Vec::new();
        for (prefix, uri) in self.0.iter().rev() {
            if !out.iter().any(|(p, _)| p == prefix) {
                out.push((prefix.clone(), uri.clone()));
            }
        }
        out.retain(|(prefix, uri)| !uri.is_empty() && prefix.as_deref() != Some("xml"));
        out
    }
}

impl Scope {
    /// The expanded name of an element (an unprefixed one is in the default namespace) or of an attribute (an unprefixed one is in
    /// none). A prefix that is not declared leaves the name as written, in no namespace; that is a mistake of the namespaces, not of
    /// the schema, and it is reported elsewhere.
    pub(crate) fn expand(&self, written: &str, default_namespace: bool) -> QName {
        match written.split_once(':') {
            Some((prefix, local)) => match self.resolve(Some(prefix)) {
                Some(namespace) => QName { namespace: Some(namespace), local: local.to_owned() },
                None => QName { namespace: None, local: written.to_owned() },
            },
            None => QName { namespace: if default_namespace { self.resolve(None) } else { None }, local: written.to_owned() },
        }
    }
}

/// An attribute of a start tag as it is written.
pub(crate) struct Written<'a> {
    pub name: &'a str,
    /// The text between the quotes (of a value without quotes, which is not well-formed, all of it).
    pub inner: &'a str,
    /// The whole attribute.
    pub range: Range<usize>,
}

/// The text between the quotes of an attribute value written as `text` (a value without quotes is read as written).
pub(crate) fn unquoted(text: &str) -> &str {
    match (text.chars().next(), text.chars().last()) {
        (Some(open @ ('"' | '\'')), Some(close)) if open == close && text.len() >= 2 => text.get(1..text.len() - 1).unwrap_or_default(),
        _ => text,
    }
}

/// The validator and the namespaces in scope where it has come to.
pub(crate) struct Feeder<'s> {
    pub(crate) validator: XsdValidator<'s>,
    scope: Scope,
    /// For each open element, how many namespace declarations it made.
    declared: Vec<usize>,
}

impl<'s> Feeder<'s> {
    pub(crate) fn new(validator: XsdValidator<'s>) -> Self {
        Self { validator, scope: Scope::default(), declared: Vec::new() }
    }

    /// A start tag: its name, where it is written, and its attributes, the namespace declarations among them.
    pub(crate) fn start_element(&mut self, name: &str, name_range: Range<usize>, written: &[Written<'_>]) {
        let mut attributes: Vec<(&str, String, Range<usize>)> = Vec::new();
        let mut declared = 0;
        for attribute in written {
            let value = attribute_value(attribute.inner);
            match attribute.name {
                "xmlns" => {
                    self.scope.0.push((None, value));
                    declared += 1;
                }
                other => match other.strip_prefix("xmlns:") {
                    Some(prefix) => {
                        self.scope.0.push((Some(prefix.to_owned()), value));
                        declared += 1;
                    }
                    None => attributes.push((other, value, attribute.range.clone())),
                },
            }
        }
        let attributes: Vec<XsdAttribute<'_>> = attributes
            .iter()
            .map(|(name, value, range)| XsdAttribute { name: self.scope.expand(name, false), shown: name, value, range: range.clone() })
            .collect();
        let expanded = self.scope.expand(name, true);
        self.validator.start_element(&expanded, name, name_range, &attributes, &self.scope);
        self.declared.push(declared);
    }

    /// A run of text in the open element, as written.
    pub(crate) fn text(&mut self, written: &str, range: Range<usize>) {
        self.validator.characters(&line_ends(written), range);
    }

    /// A character reference (`&#65;`) in the content.
    pub(crate) fn char_reference(&mut self, written: &str, range: Range<usize>) {
        if let Some(c) = char_ref_value(written) {
            self.validator.characters(c.encode_utf8(&mut [0; 4]), range);
        }
    }

    /// An entity reference (`&name;`) in the content: the predefined ones are their characters, what another stands for is not known.
    pub(crate) fn entity_reference(&mut self, written: &str, range: Range<usize>) {
        match written {
            "&lt;" => self.validator.characters("<", range),
            "&gt;" => self.validator.characters(">", range),
            "&amp;" => self.validator.characters("&", range),
            "&quot;" => self.validator.characters("\"", range),
            "&apos;" => self.validator.characters("'", range),
            _ => self.validator.unknown_text(),
        }
    }

    /// A CDATA section, as written (with its markers).
    pub(crate) fn cdata(&mut self, written: &str, range: Range<usize>) {
        let inner = written.strip_prefix("<![CDATA[").map(|t| t.strip_suffix("]]>").unwrap_or(t)).unwrap_or(written);
        self.validator.characters(&line_ends(inner), range);
    }

    /// The end of the open element; `close` is where its end tag is (its name, for an empty-element tag).
    pub(crate) fn end_element(&mut self, close: Range<usize>) {
        self.validator.end_element(close, &self.scope);
        let keep = self.scope.0.len().saturating_sub(self.declared.pop().unwrap_or(0));
        self.scope.0.truncate(keep);
    }
}

/// Text as XML reads it: a line ends with one `\n`, however the file ends its lines (XML §2.11).
fn line_ends(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// The value of an attribute as XML reads it (§3.3.3): a line end or a tab written as such is a space, then the references are replaced
/// (one written as a reference stays what it is).
pub(crate) fn attribute_value(written: &str) -> String {
    let spaced = line_ends(written);
    if spaced.contains(['\n', '\t']) { unescape(&spaced.replace(['\n', '\t'], " ")) } else { unescape(&spaced) }
}

/// The value of an attribute with the references in it replaced: the predefined entities and the characters; any other reference is
/// kept as written, so the value is not valid for most types, which says it.
fn unescape(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or_default());
        let tail = rest.get(at..).unwrap_or_default();
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let reference = tail.get(..=end).unwrap_or_default();
        match reference {
            "&lt;" => out.push('<'),
            "&gt;" => out.push('>'),
            "&amp;" => out.push('&'),
            "&quot;" => out.push('"'),
            "&apos;" => out.push('\''),
            _ => match char_ref_value(reference) {
                Some(c) => out.push(c),
                None => out.push_str(reference),
            },
        }
        rest = tail.get(end + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}
