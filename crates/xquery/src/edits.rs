//! An updating query's pending update list as minimal edits of the document's text: XmlCraft's text is the model, so the updates
//! of the XQuery Update Facility become byte edits of the text the editor holds (one undo step), never a document written again.
//!
//! Each node of the context document is first given its place in the text: its bytes, and for an element the name tokens of its
//! start and end tags, the `>` or `/>` that closes the start tag and its content; for an attribute its name token, the bytes inside
//! its quotes and the quote. The tree the engine read and the syntax tree of the text are walked side by side (adjacent text,
//! references and CDATA are one text node, namespace declarations are not attributes); where they disagree the nodes below are
//! left without a place and an update of one of them is refused.
//!
//! Then each update primitive (§8.1) edits only the bytes of its target:
//! - `insertBefore`/`insertAfter` insert at the start or end of the target; `insertAsFirst`/`insertAsLast`/`insertInto` after the
//!   start tag or before the end tag (`into` inserts last, as the tree does); an empty element written `<e/>` gets `>…</e>`;
//!   `insertAttributes` inserts after the last attribute of the start tag. Where the layout is obvious (the target stands alone on
//!   its line, or the element's children start on lines of their own) the new nodes go on lines of their own with the
//!   indentation of their neighbours and the document's dominant line ending; otherwise they are inserted as they are.
//! - `delete` removes the node's bytes; an element, comment or processing instruction alone on its line (with only whitespace
//!   text around it) takes its line with it, unless another change touches that line. An attribute takes the whitespace before it.
//! - `replaceNode` writes the new nodes over the target's bytes; `replaceValue` writes over the bytes inside an attribute's quotes,
//!   a text node's bytes, a comment's text or a processing instruction's data; `replaceElementContent` over the element's
//!   content. Values are escaped for where they go (`&`, `<`, `>`, the attribute's quote, and the white space an attribute value
//!   would normalize, as character references); new line breaks use the document's line ending.
//! - `rename` writes over the name tokens only: the start and the end tag of an element, the name of an attribute, the target of a
//!   processing instruction; a prefix that is not in scope is declared beside the name.
//!
//! Nodes the query builds are written with the prefixes they were built with; a prefix or default namespace that differs from the
//! one in scope where they go is declared on them. Primitives on nodes inside a node another primitive deletes or replaces (or whose
//! content `replaceElementContent` replaces) make no edit of their own, as in the tree. Characters the file's encoding cannot hold
//! are inserted as they are: saving asks what to do with them, as for any edit.
//!
//! The caller (`crate::update`) checks the work: the edited text, read again, must give the tree that applying the list to the tree
//! gives (modulo whitespace-only text nodes and prefixes). If it does not, the edits are planned again without layout (its line
//! breaks can join text another primitive writes beside them), and if that does not either, nothing is edited.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use xmlcraft_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use xot::{Node, NodeEdge, Value, Xot};

use crate::parse::XML_NS;
use crate::pul::{Kind, Primitive, attribute_nodes, attribute_prefix, node_name};

/// Elements nested deeper than this have no place (as in `xmlcraft_query::SourceMap`).
const MAX_DEPTH: usize = 256;
/// The most text the edits may insert.
const MAX_TEXT: usize = 64 * 1024 * 1024;
/// The longest excerpt of a change (characters).
const EXCERPT: usize = 160;

/// One edit of the document's text: the bytes `range` become `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub text: String,
}

/// What one update primitive does to the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Planned {
    /// The bytes of the document its edits cover (`None`: it makes no edit).
    pub range: Option<Range<usize>>,
    /// Those bytes before and after (excerpts).
    pub before: String,
    pub after: String,
    /// Why it makes no edit.
    pub note: Option<&'static str>,
}

/// The edits of a list, sorted and not overlapping, and what each primitive does.
pub(crate) struct Plan {
    pub edits: Vec<TextEdit>,
    pub planned: Vec<Planned>,
}

/// Why a list cannot be written as edits of the text.
#[derive(Debug)]
pub(crate) struct EditError(pub String);

pub(crate) const NOT_IN_DOCUMENT: &str = "it changes a node that is not in the document (a node the query built, or another document)";
const INSIDE: &str = "its node is inside a node another change deletes or replaces";
const GONE: &str = "its node is deleted or replaced by another change";
const CONTENT_REPLACED: &str = "another change replaces the element's content";
const DELETED_AGAIN: &str = "another change deletes the same node";

/// The place of a node in the text.
#[derive(Clone, Debug)]
enum Place {
    Document,
    Element(Element),
    Attribute(Attribute),
    Text(Range<usize>),
    Comment(Range<usize>),
    Pi { range: Range<usize>, target: Range<usize> },
}

#[derive(Clone, Debug)]
struct Element {
    range: Range<usize>,
    /// The name token of the start tag, and of the end tag (none for `<e/>`).
    name: Range<usize>,
    end_name: Option<Range<usize>>,
    /// The `>` or `/>` that ends the start tag.
    close: Range<usize>,
    self_closing: bool,
    /// The bytes between the start tag and the end tag.
    content: Range<usize>,
    /// The end of the last attribute (namespace declarations included) or of the name.
    attributes_end: usize,
}

#[derive(Clone, Debug)]
struct Attribute {
    range: Range<usize>,
    name: Range<usize>,
    /// The bytes inside the quotes.
    value: Range<usize>,
    quote: char,
    /// The start of the white space before the attribute.
    lead: usize,
}

impl Place {
    fn range(&self, text_len: usize) -> Range<usize> {
        match self {
            Place::Document => 0..text_len,
            Place::Element(e) => e.range.clone(),
            Place::Attribute(a) => a.range.clone(),
            Place::Text(r) | Place::Comment(r) => r.clone(),
            Place::Pi { range, .. } => range.clone(),
        }
    }
}

fn node_range(n: &SyntaxNode) -> Range<usize> {
    usize::from(n.text_range().start())..usize::from(n.text_range().end())
}

fn token_range(t: &SyntaxToken) -> Range<usize> {
    usize::from(t.text_range().start())..usize::from(t.text_range().end())
}

fn tokens(n: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    n.children_with_tokens().filter_map(|c| c.into_token())
}

/// A child of an element in the syntax tree as the data model counts children.
enum Child {
    Text(Range<usize>),
    Node(SyntaxNode),
}

struct Mapper<'a> {
    xot: &'a Xot,
    places: HashMap<Node, Place>,
}

impl Mapper<'_> {
    fn map(text: &str, xot: &Xot, document: Node) -> HashMap<Node, Place> {
        let parsed = xmlcraft_syntax::parse(text);
        let root = parsed.syntax();
        let mut m = Mapper { xot, places: HashMap::new() };
        m.places.insert(document, Place::Document);
        let syntax: Vec<SyntaxNode> =
            root.children().filter(|c| matches!(c.kind(), SyntaxKind::Element | SyntaxKind::Comment | SyntaxKind::ProcessingInstruction)).collect();
        let nodes: Vec<Node> = xot.children(document).filter(|c| !xot.is_text(*c)).collect();
        if syntax.len() == nodes.len() {
            for (s, n) in syntax.iter().zip(nodes) {
                if !m.node(s, n, 0) {
                    break;
                }
            }
        }
        m.places
    }

    /// Map one node; false when the trees disagree.
    fn node(&mut self, s: &SyntaxNode, n: Node, depth: usize) -> bool {
        match s.kind() {
            SyntaxKind::Element if self.xot.is_element(n) => {
                self.element(s, n, depth);
                true
            }
            SyntaxKind::Comment if self.xot.is_comment(n) => {
                self.places.insert(n, Place::Comment(node_range(s)));
                true
            }
            SyntaxKind::ProcessingInstruction if self.xot.is_processing_instruction(n) => {
                let Some(target) = tokens(s).find(|t| t.kind() == SyntaxKind::PiTarget) else { return false };
                self.places.insert(n, Place::Pi { range: node_range(s), target: token_range(&target) });
                true
            }
            _ => false,
        }
    }

    fn element(&mut self, s: &SyntaxNode, n: Node, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let Some(start) = s.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return };
        let Some(name) = tokens(&start).find(|t| t.kind() == SyntaxKind::Name) else { return };
        let Some(close) = tokens(&start).find(|t| matches!(t.kind(), SyntaxKind::Gt | SyntaxKind::SlashGt)) else { return };
        let self_closing = close.kind() == SyntaxKind::SlashGt;
        let close = token_range(&close);
        let end = s.children().find(|c| c.kind() == SyntaxKind::EndTag);
        let end_name = end.as_ref().and_then(|e| tokens(e).find(|t| t.kind() == SyntaxKind::Name)).map(|t| token_range(&t));
        let content = match (&end, self_closing) {
            (_, true) => close.end..close.end,
            (Some(e), false) if end_name.is_some() => close.end..node_range(e).start,
            _ => return,
        };
        let attributes: Vec<SyntaxNode> = start.children().filter(|c| c.kind() == SyntaxKind::Attribute).collect();
        let name_range = token_range(&name);
        let attributes_end = attributes.last().map_or(name_range.end, |a| node_range(a).end);
        self.places.insert(
            n,
            Place::Element(Element {
                range: node_range(s),
                name: name_range,
                end_name: if self_closing { None } else { end_name },
                close,
                self_closing,
                content,
                attributes_end,
            }),
        );
        // the attributes, in order, namespace declarations left out
        let written: Vec<&SyntaxNode> = attributes.iter().filter(|a| !is_declaration(a)).collect();
        let nodes = attribute_nodes(self.xot, n);
        if written.len() == nodes.len() {
            for (a, x) in written.into_iter().zip(nodes) {
                let local = node_name(self.xot, x).map(|(l, _)| l).unwrap_or_default();
                let written = tokens(a).find(|t| t.kind() == SyntaxKind::Name).map(|t| t.text().to_owned()).unwrap_or_default();
                if let Some(place) = attribute(a)
                    && written.rsplit(':').next() == Some(local.as_str())
                {
                    self.places.insert(x, Place::Attribute(place));
                }
            }
        }
        // the children
        let mut children: Vec<Child> = Vec::new();
        for c in s.children_with_tokens() {
            if let Some(t) = c.as_token() {
                if matches!(t.kind(), SyntaxKind::Text | SyntaxKind::CharRef | SyntaxKind::EntityRef) {
                    push_text(&mut children, token_range(t));
                }
            } else if let Some(node) = c.as_node() {
                match node.kind() {
                    SyntaxKind::CData => push_text(&mut children, node_range(node)),
                    SyntaxKind::Element | SyntaxKind::Comment | SyntaxKind::ProcessingInstruction => children.push(Child::Node(node.clone())),
                    _ => {}
                }
            }
        }
        let nodes: Vec<Node> = self.xot.children(n).collect();
        if children.len() != nodes.len() {
            return;
        }
        for (c, x) in children.into_iter().zip(nodes) {
            match c {
                Child::Text(r) if self.xot.is_text(x) => {
                    self.places.insert(x, Place::Text(r));
                }
                Child::Node(sn) => {
                    if !self.node(&sn, x, depth.saturating_add(1)) {
                        return;
                    }
                }
                Child::Text(_) => return,
            }
        }
    }
}

fn push_text(children: &mut Vec<Child>, r: Range<usize>) {
    if let Some(Child::Text(open)) = children.last_mut() {
        open.end = r.end;
    } else {
        children.push(Child::Text(r));
    }
}

fn is_declaration(attribute: &SyntaxNode) -> bool {
    tokens(attribute).find(|t| t.kind() == SyntaxKind::Name).is_some_and(|t| t.text() == "xmlns" || t.text().starts_with("xmlns:"))
}

fn attribute(a: &SyntaxNode) -> Option<Attribute> {
    let name = tokens(a).find(|t| t.kind() == SyntaxKind::Name)?;
    let value = a.children().find(|c| c.kind() == SyntaxKind::AttrValue)?;
    let quotes: Vec<SyntaxToken> = tokens(&value).filter(|t| t.kind() == SyntaxKind::Quote).collect();
    let (open, close) = match quotes.as_slice() {
        [open, close] => (open, close),
        _ => return None,
    };
    let quote = open.text().chars().next()?;
    let lead = match a.prev_sibling_or_token() {
        Some(p) if p.kind() == SyntaxKind::Whitespace => usize::from(p.text_range().start()),
        _ => node_range(a).start,
    };
    Some(Attribute { range: node_range(a), name: token_range(&name), value: token_range(open).end..token_range(close).start, quote, lead })
}

/// The line ending most lines of the text end with (`\n` for a text of one line).
pub(crate) fn dominant_eol(text: &str) -> &'static str {
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let b = text.as_bytes();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'\r' {
            if b.get(i + 1) == Some(&b'\n') {
                crlf += 1;
                i += 1;
            } else {
                cr += 1;
            }
        } else if c == b'\n' {
            lf += 1;
        }
        i += 1;
    }
    if crlf > lf && crlf >= cr {
        "\r\n"
    } else if cr > lf && cr > crlf {
        "\r"
    } else {
        "\n"
    }
}

/// The white space from the start of the line to `pos`, if there is nothing else.
fn indent_before(text: &str, pos: usize) -> Option<&str> {
    let head = text.get(..pos)?;
    let start = head.rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let indent = head.get(start..)?;
    indent.chars().all(|c| c == ' ' || c == '\t').then_some(indent)
}

/// The end of the line (after its line break) when only white space follows `pos` on it.
fn blank_after(text: &str, pos: usize) -> Option<usize> {
    let rest = text.get(pos..)?;
    let skip = rest.find(|c| c != ' ' && c != '\t')?;
    let after = pos + skip;
    match rest.get(skip..)?.as_bytes() {
        [b'\r', b'\n', ..] => Some(after + 2),
        [b'\n', ..] | [b'\r', ..] => Some(after + 1),
        _ => None,
    }
}

fn is_blank(s: &str) -> bool {
    s.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

/// Character data for content: `&`, `<` and `>` escaped, `\r` as a reference, line breaks as the document's.
fn escape_text(s: &str, eol: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str(eol),
            c => out.push(c),
        }
    }
}

/// An attribute value between `quote`s: what attribute-value normalization would change written as references.
fn escape_attribute(s: &str, quote: char, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' if quote == '"' => out.push_str("&quot;"),
            '\'' if quote == '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn with_eol(s: &str, eol: &str) -> String {
    s.replace('\n', eol)
}

/// Namespace bindings in scope (the last binding of a prefix wins).
#[derive(Clone, Default)]
struct Scope(Vec<(String, String)>);

impl Scope {
    fn of(xot: &Xot, element: Option<Node>) -> Scope {
        let mut s = Scope::default();
        if let Some(e) = element.filter(|e| xot.is_element(*e)) {
            for (p, n) in xot.namespaces_in_scope(e) {
                s.0.push((xot.prefix_str(p).to_owned(), xot.namespace_str(n).to_owned()));
            }
        }
        s
    }

    fn get(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some(XML_NS);
        }
        match self.0.iter().rev().find(|(p, _)| p == prefix) {
            Some((_, u)) => Some(u.as_str()),
            None if prefix.is_empty() => Some(""),
            None => None,
        }
    }

    fn bind(&mut self, prefix: &str, namespace: &str, declarations: &mut Vec<(String, String)>) {
        self.0.push((prefix.to_owned(), namespace.to_owned()));
        declarations.push((prefix.to_owned(), namespace.to_owned()));
    }

    /// The prefix for an element name (`hint`: the prefix it was built with), declaring it when it is not in scope.
    fn element_prefix(&mut self, namespace: &str, hint: &str, declarations: &mut Vec<(String, String)>) -> String {
        if namespace == XML_NS {
            return "xml".into();
        }
        if self.get(hint) == Some(namespace) {
            return hint.to_owned();
        }
        // (An unprefixed name gets the default namespace it needs; a prefixed one its prefix, shadowing another binding of it
        // only on the new node.)
        self.bind(hint, namespace, declarations);
        hint.to_owned()
    }

    /// The prefix for an attribute name: none for no namespace, else a prefix bound to its namespace (the one it was built with
    /// if it can be), declared when needed.
    fn attribute_prefix(&mut self, namespace: &str, hint: &str, declarations: &mut Vec<(String, String)>) -> String {
        if namespace.is_empty() {
            return String::new();
        }
        if namespace == XML_NS {
            return "xml".into();
        }
        if !hint.is_empty() && self.get(hint) == Some(namespace) {
            return hint.to_owned();
        }
        if !hint.is_empty() && self.get(hint).is_none() {
            self.bind(hint, namespace, declarations);
            return hint.to_owned();
        }
        let bound = self.0.iter().rev().map(|(p, _)| p.clone()).find(|p| !p.is_empty() && self.get(p) == Some(namespace));
        if let Some(p) = bound {
            return p;
        }
        let mut i = 0usize;
        let fresh = loop {
            let p = format!("ns{i}");
            if self.get(&p).is_none() {
                break p;
            }
            i = i.saturating_add(1);
        };
        self.bind(&fresh, namespace, declarations);
        fresh
    }
}

fn qualified(prefix: &str, local: &str) -> String {
    if prefix.is_empty() { local.to_owned() } else { format!("{prefix}:{local}") }
}

fn declarations_text(declarations: &[(String, String)], out: &mut String) {
    for (p, u) in declarations {
        out.push(' ');
        out.push_str(&qualified(if p.is_empty() { "" } else { "xmlns" }, if p.is_empty() { "xmlns" } else { p }));
        out.push_str("=\"");
        escape_attribute(u, '"', out);
        out.push('"');
    }
}

/// Declarations, then `rest` (attributes of a start tag that replace an attribute: no space before the first).
fn joined(declarations: &[(String, String)], rest: &str) -> String {
    let mut text = String::new();
    declarations_text(declarations, &mut text);
    text.push(' ');
    text.push_str(rest);
    text.trim_start().to_owned()
}

/// Writes nodes of the content (built by the query, or copied from a document) as XML text for a place with `scope`.
struct Writer<'a> {
    xot: &'a Xot,
    eol: &'a str,
    out: String,
}

impl Writer<'_> {
    fn hint(&self, node: Node, namespace: &str) -> String {
        if namespace.is_empty() {
            return String::new();
        }
        self.xot
            .namespace(namespace)
            .and_then(|ns| self.xot.prefix_for_namespace(node, ns))
            .map(|p| self.xot.prefix_str(p).to_owned())
            .unwrap_or_default()
    }

    /// One attribute (` name="value"`, with the declarations its prefix needs) for an element with `scope`.
    fn attribute(&mut self, a: Node, scope: &mut Scope, declarations: &mut Vec<(String, String)>) -> String {
        let (local, ns) = node_name(self.xot, a).unwrap_or_default();
        let hint = attribute_prefix(self.xot, a, &ns).unwrap_or_default();
        let prefix = scope.attribute_prefix(&ns, &hint, declarations);
        let value = self.xot.attribute_node(a).map(|v| v.value().to_owned()).unwrap_or_default();
        let mut s = format!("{}=\"", qualified(&prefix, &local));
        escape_attribute(&value, '"', &mut s);
        s.push('"');
        s
    }

    fn node(&mut self, n: Node, scope: &Scope) -> Result<(), EditError> {
        let mut scopes: Vec<Scope> = vec![scope.clone()];
        let mut names: Vec<String> = Vec::new();
        for edge in self.xot.traverse(n) {
            if self.out.len() > MAX_TEXT {
                return Err(EditError(format!("the changes would insert more than {MAX_TEXT} bytes")));
            }
            match edge {
                NodeEdge::Start(x) => match self.xot.value(x) {
                    Value::Text(t) => escape_text(t.get(), self.eol, &mut self.out),
                    Value::Comment(c) => {
                        self.out.push_str("<!--");
                        self.out.push_str(&with_eol(c.get(), self.eol));
                        self.out.push_str("-->");
                    }
                    Value::ProcessingInstruction(pi) => {
                        let target = self.xot.name_ns_str(pi.target()).0.to_owned();
                        self.out.push_str("<?");
                        self.out.push_str(&target);
                        if let Some(d) = pi.data().filter(|d| !d.is_empty()) {
                            self.out.push(' ');
                            self.out.push_str(&with_eol(d, self.eol));
                        }
                        self.out.push_str("?>");
                    }
                    Value::Element(_) => {
                        let mut s = scopes.last().cloned().unwrap_or_default();
                        let mut declarations = Vec::new();
                        // the element's own declarations (its content may use them, in QName values)
                        for (p, u) in self.xot.namespaces(x).iter() {
                            let (p, u) = (self.xot.prefix_str(p).to_owned(), self.xot.namespace_str(*u).to_owned());
                            if s.get(&p) != Some(u.as_str()) {
                                s.bind(&p, &u, &mut declarations);
                            }
                        }
                        let (local, ns) = node_name(self.xot, x).unwrap_or_default();
                        let hint = self.hint(x, &ns);
                        let prefix = s.element_prefix(&ns, &hint, &mut declarations);
                        let name = qualified(&prefix, &local);
                        let attributes: Vec<String> =
                            attribute_nodes(self.xot, x).into_iter().map(|a| self.attribute(a, &mut s, &mut declarations)).collect();
                        self.out.push('<');
                        self.out.push_str(&name);
                        declarations_text(&declarations, &mut self.out);
                        for a in attributes {
                            self.out.push(' ');
                            self.out.push_str(&a);
                        }
                        if self.xot.first_child(x).is_none() {
                            self.out.push_str("/>");
                        } else {
                            self.out.push('>');
                        }
                        scopes.push(s);
                        names.push(name);
                    }
                    _ => {}
                },
                NodeEdge::End(x) => {
                    if self.xot.is_element(x) {
                        scopes.pop();
                        let name = names.pop().unwrap_or_default();
                        if self.xot.first_child(x).is_some() {
                            self.out.push_str("</");
                            self.out.push_str(&name);
                            self.out.push('>');
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// One edit a primitive makes (before the edits at one place are joined).
#[derive(Clone, Debug)]
struct Piece {
    range: Range<usize>,
    text: String,
    /// The order of insertions at one place: after the node before (0), as first (1), into (2), as last (3), before the node
    /// after (4).
    rank: u8,
    /// The order within a rank.
    tie: usize,
    owners: Vec<usize>,
    /// The line a deleted node stands alone on (its bytes with its indentation and line break).
    line: Option<Range<usize>>,
}

const AFTER: u8 = 0;
const FIRST: u8 = 1;
const INTO: u8 = 2;
const LAST: u8 = 3;
const BEFORE: u8 = 4;

/// What a self-closing element gets: content between a new `>` and a new end tag.
#[derive(Default)]
struct Opened {
    parts: Vec<(u8, usize, String)>,
    owners: Vec<usize>,
}

struct Planner<'a> {
    text: &'a str,
    xot: &'a Xot,
    eol: &'static str,
    places: HashMap<Node, Place>,
    /// Declarations the edits add to elements of the document.
    added: HashMap<Node, Scope>,
    /// The names elements are renamed to (for their new end tags).
    renamed: HashMap<Node, String>,
    pieces: Vec<Piece>,
    opened: HashMap<Node, Opened>,
    /// Text nodes other primitives change (whose white space is not to be used for layout).
    targets: HashSet<Node>,
    /// New nodes go on lines of their own and deleted ones take their line, where the layout is obvious.
    layout: bool,
}

impl Planner<'_> {
    fn place(&self, n: Node) -> Result<&Place, EditError> {
        self.places.get(&n).ok_or_else(|| {
            EditError(format!(
                "the place in the text of a node the query changes is not known (the document may nest deeper than {MAX_DEPTH} levels, \
                 or use entities that expand to markup): nothing was changed"
            ))
        })
    }

    /// The bindings in scope for the content of `element` (none for the document), with what the edits declare on it.
    fn scope(&self, element: Option<Node>) -> Scope {
        let mut s = Scope::of(self.xot, element);
        if let Some(e) = element
            && let Some(added) = self.added.get(&e)
        {
            s.0.extend(added.0.iter().cloned());
        }
        s
    }

    fn declare(&mut self, element: Node, declarations: &[(String, String)]) {
        let entry = self.added.entry(element).or_default();
        entry.0.extend(declarations.iter().cloned());
    }

    /// The content nodes as text; with `layout` (a line break and indentation) between them when they are all markup.
    fn content(&self, nodes: &[Node], scope: &Scope, layout: Option<&str>) -> Result<(String, bool), EditError> {
        let markup = !nodes.is_empty() && nodes.iter().all(|n| !self.xot.is_text(*n) && !self.xot.is_attribute_node(*n));
        let mut w = Writer { xot: self.xot, eol: self.eol, out: String::new() };
        for (i, &n) in nodes.iter().enumerate() {
            if self.xot.is_attribute_node(n) {
                continue;
            }
            if i > 0
                && markup
                && let Some(l) = layout
            {
                w.out.push_str(l);
            }
            w.node(n, scope)?;
        }
        Ok((w.out, markup))
    }

    fn piece(&mut self, range: Range<usize>, text: String, rank: u8, tie: usize, owner: usize) {
        self.pieces.push(Piece { range, text, rank, tie, owners: vec![owner], line: None });
    }

    fn parent_element(&self, n: Node) -> Option<Node> {
        self.xot.parent(n).filter(|p| self.xot.is_element(*p))
    }

    /// The bytes a node alone on its line would take with it when deleted.
    fn own_line(&self, n: Node, range: &Range<usize>) -> Option<Range<usize>> {
        if !self.layout {
            return None;
        }
        let indent = indent_before(self.text, range.start)?;
        let end = blank_after(self.text, range.end)?;
        let blank = |s: Option<Node>| s.is_none_or(|s| self.xot.text_str(s).is_some_and(is_blank) || !self.xot.is_text(s));
        if self.xot.parent(n).is_some_and(|p| self.xot.is_element(p)) && !(blank(self.xot.previous_sibling(n)) && blank(self.xot.next_sibling(n))) {
            return None;
        }
        Some(range.start.saturating_sub(indent.len())..end)
    }

    fn primitive(&mut self, i: usize, p: &Primitive) -> Result<(), EditError> {
        let place = self.place(p.target)?.clone();
        let eol = self.eol;
        let tie_forward = i;
        // (Later primitives' nodes go nearer the target for insertAfter and insertAsFirst, as the tree applies them.)
        let tie_backward = usize::MAX - i;
        match (p.kind, &place) {
            (Kind::InsertBefore | Kind::InsertAfter, _) => {
                let range = place.range(self.text.len());
                let scope = self.scope(self.parent_element(p.target));
                let alone = self.layout
                    && !matches!(place, Place::Text(_))
                    && blank_after(self.text, range.end).is_some()
                    && indent_before(self.text, range.start).is_some();
                let indent = indent_before(self.text, range.start).unwrap_or_default().to_owned();
                let layout = format!("{eol}{indent}");
                let (content, markup) = self.content(&p.nodes, &scope, alone.then_some(layout.as_str()))?;
                let lay = alone && markup;
                if p.kind == Kind::InsertBefore {
                    let text = if lay { format!("{content}{layout}") } else { content };
                    self.piece(range.start..range.start, text, BEFORE, tie_forward, i);
                } else {
                    let text = if lay { format!("{layout}{content}") } else { content };
                    self.piece(range.end..range.end, text, AFTER, tie_backward, i);
                }
            }
            (Kind::InsertFirst | Kind::InsertInto | Kind::InsertLast, Place::Document) => {
                let scope = Scope::default();
                let (content, _) = self.content(&p.nodes, &scope, Some(eol))?;
                if p.kind == Kind::InsertFirst {
                    let first = self
                        .xot
                        .children(p.target)
                        .filter_map(|c| self.places.get(&c).map(|pl| pl.range(self.text.len()).start))
                        .min()
                        .unwrap_or(self.text.len());
                    self.piece(first..first, format!("{content}{eol}"), FIRST, tie_backward, i);
                } else {
                    let end = self.text.len();
                    let text = if self.text.ends_with(['\n', '\r']) { format!("{content}{eol}") } else { format!("{eol}{content}") };
                    let rank = if p.kind == Kind::InsertInto { INTO } else { LAST };
                    self.piece(end..end, text, rank, tie_forward, i);
                }
            }
            (Kind::InsertFirst | Kind::InsertInto | Kind::InsertLast, Place::Element(e)) => {
                let scope = self.scope(Some(p.target));
                let rank = match p.kind {
                    Kind::InsertFirst => FIRST,
                    Kind::InsertInto => INTO,
                    _ => LAST,
                };
                let tie = if p.kind == Kind::InsertFirst { tie_backward } else { tie_forward };
                if e.self_closing {
                    let (content, _) = self.content(&p.nodes, &scope, None)?;
                    let o = self.opened.entry(p.target).or_default();
                    o.parts.push((rank, tie, content));
                    o.owners.push(i);
                    return Ok(());
                }
                let layout = self.child_layout(p.target, e, p.kind == Kind::InsertFirst);
                let (content, markup) = self.content(&p.nodes, &scope, layout.as_ref().map(|(_, l)| l.as_str()))?;
                match layout {
                    Some((at, l)) if markup => self.piece(at..at, format!("{l}{content}"), rank, tie, i),
                    _ => {
                        let at = if p.kind == Kind::InsertFirst { e.content.start } else { e.content.end };
                        self.piece(at..at, content, rank, tie, i);
                    }
                }
            }
            (Kind::InsertAttributes, Place::Element(e)) => {
                let mut scope = self.scope(Some(p.target));
                let mut declarations = Vec::new();
                let mut w = Writer { xot: self.xot, eol, out: String::new() };
                let attributes: Vec<String> = p.nodes.iter().map(|&a| w.attribute(a, &mut scope, &mut declarations)).collect();
                let mut text = String::new();
                declarations_text(&declarations, &mut text);
                for a in attributes {
                    text.push(' ');
                    text.push_str(&a);
                }
                self.declare(p.target, &declarations);
                self.piece(e.attributes_end..e.attributes_end, text, AFTER, tie_forward, i);
            }
            (Kind::Delete, Place::Attribute(a)) => self.piece(a.lead..a.range.end, String::new(), 0, tie_forward, i),
            (Kind::Delete, Place::Text(r)) => self.piece(r.clone(), String::new(), 0, tie_forward, i),
            (Kind::Delete, Place::Element(_) | Place::Comment(_) | Place::Pi { .. }) => {
                let range = place.range(self.text.len());
                let line = self.own_line(p.target, &range);
                self.pieces.push(Piece { range, text: String::new(), rank: 0, tie: tie_forward, owners: vec![i], line });
            }
            (Kind::ReplaceNode, Place::Attribute(a)) => {
                let Some(parent) = self.parent_element(p.target) else { return Ok(()) };
                if p.nodes.is_empty() {
                    self.piece(a.lead..a.range.end, String::new(), 0, tie_forward, i);
                    return Ok(());
                }
                let mut scope = self.scope(Some(parent));
                let mut declarations = Vec::new();
                let mut w = Writer { xot: self.xot, eol, out: String::new() };
                let attributes: Vec<String> = p.nodes.iter().map(|&n| w.attribute(n, &mut scope, &mut declarations)).collect();
                let text = joined(&declarations, &attributes.join(" "));
                self.declare(parent, &declarations);
                self.piece(a.range.clone(), text, 0, tie_forward, i);
            }
            (Kind::ReplaceNode, Place::Element(_) | Place::Comment(_) | Place::Pi { .. } | Place::Text(_)) => {
                let range = place.range(self.text.len());
                let scope = self.scope(self.parent_element(p.target));
                let (content, _) = self.content(&p.nodes, &scope, None)?;
                let line = if content.is_empty() && !matches!(place, Place::Text(_)) { self.own_line(p.target, &range) } else { None };
                self.pieces.push(Piece { range, text: content, rank: 0, tie: tie_forward, owners: vec![i], line });
            }
            (Kind::ReplaceValue, Place::Attribute(a)) => {
                let mut text = String::new();
                escape_attribute(&p.value, a.quote, &mut text);
                self.piece(a.value.clone(), text, 0, tie_forward, i);
            }
            (Kind::ReplaceValue, Place::Text(r)) => {
                let mut text = String::new();
                escape_text(&p.value, eol, &mut text);
                self.piece(r.clone(), text, 0, tie_forward, i);
            }
            (Kind::ReplaceValue, Place::Comment(r)) => {
                let inner = r.start.saturating_add(4)..r.end.saturating_sub(3).max(r.start.saturating_add(4));
                self.piece(inner, with_eol(&p.value, eol), 0, tie_forward, i);
            }
            (Kind::ReplaceValue, Place::Pi { range, target }) => {
                let data = target.end..range.end.saturating_sub(2).max(target.end);
                let text = if p.value.is_empty() { String::new() } else { format!(" {}", with_eol(&p.value, eol)) };
                self.piece(data, text, 0, tie_forward, i);
            }
            (Kind::ReplaceElementContent, Place::Element(e)) => {
                let mut text = String::new();
                escape_text(&p.value, eol, &mut text);
                if e.self_closing {
                    if !text.is_empty() {
                        let o = self.opened.entry(p.target).or_default();
                        o.parts.push((INTO, tie_forward, text));
                        o.owners.push(i);
                    }
                } else if !(text.is_empty() && e.content.is_empty()) {
                    self.piece(e.content.clone(), text, 0, tie_forward, i);
                }
            }
            (Kind::Rename, Place::Element(e)) => {
                let Some(q) = &p.name else { return Ok(()) };
                let mut scope = self.scope(Some(p.target));
                let mut declarations = Vec::new();
                if q.prefix.is_empty() && scope.get("") != Some(q.namespace.as_str()) {
                    return Err(EditError("renaming the element would change the default namespace of its content".into()));
                }
                let prefix = scope.element_prefix(&q.namespace, &q.prefix, &mut declarations);
                let name = qualified(&prefix, &q.local);
                let mut start = name.clone();
                declarations_text(&declarations, &mut start);
                self.declare(p.target, &declarations);
                self.piece(e.name.clone(), start, 0, tie_forward, i);
                if let Some(end) = &e.end_name {
                    self.piece(end.clone(), name.clone(), 0, tie_forward, i);
                }
                self.renamed.insert(p.target, name);
            }
            (Kind::Rename, Place::Attribute(a)) => {
                let Some(q) = &p.name else { return Ok(()) };
                let Some(parent) = self.parent_element(p.target) else { return Ok(()) };
                let mut scope = self.scope(Some(parent));
                let mut declarations = Vec::new();
                let prefix = scope.attribute_prefix(&q.namespace, &q.prefix, &mut declarations);
                let text = joined(&declarations, &qualified(&prefix, &q.local));
                self.declare(parent, &declarations);
                self.piece(a.name.clone(), text, 0, tie_forward, i);
            }
            (Kind::Rename, Place::Pi { target, .. }) => {
                let Some(q) = &p.name else { return Ok(()) };
                self.piece(target.clone(), q.local.clone(), 0, tie_forward, i);
            }
            _ => return Err(EditError(format!("{} cannot be applied to this node (a bug)", p.kind.name()))),
        }
        Ok(())
    }

    /// Where and with which line break and indentation new children go on lines of their own, when the element's children
    /// already do (for the first child: after the start tag; else after the last child).
    fn child_layout(&self, element: Node, e: &Element, first: bool) -> Option<(usize, String)> {
        if !self.layout {
            return None;
        }
        let content = self.text.get(e.content.clone())?;
        let children: Vec<Node> = self.xot.children(element).collect();
        let markup = |n: &Node| !self.xot.is_text(*n);
        if first {
            // white space with a line break, then markup
            let ws_len = content.len() - content.trim_start_matches([' ', '\t', '\r', '\n']).len();
            let ws = content.get(..ws_len)?;
            if !ws.contains(['\n', '\r']) || ws_len == content.len() {
                return None;
            }
            if let Some(t) = children.first().filter(|n| self.xot.is_text(**n))
                && (self.targets.contains(t) || !self.xot.text_str(*t).is_some_and(is_blank))
            {
                return None;
            }
            let indent = ws.rsplit(['\n', '\r']).next().unwrap_or_default();
            Some((e.content.start, format!("{}{indent}", self.eol)))
        } else {
            let trimmed = content.trim_end_matches([' ', '\t', '\r', '\n']);
            let ws = content.get(trimmed.len()..)?;
            if !ws.contains(['\n', '\r']) || !trimmed.ends_with('>') {
                return None;
            }
            if let Some(t) = children.last().filter(|n| self.xot.is_text(**n))
                && (self.targets.contains(t) || !self.xot.text_str(*t).is_some_and(is_blank))
            {
                return None;
            }
            let last = children.iter().rev().find(|n| markup(n))?;
            let start = self.places.get(last)?.range(self.text.len()).start;
            let indent = indent_before(self.text, start)?;
            Some((e.content.start + trimmed.len(), format!("{}{indent}", self.eol)))
        }
    }

    /// The `/>` of each self-closing element that gets content becomes `>`, the content, and an end tag.
    fn open_elements(&mut self) {
        let opened = std::mem::take(&mut self.opened);
        for (element, mut o) in opened {
            let Some(Place::Element(e)) = self.places.get(&element) else { continue };
            let close = e.close.clone();
            let name = match self.renamed.get(&element) {
                Some(n) => n.clone(),
                None => self.text.get(e.name.clone()).unwrap_or_default().to_owned(),
            };
            o.parts.sort_by_key(|(rank, tie, _)| (*rank, *tie));
            let mut text = String::from(">");
            for (_, _, part) in &o.parts {
                text.push_str(part);
            }
            text.push_str("</");
            text.push_str(&name);
            text.push('>');
            self.pieces.push(Piece { range: close, text, rank: 0, tie: 0, owners: o.owners, line: None });
        }
    }
}

/// Why a primitive makes no edit of its own (§8.2.3: what another primitive deletes or replaces takes it along).
fn superseded(xot: &Xot, root: Node, list: &[Primitive]) -> Vec<Option<&'static str>> {
    let mut gone: HashSet<Node> = HashSet::new();
    let mut replaced: HashSet<Node> = HashSet::new();
    let mut content: HashSet<Node> = HashSet::new();
    for p in list {
        match p.kind {
            Kind::Delete => {
                gone.insert(p.target);
            }
            Kind::ReplaceNode => {
                gone.insert(p.target);
                replaced.insert(p.target);
            }
            Kind::ReplaceElementContent => {
                content.insert(p.target);
            }
            _ => {}
        }
    }
    let inside = |t: Node| -> bool {
        let mut cur = t;
        if xot.is_attribute_node(t) {
            let Some(p) = xot.parent(t) else { return false };
            if gone.contains(&p) {
                return true;
            }
            cur = p;
        }
        while let Some(p) = xot.parent(cur) {
            if gone.contains(&p) || content.contains(&p) {
                return true;
            }
            cur = p;
        }
        false
    };
    let mut deleted: HashSet<Node> = HashSet::new();
    list.iter()
        .map(|p| {
            if xot.root(p.target) != root {
                return Some(NOT_IN_DOCUMENT);
            }
            if inside(p.target) {
                return Some(INSIDE);
            }
            match p.kind {
                Kind::Delete if replaced.contains(&p.target) => Some(GONE),
                Kind::Delete if !deleted.insert(p.target) => Some(DELETED_AGAIN),
                Kind::Delete | Kind::ReplaceNode | Kind::InsertBefore | Kind::InsertAfter => None,
                Kind::InsertInto | Kind::InsertFirst | Kind::InsertLast if content.contains(&p.target) => Some(CONTENT_REPLACED),
                _ if gone.contains(&p.target) => Some(GONE),
                _ => None,
            }
        })
        .collect()
}

/// The edits of the text `text` (the context document, whose tree in `xot` has the document node `root`) that apply `list`;
/// with `layout`, new nodes go on lines of their own and deleted nodes take their line where the layout is obvious. (Layout
/// white space can join text another primitive writes beside it; the caller's check then plans again without it.)
pub(crate) fn plan(text: &str, xot: &Xot, root: Node, list: &[Primitive], layout: bool) -> Result<Plan, EditError> {
    let places = Mapper::map(text, xot, root);
    let reasons = superseded(xot, root, list);
    let mut planner = Planner {
        text,
        xot,
        eol: dominant_eol(text),
        places,
        added: HashMap::new(),
        renamed: HashMap::new(),
        pieces: Vec::new(),
        opened: HashMap::new(),
        targets: list.iter().zip(&reasons).filter(|(_, r)| r.is_none()).map(|(p, _)| p.target).collect(),
        layout,
    };
    // (In the order of application: renames and new attributes declare prefixes the content then sees.)
    let mut order: Vec<usize> = (0..list.len()).filter(|&i| reasons.get(i).is_some_and(Option::is_none)).collect();
    order.sort_by_key(|&i| list.get(i).map_or(0, |p| p.kind.step()));
    for i in order {
        if let Some(p) = list.get(i) {
            planner.primitive(i, p)?;
        }
    }
    planner.open_elements();
    let mut pieces = planner.pieces;
    // a deleted node takes its line along when nothing else edits that line
    let spots: Vec<(Range<usize>, Vec<usize>)> = pieces.iter().map(|p| (p.range.clone(), p.owners.clone())).collect();
    // (The deletions that keep their line: their bytes and the line break with indentation a new neighbour brings.)
    let mut kept: Vec<(Range<usize>, String)> = Vec::new();
    for p in &mut pieces {
        if let Some(line) = p.line.take() {
            let touched = spots.iter().any(|(r, owners)| {
                *owners != p.owners
                    && if r.is_empty() { line.start <= r.start && r.start < line.end } else { r.start < line.end && r.end > line.start }
            });
            if !touched {
                p.range = line;
            } else if let Some(indent) = text.get(line.start..p.range.start) {
                kept.push((p.range.clone(), format!("{}{indent}", planner.eol)));
            }
        }
    }
    // Where new markup goes right before or after a deleted node, it takes that node's line: it gives up the line break of its own,
    // or an empty line would stay behind.
    for (gone, layout) in kept {
        if let Some(before) = pieces.iter_mut().find(|q| q.range == (gone.start..gone.start) && q.text.ends_with(&layout)) {
            before.text.truncate(before.text.len().saturating_sub(layout.len()));
        } else if let Some(after) = pieces.iter_mut().find(|q| q.range == (gone.end..gone.end) && q.text.starts_with(&layout)) {
            after.text.drain(..layout.len());
        }
    }
    pieces.sort_by_key(|p| (p.range.start, !p.range.is_empty(), p.rank, p.tie));
    let total: usize = pieces.iter().map(|p| p.text.len()).fold(0usize, usize::saturating_add);
    if total > MAX_TEXT {
        return Err(EditError(format!("the changes would insert more than {MAX_TEXT} bytes")));
    }
    // the edits: pieces that touch are joined into one
    let mut edits: Vec<TextEdit> = Vec::new();
    for p in &pieces {
        match edits.last_mut() {
            Some(last) if p.range.start < last.range.end => {
                return Err(EditError("two changes overlap in the text (a bug): nothing was changed".into()));
            }
            Some(last) if p.range.start == last.range.end => {
                last.range.end = p.range.end;
                last.text.push_str(&p.text);
            }
            _ => edits.push(TextEdit { range: p.range.clone(), text: p.text.clone() }),
        }
    }
    edits.retain(|e| !(e.range.is_empty() && e.text.is_empty()));
    // what each primitive does
    let planned = list
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let note = reasons.get(i).copied().flatten();
            let own: Vec<&Piece> = pieces.iter().filter(|p| p.owners.contains(&i)).collect();
            let (Some(start), Some(end)) = (own.iter().map(|p| p.range.start).min(), own.iter().map(|p| p.range.end).max()) else {
                return Planned { range: None, before: String::new(), after: String::new(), note };
            };
            let before = text.get(start..end).unwrap_or_default();
            let mut after = String::new();
            let mut at = start;
            for p in &own {
                after.push_str(text.get(at..p.range.start).unwrap_or_default());
                after.push_str(&p.text);
                at = p.range.end;
            }
            after.push_str(text.get(at..end).unwrap_or_default());
            Planned { range: Some(start..end), before: excerpt(before), after: excerpt(&after), note }
        })
        .collect();
    Ok(Plan { edits, planned })
}

/// At most [`EXCERPT`] characters of `s`, cut with `…`.
fn excerpt(s: &str) -> String {
    match s.char_indices().nth(EXCERPT) {
        Some((i, _)) => format!("{}…", s.get(..i).unwrap_or_default()),
        None => s.to_owned(),
    }
}

/// `text` with sorted, non-overlapping `edits` applied.
pub(crate) fn apply(text: &str, edits: &[TextEdit]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for e in edits {
        out.push_str(text.get(at..e.range.start)?);
        out.push_str(&e.text);
        at = e.range.end;
    }
    out.push_str(text.get(at..)?);
    Some(out)
}

/// A tree as a list of tokens, to compare two trees: expanded names, attributes in name order, text that is not only white
/// space, comments, processing instructions (prefixes, namespace declarations and white space between markup left out).
pub(crate) fn canonical(xot: &Xot, root: Node) -> Vec<String> {
    let mut out = Vec::new();
    for edge in xot.traverse(root) {
        match edge {
            NodeEdge::Start(n) => match xot.value(n) {
                Value::Element(_) => {
                    let (local, ns) = node_name(xot, n).unwrap_or_default();
                    let mut attributes: Vec<String> = attribute_nodes(xot, n)
                        .into_iter()
                        .map(|a| {
                            let (l, s) = node_name(xot, a).unwrap_or_default();
                            let v = xot.attribute_node(a).map(|v| v.value().to_owned()).unwrap_or_default();
                            format!("{{{s}}}{l}={v:?}")
                        })
                        .collect();
                    attributes.sort();
                    out.push(format!("<{{{ns}}}{local} {}>", attributes.join(" ")));
                }
                Value::Text(t) if !is_blank(t.get()) => out.push(format!("text {:?}", t.get())),
                Value::Comment(c) => out.push(format!("comment {:?}", c.get())),
                Value::ProcessingInstruction(pi) => out.push(format!("pi {} {:?}", xot.name_ns_str(pi.target()).0, pi.data().unwrap_or_default())),
                _ => {}
            },
            NodeEdge::End(n) => {
                if xot.is_element(n) {
                    out.push("</>".into());
                }
            }
        }
    }
    // (Text nodes split by left-out white space cannot occur: adjacent text is one node.)
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dominant_line_ending_is_counted() {
        assert_eq!(dominant_eol("a\r\nb\r\nc\n"), "\r\n");
        assert_eq!(dominant_eol("a\nb\r\nc\n"), "\n");
        assert_eq!(dominant_eol("a\rb\rc"), "\r");
        assert_eq!(dominant_eol("abc"), "\n");
    }

    #[test]
    fn values_are_escaped_for_where_they_go() {
        let mut s = String::new();
        escape_text("a<b&c>d\r\ne]]>", "\r\n", &mut s);
        assert_eq!(s, "a&lt;b&amp;c&gt;d&#13;\r\ne]]&gt;");
        let mut s = String::new();
        escape_attribute("\"q' <&>\t\n", '"', &mut s);
        assert_eq!(s, "&quot;q' &lt;&amp;>&#9;&#10;");
        let mut s = String::new();
        escape_attribute("\"q'", '\'', &mut s);
        assert_eq!(s, "\"q&apos;");
    }

    #[test]
    fn lines_are_found() {
        let t = "<r>\n  <a/>  \n  x<b/>\n</r>";
        let a = t.find("<a/>").unwrap_or_default();
        assert_eq!(indent_before(t, a), Some("  "));
        assert_eq!(blank_after(t, a + 4), Some(a + 7));
        let b = t.find("<b/>").unwrap_or_default();
        assert_eq!(indent_before(t, b), None);
        assert_eq!(blank_after(t, t.len()), None);
        assert_eq!(excerpt(&"é".repeat(EXCERPT + 5)).chars().count(), EXCERPT + 1);
    }
}
