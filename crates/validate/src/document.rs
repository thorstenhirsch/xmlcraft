//! Validating a document that has been parsed: the syntax tree is walked and the validator is told what is in it, with the entities that
//! the content refers to replaced by their text.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use rowan::NodeOrToken;
use rowan::api::SyntaxElementChildren;
use xmlcraft_dtd::EntityText;
use xmlcraft_grammar::{EntityKind, Grammar};
use xmlcraft_syntax::{Code, Diagnostic, SyntaxKind, SyntaxNode, XmlLanguage, char_ref_value, parse};

use crate::declaration::Declaration;
use crate::findings::Findings;
use crate::validator::{Attribute, Validator};

/// How many entities may be open in one another at a place.
pub const MAX_ENTITY_DEPTH: usize = 40;
/// How many tokens and nodes may be read in the replacement texts of entities, in all, counting each time an entity is referred to.
pub const MAX_EVENTS: usize = 5_000_000;
/// How many elements may be open at once, those that entities bring included.
pub const MAX_OPEN: usize = 10_000;

/// What validation may spend on the entities of a document.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Entities open in one another.
    pub entity_depth: usize,
    /// Tokens and nodes read in replacement texts, in all.
    pub entity_events: usize,
    /// Elements open at once.
    pub open_elements: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { entity_depth: MAX_ENTITY_DEPTH, entity_events: MAX_EVENTS, open_elements: MAX_OPEN }
    }
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

enum Level {
    /// The content of an element (`tag_passed`: its start tag has been passed, so another one is that of an element the tree does not
    /// nest).
    Element { children: SyntaxElementChildren<XmlLanguage>, close: Range<usize>, tag_passed: bool },
    /// An element of a document read in pieces, whose content is told from outside. `skipped`: it is past the most elements that may
    /// be open at once.
    Outer { skipped: bool },
    /// The text of an entity, read where it was referred to.
    Entity { children: SyntaxElementChildren<XmlLanguage> },
}

pub(crate) struct Walker<'g> {
    grammar: &'g Grammar,
    validator: Validator<'g>,
    stack: Vec<Level>,
    /// The entities being read, the outermost first: where each was referred to (all problems in them are reported at the first of
    /// these places) and its name.
    sites: Vec<(Range<usize>, String)>,
    /// The content of the external entities that were read, by name.
    external: HashMap<String, Arc<str>>,
    /// The parsed replacement texts, by entity name.
    parsed: HashMap<String, SyntaxNode>,
    limits: Limits,
    events_left: usize,
    /// Entities are still read (not once the budget is spent).
    expanding: bool,
    limit_reported: bool,
    diagnostics: Vec<Diagnostic>,
}

impl<'g> Walker<'g> {
    pub(crate) fn new(grammar: &'g Grammar, standalone: bool, limits: &Limits) -> Self {
        Self {
            grammar,
            validator: Validator::new(grammar, standalone),
            stack: Vec::new(),
            sites: Vec::new(),
            external: HashMap::new(),
            parsed: HashMap::new(),
            limits: limits.clone(),
            events_left: limits.entity_events,
            expanding: true,
            limit_reported: false,
            diagnostics: Vec::new(),
        }
    }

    /// The validator, to be told what it may keep.
    pub(crate) fn validator_mut(&mut self) -> &mut Validator<'g> {
        &mut self.validator
    }

    /// The content of an external entity, for where it is referred to.
    pub(crate) fn add_external(&mut self, (name, text): EntityText) {
        self.external.insert(name, text);
    }

    fn at(&self, range: Range<usize>) -> Range<usize> {
        self.sites.last().map_or(range, |(site, _)| site.clone())
    }

    /// The problems from here on are those of the innermost entity being read.
    fn tell_within(&mut self) {
        let name = self.sites.last().map(|(_, name)| name.clone());
        self.validator.set_within(name);
    }

    fn limit(&mut self, range: Range<usize>, what: &str) {
        if !self.limit_reported {
            self.limit_reported = true;
            self.diagnostics.push(Diagnostic::new(Code::DtdLimit, range, vec![what.to_owned()]));
        }
    }

    /// An element: its start tag is told to the validator, and its content is read next.
    fn element(&mut self, node: &SyntaxNode) {
        if self.stack.len() >= self.limits.open_elements {
            let open = self.limits.open_elements;
            self.limit(self.at(range_of(node)), &format!("more than {open} elements open at once"));
            return;
        }
        let Some(start) = node.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return };
        let name_token = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name);
        let Some(name_token) = name_token else { return };
        let name_range = self.at(usize::from(name_token.text_range().start())..usize::from(name_token.text_range().end()));
        let mut owned: Vec<(String, String, Range<usize>)> = Vec::new();
        for attribute in start.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
            let Some(name) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { continue };
            let Some(value) = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue) else { continue };
            let text = value.text().to_string();
            // The text between the quotes (an unquoted value is a well-formedness error, and is read as written).
            let inner = match (text.chars().next(), text.chars().last()) {
                (Some(open @ ('"' | '\'')), Some(close)) if open == close && text.len() >= 2 => text.get(1..text.len() - 1).unwrap_or_default(),
                _ => text.as_str(),
            };
            owned.push((name.text().to_owned(), inner.to_owned(), self.at(range_of(&attribute))));
        }
        let attributes: Vec<Attribute<'_>> = owned.iter().map(|(name, value, range)| Attribute { name, value, range: range.clone() }).collect();
        self.validator.start_element(name_token.text(), name_range.clone(), &attributes);
        let close = node.children().find(|c| c.kind() == SyntaxKind::EndTag).map_or(name_range, |end| self.at(range_of(&end)));
        self.stack.push(Level::Element { children: node.children_with_tokens(), close, tag_passed: false });
    }

    /// A reference to a general entity in content.
    fn entity(&mut self, name: &str, range: Range<usize>) {
        let range = self.at(range);
        let ch = match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => None,
        };
        if ch.is_some() {
            self.validator.character_reference(range);
            return;
        }
        let kind = self.grammar.entity(name).map(|e| &e.kind);
        if !self.expanding && kind.is_some() {
            self.validator.unknown_content(range);
            return;
        }
        if kind.is_none() {
            self.validator.undeclared_entity(name, range);
            return;
        }
        let read;
        let text: &str = match kind {
            Some(EntityKind::Internal(text)) => text,
            Some(EntityKind::External { .. }) if let Some(text) = self.external.get(name) => {
                read = text.clone();
                &read
            }
            // An external entity that could not be read: what it holds is not known.
            _ => {
                self.validator.unknown_content(range);
                return;
            }
        };
        self.validator.other_content(range.clone());
        let entity_depth = self.stack.iter().filter(|l| matches!(l, Level::Entity { .. })).count();
        if entity_depth >= self.limits.entity_depth {
            let depth = self.limits.entity_depth;
            self.limit(range.clone(), &format!("entities nested more than {depth} deep"));
            self.validator.unknown_content(range);
            return;
        }
        let wrapper = match self.parsed.get(name) {
            Some(node) => node.clone(),
            None => {
                let parsed = parse(&format!("<_>{text}</_>"));
                let Some(node) = parsed.syntax().children().find(|c| c.kind() == SyntaxKind::Element) else {
                    self.validator.unknown_content(range);
                    return;
                };
                self.parsed.insert(name.to_owned(), node.clone());
                node
            }
        };
        self.sites.push((range, name.to_owned()));
        self.tell_within();
        self.stack.push(Level::Entity { children: wrapper.children_with_tokens() });
    }

    fn run(&mut self, root: &SyntaxNode) {
        let Some(first) = root.children().find(|c| c.kind() == SyntaxKind::Element) else { return };
        self.element(&first);
        while !self.stack.is_empty() {
            self.step();
        }
    }

    /// Read what the entities referred to in an element of a document read in pieces bring.
    fn drain(&mut self) {
        while matches!(self.stack.last(), Some(Level::Element { .. } | Level::Entity { .. })) {
            self.step();
        }
    }

    /// Whether what is in the open element of a document read in pieces is looked at.
    fn looking(&self) -> bool {
        !matches!(self.stack.last(), Some(Level::Outer { skipped: true }))
    }

    /// The start tag of an element of a document read in pieces.
    pub(crate) fn outer_start(&mut self, name: &str, name_range: Range<usize>, attributes: &[Attribute<'_>]) {
        let skipped = self.stack.len() >= self.limits.open_elements;
        if skipped {
            let open = self.limits.open_elements;
            self.limit(name_range, &format!("more than {open} elements open at once"));
        } else {
            self.validator.start_element(name, name_range, attributes);
        }
        self.stack.push(Level::Outer { skipped });
    }

    pub(crate) fn outer_end(&mut self, close: Range<usize>) {
        if let Some(Level::Outer { skipped: false }) = self.stack.pop() {
            self.validator.end_element(close);
        }
    }

    /// Text, a character reference or an entity reference in the open element of a document read in pieces.
    pub(crate) fn outer_text(&mut self, kind: SyntaxKind, written: &str, range: Range<usize>) {
        if self.looking() {
            self.token(kind, written, range);
            self.drain();
        }
    }

    pub(crate) fn outer_cdata(&mut self, range: Range<usize>) {
        if self.looking() {
            self.validator.cdata(range);
        }
    }

    pub(crate) fn outer_other(&mut self, range: Range<usize>) {
        if self.looking() {
            self.validator.other_content(range);
        }
    }

    fn token(&mut self, kind: SyntaxKind, text: &str, range: Range<usize>) {
        match kind {
            SyntaxKind::Text => self.validator.characters(text, range),
            SyntaxKind::CharRef => {
                if char_ref_value(text).is_some() {
                    self.validator.character_reference(range);
                }
            }
            SyntaxKind::EntityRef => {
                let name = text.strip_prefix('&').and_then(|t| t.strip_suffix(';')).unwrap_or(text);
                self.entity(name, range);
            }
            _ => {}
        }
    }

    fn step(&mut self) {
        let Some(level) = self.stack.last_mut() else { return };
        let next = match level {
            Level::Element { children, .. } | Level::Entity { children } => children.next(),
            Level::Outer { .. } => None,
        };
        let Some(item) = next else {
            match self.stack.pop() {
                Some(Level::Element { close, .. }) => self.validator.end_element(close),
                Some(Level::Entity { .. }) => {
                    self.sites.pop();
                    self.tell_within();
                }
                Some(Level::Outer { .. }) | None => {}
            }
            return;
        };
        // The document itself is read once; only what entities bring in is counted.
        let in_entity = !self.sites.is_empty();
        if in_entity && self.events_left == 0 {
            let range = self.at(0..0);
            let events = self.limits.entity_events;
            self.limit(range, &format!("the replacement texts of entities were read more than {events} times over"));
            // The entity being read is given up, with the elements it opened, and no entity is read after it: the content of the
            // document goes on being checked, and what an entity would have brought is taken as unknown.
            let cut = self.stack.iter().position(|l| matches!(l, Level::Entity { .. })).unwrap_or(self.stack.len());
            while self.stack.len() > cut {
                if let Some(Level::Element { close, .. }) = self.stack.pop() {
                    self.validator.end_element(close);
                }
            }
            self.sites.clear();
            self.tell_within();
            self.expanding = false;
            return;
        }
        if in_entity {
            self.events_left -= 1;
        }
        match item {
            NodeOrToken::Token(token) => {
                let range = self.at(usize::from(token.text_range().start())..usize::from(token.text_range().end()));
                self.token(token.kind(), token.text(), range);
            }
            NodeOrToken::Node(node) => match node.kind() {
                SyntaxKind::Element => self.element(&node),
                SyntaxKind::Comment | SyntaxKind::ProcessingInstruction => {
                    let range = self.at(range_of(&node));
                    self.validator.other_content(range);
                }
                SyntaxKind::CData => {
                    let range = self.at(range_of(&node));
                    self.validator.cdata(range);
                }
                // Elements nested deeper than the tree nests them have their tags beside their content, not in an element of
                // their own, so they are not validated: the document is not to be reported valid for them.
                SyntaxKind::StartTag => {
                    let range = self.at(range_of(&node));
                    if let Some(Level::Element { tag_passed, .. }) = self.stack.last_mut()
                        && std::mem::replace(tag_passed, true)
                    {
                        self.validator.not_nested(range);
                    }
                }
                _ => {}
            },
        }
    }

    /// The problems, those of the walk first: what it could not do is never left out.
    pub(crate) fn finish(self) -> Findings {
        let mut found = self.validator.finish_counted();
        for diagnostic in self.diagnostics {
            found.problems = found.problems.saturating_add(1);
            found.errors = found.errors.saturating_add(1);
            found.notes.push((diagnostic, None));
        }
        found
    }
}

/// The validity problems of a parsed document against the grammar of its DTD (`standalone` is its `standalone="yes"`). Problems in the
/// replacement text of an entity are reported at the reference to it.
pub fn validate_document(root: &SyntaxNode, grammar: &Grammar, standalone: bool) -> Vec<Diagnostic> {
    validate_document_with(root, grammar, standalone, &Limits::default())
}

/// [`validate_document`] with other limits.
pub fn validate_document_with(root: &SyntaxNode, grammar: &Grammar, standalone: bool, limits: &Limits) -> Vec<Diagnostic> {
    validate_document_linked(root, grammar, standalone, limits, Vec::new()).0
}

/// [`validate_document_with`] with, for each problem, where the declaration it is about is (none when that is not known).
pub(crate) fn validate_document_linked(
    root: &SyntaxNode,
    grammar: &Grammar,
    standalone: bool,
    limits: &Limits,
    external: Vec<EntityText>,
) -> (Vec<Diagnostic>, Vec<Option<Declaration>>) {
    let mut walker = Walker::new(grammar, standalone, limits);
    external.into_iter().for_each(|entity| walker.add_external(entity));
    walker.run(root);
    let found = walker.finish();
    let mut all: Vec<(Diagnostic, Option<Declaration>)> = found.notes;
    all.extend(found.diagnostics.into_iter().zip(found.declarations));
    all.sort_by_key(|(d, _)| (d.span.start, d.span.end));
    all.into_iter().unzip()
}
