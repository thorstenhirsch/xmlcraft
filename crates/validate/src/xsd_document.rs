//! Validating a document that has been parsed against a schema: the syntax tree is walked, the names are resolved with the namespace
//! declarations in scope, and the validator is told what is in it.

use std::collections::HashSet;
use std::ops::Range;

use rowan::NodeOrToken;
use rowan::api::SyntaxElementChildren;
use xmlcraft_dtd::{DoctypeInput, NoLoader, doctype_parts, parse_doctype};
use xmlcraft_syntax::{Diagnostic, SyntaxKind, SyntaxNode, XmlLanguage};
use xmlcraft_xsd::schema::Schema;

use crate::declaration::Declaration;
use crate::xsd_feed::{Feeder, Scope, Written, attribute_value, unquoted};
use crate::xsd_validator::XsdValidator;

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

struct Level {
    children: SyntaxElementChildren<XmlLanguage>,
    close: Range<usize>,
    /// The start tag of the element has been passed; another one is an element that is not nested in the tree.
    tag_passed: bool,
}

/// The validity problems of a parsed document against a schema, found by walking the tree. A document with no root element has none.
pub fn validate_against_schema(root: &SyntaxNode, schema: &Schema) -> Vec<Diagnostic> {
    validate_against_schema_linked(root, schema).0
}

/// [`validate_against_schema`] with, for each problem, where the rule it is about is declared (none when that is not known).
pub fn validate_against_schema_linked(root: &SyntaxNode, schema: &Schema) -> (Vec<Diagnostic>, Vec<Option<Declaration>>) {
    // What the XPath expressions of the schema take is bounded for the whole document, not only for each evaluation.
    let _run = xmlcraft_xsd::xdm::begin_run();
    let mut validator = XsdValidator::new(schema);
    if schema.version == xmlcraft_datatypes::XsdVersion::V1_1 {
        validator.set_unparsed_entities(unparsed_entities(root));
    }
    let mut feeder = Feeder::new(validator);
    let mut stack: Vec<Level> = Vec::new();
    let Some(first) = root.children().find(|c| c.kind() == SyntaxKind::Element) else { return Default::default() };
    open(&first, &mut feeder, &mut stack);
    while let Some(level) = stack.last_mut() {
        let Some(item) = level.children.next() else {
            if let Some(done) = stack.pop() {
                feeder.end_element(done.close);
            }
            continue;
        };
        match item {
            NodeOrToken::Token(token) => {
                let range = usize::from(token.text_range().start())..usize::from(token.text_range().end());
                match token.kind() {
                    SyntaxKind::Text => feeder.text(token.text(), range),
                    SyntaxKind::CharRef => feeder.char_reference(token.text(), range),
                    SyntaxKind::EntityRef => feeder.entity_reference(token.text(), range),
                    _ => {}
                }
            }
            NodeOrToken::Node(node) => match node.kind() {
                SyntaxKind::Element => open(&node, &mut feeder, &mut stack),
                SyntaxKind::CData => feeder.cdata(&node.text().to_string(), range_of(&node)),
                // Elements nested deeper than the tree nests them have their tags beside their content, not in an element of their
                // own, so they are not validated: the document is not to be reported valid for them.
                SyntaxKind::StartTag if std::mem::replace(&mut level.tag_passed, true) => {
                    feeder.validator.not_nested(range_of(&node));
                }
                _ => {}
            },
        }
    }
    feeder.validator.finish_linked()
}

/// The unparsed entities the document's internal subset declares (none without a DOCTYPE); `None` when the DTD has parts outside the
/// document, which are not read here and may declare more.
pub(crate) fn unparsed_entities(root: &SyntaxNode) -> Option<HashSet<String>> {
    let Some(parts) = doctype_parts(root) else { return Some(HashSet::new()) };
    if parts.public.is_some() || parts.system.is_some() {
        return None;
    }
    let doctype = root.children().find(|n| n.kind() == SyntaxKind::Doctype)?;
    let start = usize::from(doctype.text_range().start());
    let text = doctype.text().to_string();
    let internal = parts.subset.and_then(|range| {
        let relative = range.start.checked_sub(start)?..range.end.checked_sub(start)?;
        text.get(relative).map(|subset| (subset, range.start))
    });
    let read = parse_doctype(&DoctypeInput { external: None, internal, location: "" }, &mut NoLoader);
    if read.dtd.incomplete || read.dtd.has_external_parts {
        return None;
    }
    Some(read.dtd.general_entities.into_iter().filter(|e| e.notation.is_some()).map(|e| e.name).collect())
}

/// An element: its start tag is told to the validator, and its content is read next.
fn open(node: &SyntaxNode, feeder: &mut Feeder<'_>, stack: &mut Vec<Level>) {
    let Some(start) = node.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return };
    let Some(name_token) = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { return };
    let name_range = usize::from(name_token.text_range().start())..usize::from(name_token.text_range().end());
    let mut owned: Vec<(String, String, Range<usize>)> = Vec::new();
    for attribute in start.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
        let Some(name) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { continue };
        let Some(value) = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue) else { continue };
        owned.push((name.text().to_owned(), value.text().to_string(), range_of(&attribute)));
    }
    let written: Vec<Written<'_>> = owned.iter().map(|(name, value, range)| Written { name, inner: unquoted(value), range: range.clone() }).collect();
    feeder.start_element(name_token.text(), name_range.clone(), &written);
    let close = node.children().find(|c| c.kind() == SyntaxKind::EndTag).map_or(name_range, |end| range_of(&end));
    stack.push(Level { children: node.children_with_tokens(), close, tag_passed: false });
}

/// A schema a document names for itself with `xsi:schemaLocation` or `xsi:noNamespaceSchemaLocation` on its root element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaHint {
    /// The namespace the schema is for; none for `noNamespaceSchemaLocation`.
    pub namespace: Option<String>,
    /// The location, as written (relative to the document).
    pub location: String,
}

/// The start tag of the root element of a parsed document.
fn root_start_tag(root: &SyntaxNode) -> Option<SyntaxNode> {
    root.children().find(|c| c.kind() == SyntaxKind::Element)?.children().find(|c| c.kind() == SyntaxKind::StartTag)
}

/// The attributes of a start tag as (name, value): the value without its quotes and with its references replaced.
fn start_tag_attributes(start: &SyntaxNode) -> Vec<(String, String)> {
    start
        .children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|attribute| {
            let name = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let value = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue)?.text().to_string();
            Some((name.text().to_owned(), attribute_value(unquoted(&value))))
        })
        .collect()
}

/// The namespace the root element of a parsed document is in: that of the prefix of its name, or the default namespace, as the element
/// itself declares them. None for a document with no root element, one in no namespace, and one that uses a prefix it does not declare.
pub fn root_namespace(root: &SyntaxNode) -> Option<String> {
    let start = root_start_tag(root)?;
    let name = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
    let mut scope = Scope(Vec::new());
    for (attribute, value) in start_tag_attributes(&start) {
        match attribute.as_str() {
            "xmlns" => scope.0.push((None, value)),
            other => {
                if let Some(prefix) = other.strip_prefix("xmlns:") {
                    scope.0.push((Some(prefix.to_owned()), value));
                }
            }
        }
    }
    scope.expand(name.text(), true).namespace
}

/// The schemas the root element of a parsed document names: the pairs of `xsi:schemaLocation` (an odd word at the end is ignored) and
/// the `xsi:noNamespaceSchemaLocation`, in that order.
pub fn schema_hints(root: &SyntaxNode) -> Vec<SchemaHint> {
    let Some(start) = root_start_tag(root) else { return Vec::new() };
    let mut scope = Scope(Vec::new());
    let mut written: Vec<(String, String)> = Vec::new();
    for (name, value) in start_tag_attributes(&start) {
        match name.as_str() {
            "xmlns" => scope.0.push((None, value)),
            other => match other.strip_prefix("xmlns:") {
                Some(prefix) => scope.0.push((Some(prefix.to_owned()), value)),
                None => written.push((other.to_owned(), value)),
            },
        }
    }
    let mut pairs = Vec::new();
    let mut none = Vec::new();
    for (name, value) in &written {
        let expanded = scope.expand(name, false);
        if expanded.namespace.as_deref() != Some(crate::xsd_validator::XSI_NAMESPACE) {
            continue;
        }
        let words: Vec<&str> = value.split(|c: char| xmlcraft_syntax::is_xml_space(c)).filter(|w| !w.is_empty()).collect();
        match expanded.local.as_str() {
            "schemaLocation" => {
                let (whole, _odd) = words.as_chunks::<2>();
                pairs.extend(
                    whole
                        .iter()
                        .map(|[namespace, location]| SchemaHint { namespace: Some((*namespace).to_owned()), location: (*location).to_owned() }),
                );
            }
            "noNamespaceSchemaLocation" => {
                if let Some(word) = words.first() {
                    none.push(SchemaHint { namespace: None, location: (*word).to_owned() });
                }
            }
            _ => {}
        }
    }
    pairs.extend(none);
    pairs
}
