//! The nodes of a YAML text as it is written: every mapping entry with its key, every alias as an alias (not expanded), every `<<` key
//! as a key. What an edit that moves text needs (sorting the keys of a mapping), where [`crate::parse`] gives the data the text means.

use std::ops::Range;

use saphyr_parser::{Event, Parser, ScalarStyle, Span as YamlSpan, SpannedEventReceiver};

use crate::layout::LayoutError;
use crate::parser::Offsets;

/// A node and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Where the node is: a scalar's text (a block scalar from its first content character to the next token, its header not
    /// included), an alias's `*name`, a collection from where the parser starts it to where it ends it (a flow collection to its closing
    /// bracket, a block collection to the next token).
    pub span: Range<usize>,
    pub kind: NodeKind,
}

/// How a block scalar treats the line breaks at its end (`|`, `|-`, `|+`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chomping {
    Clip,
    Strip,
    Keep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// A scalar with its value (escapes and folding applied); `block` for a literal or folded scalar.
    Scalar {
        value: String,
        block: Option<Chomping>,
    },
    Alias,
    Sequence {
        flow: bool,
        items: Vec<Node>,
    },
    Mapping {
        flow: bool,
        entries: Vec<Entry>,
    },
}

/// One key and its value, as written (a `<<` key is an entry like any other).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: Node,
    pub value: Node,
}

/// The root node of each document of `text`, or the first syntax error. Never panics; nesting is refused before the parser could
/// overflow its stack, as [`crate::parse`] does.
pub fn tree(text: &str) -> Result<Vec<Node>, LayoutError> {
    if let Some(offset) = crate::parser::too_deep(text) {
        return Err(LayoutError { message: format!("values nested deeper than {} levels are not read", crate::parser::PARSER_DEPTH_LIMIT), offset });
    }
    let offsets = Offsets::new(text);
    let mut builder = TreeBuilder { text, offsets: &offsets, open: Vec::new(), documents: Vec::new() };
    let mut parser = Parser::new_from_str(text);
    if let Err(error) = parser.load(&mut builder, true) {
        return Err(LayoutError { message: error.info().to_owned(), offset: offsets.byte(*error.marker()) });
    }
    Ok(builder.documents)
}

struct Open {
    start: usize,
    map: bool,
    nodes: Vec<Node>,
}

struct TreeBuilder<'a> {
    text: &'a str,
    offsets: &'a Offsets<'a>,
    open: Vec<Open>,
    documents: Vec<Node>,
}

impl TreeBuilder<'_> {
    fn push(&mut self, node: Node) {
        match self.open.last_mut() {
            Some(open) => open.nodes.push(node),
            None => self.documents.push(node),
        }
    }

    /// How the block scalar whose content starts at `content` chomps: the header is the last word before it that starts with `|` or `>`.
    fn chomping(&self, span_start: usize, content: usize) -> Chomping {
        let header = self.text.get(span_start..content).unwrap_or_default();
        let word = header.split_whitespace().take_while(|w| !w.starts_with('#')).filter(|w| w.starts_with(['|', '>'])).last().unwrap_or_default();
        if word.contains('+') {
            Chomping::Keep
        } else if word.contains('-') {
            Chomping::Strip
        } else {
            Chomping::Clip
        }
    }
}

impl<'input> SpannedEventReceiver<'input> for TreeBuilder<'_> {
    fn on_event(&mut self, event: Event<'input>, span: YamlSpan) {
        match event {
            Event::Scalar(value, style, ..) => {
                let raw = self.offsets.span(span);
                let range = self.offsets.scalar_span(span, style, &value);
                let block = matches!(style, ScalarStyle::Literal | ScalarStyle::Folded).then(|| self.chomping(raw.start, range.start));
                self.push(Node { span: range, kind: NodeKind::Scalar { value: value.into_owned(), block } });
            }
            Event::Alias(_) => {
                let range = self.offsets.span(span);
                self.push(Node { span: range, kind: NodeKind::Alias });
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                let start = self.offsets.span(span).start;
                self.open.push(Open { start, map: matches!(event, Event::MappingStart(..)), nodes: Vec::new() });
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let range = self.offsets.span(span);
                let Some(open) = self.open.pop() else { return };
                let flow = self.text.get(range.clone()).is_some_and(|t| t == "]" || t == "}");
                let span = open.start..range.end.max(open.start);
                let kind = if open.map {
                    let mut entries = Vec::with_capacity(open.nodes.len() / 2);
                    let mut nodes = open.nodes.into_iter();
                    while let Some(key) = nodes.next() {
                        // (The parser gives every key a value, an empty scalar when none is written.)
                        let Some(value) = nodes.next() else { break };
                        entries.push(Entry { key, value });
                    }
                    NodeKind::Mapping { flow, entries }
                } else {
                    NodeKind::Sequence { flow, items: open.nodes }
                };
                self.push(Node { span, kind });
            }
            _ => {}
        }
    }
}
