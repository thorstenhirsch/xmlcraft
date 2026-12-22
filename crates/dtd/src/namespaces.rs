//! Namespace declarations as the DTD makes them. The parser compares the namespace names of the prefixes as they are written; but an
//! attribute value is what remains after its entities are replaced and, for a type such as NMTOKEN, its spaces trimmed, so two prefixes
//! that are bound to different texts may be bound to the same namespace name, and two attributes `a:x` and `b:x` then have the same
//! expanded name (Namespaces in XML §6.3).

use std::collections::HashMap;
use std::ops::Range;

use rowan::WalkEvent;
use xmlcraft_grammar::{AttributeType, Grammar, Name};
use xmlcraft_syntax::{Code, Diagnostic, NsScope, SyntaxKind, SyntaxNode, decode_references, split_qname};

use crate::attribute::ValueReader;
use crate::model::Dtd;
use crate::parse::DtdDiagnostic;

struct Attr {
    name: String,
    /// The text between the quotes.
    literal: String,
    name_range: Range<usize>,
}

fn attributes_of(start_tag: &SyntaxNode) -> Vec<Attr> {
    let mut out = Vec::new();
    for attribute in start_tag.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
        let Some(name) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { continue };
        let Some(value) = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue) else { continue };
        let text = value.text().to_string();
        let literal = match (text.chars().next(), text.chars().last()) {
            (Some(open @ ('"' | '\'')), Some(close)) if open == close && text.len() >= 2 => {
                text.get(1..text.len() - 1).unwrap_or_default().to_owned()
            }
            _ => text,
        };
        let range = name.text_range();
        out.push(Attr { name: name.text().to_owned(), literal, name_range: usize::from(range.start())..usize::from(range.end()) });
    }
    out
}

/// Which attributes of an element have an expanded name that an earlier one has (and which earlier one), with the namespace names that
/// `scope` gives the prefixes.
fn duplicates(attrs: &[(&str, &str, Range<usize>)], scope: &NsScope) -> HashMap<usize, usize> {
    let mut seen: HashMap<(String, &str), usize> = HashMap::new();
    let mut out = HashMap::new();
    for (i, &(name, ..)) in attrs.iter().enumerate() {
        if name == "xmlns" || name.starts_with("xmlns:") {
            continue;
        }
        if let Some((Some(prefix), local)) = split_qname(name)
            && let Some(uri) = scope.lookup(Some(prefix))
            && let Some(&first) = seen.get(&(uri.to_owned(), local))
        {
            out.insert(i, first);
        } else if let Some((Some(prefix), local)) = split_qname(name)
            && let Some(uri) = scope.lookup(Some(prefix))
        {
            seen.insert((uri.to_owned(), local), i);
        }
    }
    out
}

/// Whether [`check_namespaces`] has anything to look at in a document with this DTD. The two readings of a declaration can differ only
/// when entities are replaced or a type normalises the value, so most DTDs need no grammar for it.
pub fn namespaces_need_grammar(dtd: &Dtd) -> bool {
    !dtd.general_entities.is_empty() || dtd.attlists.iter().any(|a| a.defs.iter().any(|d| d.name == "xmlns" || d.name.starts_with("xmlns:")))
}

/// The namespace problems that only show once the values of the declarations are read the way the DTD says, found element by element:
/// two attributes of an element with the same expanded name. What is kept grows with how deep the document nests.
pub struct NamespaceCheck<'g> {
    grammar: &'g Grammar,
    reader: ValueReader<'g>,
    written: NsScope,
    read: NsScope,
}

impl<'g> NamespaceCheck<'g> {
    /// `grammar` is the DTD compiled (for the types of the declarations and the entities).
    pub fn new(grammar: &'g Grammar) -> Self {
        Self { grammar, reader: ValueReader::new(grammar), written: NsScope::new(), read: NsScope::new() }
    }

    /// The start of an element: `attributes` are each the name, the text between the quotes and where the name is written. Every start
    /// is followed by an [`Self::end_element`].
    pub fn start_element(&mut self, element: &str, attributes: &[(&str, &str, Range<usize>)]) -> Vec<DtdDiagnostic> {
        self.written.push_scope();
        self.read.push_scope();
        let decl = self.grammar.element(&Name::local(element));
        for &(name, literal, _) in attributes {
            let prefix = if name == "xmlns" {
                None
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                Some(prefix)
            } else {
                continue;
            };
            self.written.declare(prefix, &decode_references(literal));
            let ty = decl.and_then(|d| d.attribute(&Name::local(name))).map_or(AttributeType::Cdata, |a| a.ty.clone());
            let value = self.reader.read(literal, &ty).unwrap_or_else(|_| decode_references(literal));
            self.read.declare(prefix, &value);
        }
        let before = duplicates(attributes, &self.written);
        let mut out = Vec::new();
        for (i, first) in duplicates(attributes, &self.read) {
            if before.contains_key(&i) {
                continue;
            }
            let (Some((name, _, range)), Some((first, ..))) = (attributes.get(i), attributes.get(first)) else { continue };
            out.push(DtdDiagnostic {
                source: 0,
                diagnostic: Diagnostic::new(Code::DuplicateExpandedAttribute, range.clone(), vec![(*first).to_owned(), (*name).to_owned()]),
            });
        }
        out.sort_by_key(|d| d.diagnostic.span.start);
        out
    }

    pub fn end_element(&mut self) {
        self.written.pop_scope();
        self.read.pop_scope();
    }
}

/// The namespace problems that only show once the values of the declarations are read the way the DTD says: two attributes of an element
/// with the same expanded name. `grammar` is the DTD compiled (for the types of the declarations and the entities); it is needed only
/// when [`namespaces_need_grammar`] says so.
pub(crate) fn check_namespaces(root: &SyntaxNode, grammar: &Grammar) -> Vec<DtdDiagnostic> {
    let mut check = NamespaceCheck::new(grammar);
    let mut out = Vec::new();
    for event in root.preorder() {
        match event {
            WalkEvent::Enter(node) if node.kind() == SyntaxKind::Element => {
                let start = node.children().find(|c| c.kind() == SyntaxKind::StartTag);
                let element = start
                    .as_ref()
                    .and_then(|s| s.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name))
                    .map(|t| t.text().to_owned());
                let attrs = start.as_ref().map(attributes_of).unwrap_or_default();
                let attributes: Vec<(&str, &str, Range<usize>)> =
                    attrs.iter().map(|a| (a.name.as_str(), a.literal.as_str(), a.name_range.clone())).collect();
                out.extend(check.start_element(element.as_deref().unwrap_or_default(), &attributes));
            }
            WalkEvent::Leave(node) if node.kind() == SyntaxKind::Element => check.end_element(),
            _ => {}
        }
    }
    out.sort_by_key(|d| d.diagnostic.span.start);
    out
}
