//! What the parser tells of a text read in pieces, put together into what a validator is told: elements with their attributes, the text
//! and the other content in them, and where each is. Nothing outside the root element is passed on, as a walk of a tree passes none.

use std::ops::Range;

use xmlcraft_syntax::{Events, SyntaxKind};

use crate::xsd_feed::{Written, unquoted};

/// What a validator is told of a document.
pub(crate) trait Content {
    /// A start tag (of an empty element too, followed by [`Content::end_element`]).
    fn start_element(&mut self, name: &str, name_range: Range<usize>, attributes: &[Written<'_>]);
    /// The end of an element: `close` is its end tag, its name for an empty-element tag.
    fn end_element(&mut self, close: Range<usize>);
    /// A run of text, a character reference or an entity reference ([`SyntaxKind::Text`], [`SyntaxKind::CharRef`],
    /// [`SyntaxKind::EntityRef`]) as written.
    fn text(&mut self, kind: SyntaxKind, written: &str, range: Range<usize>);
    /// A CDATA section, as written.
    fn cdata(&mut self, written: &str, range: Range<usize>);
    /// A comment or a processing instruction in an element.
    fn other(&mut self, range: Range<usize>);
}

/// A start tag as far as it has been read.
#[derive(Default)]
struct Tag {
    name: String,
    name_range: Range<usize>,
    /// The attributes that have a value: their name, the value as written (with its quotes), and where they are.
    attributes: Vec<(String, String, Range<usize>)>,
    empty: bool,
}

/// The attribute being read.
#[derive(Default)]
struct Attribute {
    start: usize,
    name: Option<String>,
    value: Option<String>,
}

pub(crate) struct Assembler<C> {
    pub(crate) content: C,
    /// How far into the text reading has come.
    at: usize,
    /// The kinds of the open nodes, and where each starts.
    nodes: Vec<(SyntaxKind, usize)>,
    tag: Tag,
    attribute: Attribute,
    block: String,
    /// How many elements have been passed on as open.
    open: usize,
}

impl<C: Content> Assembler<C> {
    pub(crate) fn new(content: C) -> Self {
        Self { content, at: 0, nodes: Vec::new(), tag: Tag::default(), attribute: Attribute::default(), block: String::new(), open: 0 }
    }

    fn parent(&self) -> Option<SyntaxKind> {
        self.nodes.last().map(|(kind, _)| *kind)
    }

    fn start_tag_done(&mut self) {
        let tag = std::mem::take(&mut self.tag);
        // (A start tag with no name is not an element: it is not well-formed, and nothing is validated.)
        if tag.name.is_empty() {
            return;
        }
        let written: Vec<Written<'_>> =
            tag.attributes.iter().map(|(name, value, range)| Written { name, inner: unquoted(value), range: range.clone() }).collect();
        self.content.start_element(&tag.name, tag.name_range.clone(), &written);
        self.open = self.open.saturating_add(1);
        if tag.empty {
            self.content.end_element(tag.name_range.clone());
            self.open -= 1;
        }
    }

    fn inside_root(&self) -> bool {
        self.open > 0
    }
}

impl<C: Content> Events for Assembler<C> {
    fn start(&mut self, kind: SyntaxKind) {
        match kind {
            SyntaxKind::StartTag => self.tag = Tag::default(),
            SyntaxKind::Attribute => self.attribute = Attribute { start: self.at, ..Attribute::default() },
            SyntaxKind::AttrValue => self.attribute.value = Some(String::new()),
            SyntaxKind::CData => self.block.clear(),
            _ => {}
        }
        self.nodes.push((kind, self.at));
    }

    fn finish(&mut self) {
        let Some((kind, start)) = self.nodes.pop() else { return };
        let range = start..self.at;
        match kind {
            SyntaxKind::StartTag => self.start_tag_done(),
            SyntaxKind::Attribute => {
                let attribute = std::mem::take(&mut self.attribute);
                if let (Some(name), Some(value)) = (attribute.name, attribute.value) {
                    self.tag.attributes.push((name, value, attribute.start..self.at));
                }
            }
            SyntaxKind::EndTag if self.inside_root() => {
                self.content.end_element(range);
                self.open -= 1;
            }
            SyntaxKind::CData if self.inside_root() => {
                let block = std::mem::take(&mut self.block);
                self.content.cdata(&block, range);
            }
            SyntaxKind::Comment | SyntaxKind::ProcessingInstruction if self.inside_root() => self.content.other(range),
            _ => {}
        }
    }

    fn token(&mut self, kind: SyntaxKind, text: &str) {
        let range = self.at..self.at.saturating_add(text.len());
        self.at = range.end;
        let parent = self.parent();
        // A value is all of the text of its node.
        if self.nodes.iter().rev().take(2).any(|(node, _)| *node == SyntaxKind::AttrValue)
            && let Some(value) = &mut self.attribute.value
        {
            value.push_str(text);
            return;
        }
        match (kind, parent) {
            (SyntaxKind::Name, Some(SyntaxKind::StartTag)) if self.tag.name.is_empty() => {
                self.tag.name = text.to_owned();
                self.tag.name_range = range;
            }
            (SyntaxKind::SlashGt, Some(SyntaxKind::StartTag)) => self.tag.empty = true,
            (SyntaxKind::Name, Some(SyntaxKind::Attribute)) => {
                self.attribute.name.get_or_insert_with(|| text.to_owned());
            }
            (SyntaxKind::Text | SyntaxKind::CharRef | SyntaxKind::EntityRef, Some(SyntaxKind::Element)) if self.inside_root() => {
                self.content.text(kind, text, range);
            }
            (_, Some(SyntaxKind::CData)) => self.block.push_str(text),
            _ => {}
        }
    }
}
