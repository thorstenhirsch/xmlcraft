//! The parser: tokens to a lossless syntax tree, plus the well-formedness and namespace diagnostics.
//!
//! It never fails. Every token goes into the tree exactly once and in order, so the tree's text is the input, byte for byte; broken
//! markup is recovered from (an unclosed element is closed when its parent's end tag shows up, a stray end tag is kept in place) and
//! each recovery is reported as a [`Diagnostic`].
//!
//! It uses no recursion: open elements are a stack, so a document nested a million levels deep costs memory, not the call stack. Past
//! [`Limits::max_depth`] elements stop nesting in the tree (their tags and content become siblings) but are still matched and checked.

mod reparse;

pub use reparse::reparse;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use rowan::{GreenNode, GreenNodeBuilder};

use crate::chars::{is_name_start_char, is_xml_char, is_xml_space};
use crate::diagnostic::{Code, Diagnostic, Severity};
use crate::kinds::{SyntaxKind, SyntaxNode};
use crate::lexer::{Lexer, Mode, Token, TokenKind};
use crate::ns::{NsScope, XML_NAMESPACE, XMLNS_NAMESPACE, is_ncname, split_qname};

/// Caps that keep a hostile or huge document from costing more than it is worth.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Larger documents are not parsed (the tree's offsets are 32-bit, and past this size the editor uses large-file mode).
    pub max_bytes: usize,
    /// Elements nested deeper than this are not nested in the tree.
    pub max_depth: usize,
    /// Diagnostics beyond this many are dropped, with one note saying so.
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_bytes: 256 * 1024 * 1024, max_depth: 1024, max_diagnostics: 10_000 }
    }
}

/// The result of parsing: the tree and what is wrong with the document.
#[derive(Clone, Debug)]
pub struct Parse {
    green: GreenNode,
    diagnostics: Vec<Diagnostic>,
}

impl Parse {
    /// The root node ([`SyntaxKind::Document`]). Its text is the parsed text, unless the text was over [`Limits::max_bytes`].
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity() == Severity::Error)
    }
}

/// Parse `text` with the default [`Limits`].
pub fn parse(text: &str) -> Parse {
    parse_with(text, &Limits::default())
}

pub fn parse_with(text: &str, limits: &Limits) -> Parse {
    if text.len() > limits.max_bytes {
        let mut tree = Tree::new();
        tree.start(SyntaxKind::Document);
        return Parse { green: tree.into_green(), diagnostics: vec![Diagnostic::new(Code::TooLarge, 0..0, Vec::new())] };
    }
    let mut parser = Parser::new(text, limits, Tree::new());
    parser.run();
    parser.finish()
}

/// The nodes and tokens of a text as the parser reads it, in the order of the text: what the tree is built from, for a reader that keeps
/// no tree. Every `start` has its `finish`, and the tokens one after the other are the text.
pub trait Events {
    fn start(&mut self, kind: SyntaxKind);
    fn finish(&mut self);
    fn token(&mut self, kind: SyntaxKind, text: &str);
}

/// Read `text` as [`parse_with`] does, reporting to `events` instead of building a tree (which would not fit in memory for a very large
/// text): the diagnostics are the same. A text over [`Limits::max_bytes`] is not read, and its one diagnostic says so.
pub fn read_events(text: &str, limits: &Limits, events: &mut dyn Events) -> Vec<Diagnostic> {
    if text.len() > limits.max_bytes {
        return vec![Diagnostic::new(Code::TooLarge, 0..0, Vec::new())];
    }
    let mut parser = Parser::new(text, limits, Tree::reporting(events));
    parser.run();
    parser.tree.close();
    parser.c.diags
}

/// A construct of a text read in pieces (a comment, a tag, a CDATA section, a DOCTYPE, a line of text) is longer than the reader keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceTooLong {
    /// The most bytes kept.
    pub max: usize,
}

impl std::fmt::Display for PieceTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a single piece of markup or text is longer than {} bytes", self.max)
    }
}

impl std::error::Error for PieceTooLong {}

/// Reads a text given in pieces, of any size and cut anywhere (a file read in chunks), as [`read_events`] reads a whole one: the same
/// events (a text token may be told in more parts) and the same diagnostics, with offsets of the whole text. What is kept between the
/// pieces is what is open (the names, the namespaces) and the unread end of the last piece, so the memory is bounded by the nesting and
/// by [`PieceReader::new`]'s `max_pending`, not by the length of the text; [`Limits::max_bytes`] does not apply.
pub struct PieceReader {
    limits: Limits,
    carried: Carried,
    /// What has been given and not read yet: from the last place reading could stop.
    pending: String,
    /// The length `pending` has to reach before another place to stop is looked for, so that a construct longer than many pieces is not
    /// read over for each of them.
    retry_at: usize,
    begun: bool,
    max_pending: usize,
}

impl PieceReader {
    /// A reader that keeps at most `max_pending` bytes unread (the longest construct it can read).
    pub fn new(limits: &Limits, max_pending: usize) -> Self {
        Self { limits: limits.clone(), carried: Carried::default(), pending: String::new(), retry_at: 0, begun: false, max_pending }
    }

    /// Give the next piece of the text, which is read as far as it can be told where each construct ends.
    pub fn push(&mut self, piece: &str, events: &mut dyn Events) -> Result<(), PieceTooLong> {
        self.pending.push_str(piece);
        if self.pending.len() >= self.retry_at {
            if let Some(cut) = last_cut(&self.pending) {
                self.read(cut, events, false);
            }
            self.retry_at = self.pending.len().saturating_mul(2);
        }
        if self.pending.len() > self.max_pending {
            return Err(PieceTooLong { max: self.max_pending });
        }
        Ok(())
    }

    /// The end of the text: read the rest, and say what only the whole text can tell. The diagnostics of the whole text.
    pub fn finish(mut self, events: &mut dyn Events) -> Vec<Diagnostic> {
        self.read(self.pending.len(), events, true);
        self.carried.diags
    }

    /// The problems found so far.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.carried.diags
    }

    /// How many elements are open where reading has come to.
    pub fn open_elements(&self) -> usize {
        self.carried.open.len()
    }

    /// Read the first `length` bytes of what is pending.
    fn read(&mut self, length: usize, events: &mut dyn Events, last: bool) {
        let carried = std::mem::take(&mut self.carried);
        let Some(src) = self.pending.get(..length) else {
            self.carried = carried;
            return;
        };
        let mut parser = Parser::resume(src, &self.limits, Tree::reporting(events), carried);
        if !std::mem::replace(&mut self.begun, true) {
            parser.begin();
        }
        parser.body();
        if last {
            parser.epilogue();
            parser.tree.close();
        }
        self.carried = parser.into_carried();
        self.pending.drain(..length);
    }
}

/// The end of the last token of `text` after which reading can start anew: one that ends with `>` or a line feed (so it is not the start of
/// a longer one), after which the lexer is in content, where a new construct begins.
fn last_cut(text: &str) -> Option<usize> {
    let mut lexer = Lexer::new(text);
    let mut cut = None;
    while let Some(token) = lexer.next() {
        if lexer.mode() != Mode::Content {
            continue;
        }
        let last = token.end.checked_sub(1).and_then(|at| text.as_bytes().get(at)).copied();
        // (A run of text that ends with `>` may go on in the next piece; one that ends with a line feed does not.)
        if last == Some(b'\n') || (last == Some(b'>') && token.kind != TokenKind::Text) {
            cut = Some(token.end);
        }
    }
    cut
}

/// Where the parser puts what it reads. `GreenNodeBuilder` panics on unbalanced calls; this keeps count so that cannot happen.
struct Tree<'e> {
    inner: GreenNodeBuilder<'static>,
    /// Told what is read, in place of the builder.
    events: Option<&'e mut dyn Events>,
    depth: usize,
}

impl<'e> Tree<'e> {
    fn new() -> Self {
        Self { inner: GreenNodeBuilder::new(), events: None, depth: 0 }
    }

    fn reporting(events: &'e mut dyn Events) -> Self {
        Self { inner: GreenNodeBuilder::new(), events: Some(events), depth: 0 }
    }

    fn start(&mut self, kind: SyntaxKind) {
        match &mut self.events {
            Some(events) => events.start(kind),
            None => self.inner.start_node(rowan::SyntaxKind(kind as u16)),
        }
        self.depth += 1;
    }

    fn finish(&mut self) {
        if self.depth > 0 {
            match &mut self.events {
                Some(events) => events.finish(),
                None => self.inner.finish_node(),
            }
            self.depth -= 1;
        }
    }

    fn token(&mut self, kind: SyntaxKind, text: &str) {
        match &mut self.events {
            Some(events) => events.token(kind, text),
            None => self.inner.token(rowan::SyntaxKind(kind as u16), text),
        }
    }

    /// Finish what is still open.
    fn close(&mut self) {
        while self.depth > 0 {
            self.finish();
        }
    }

    fn into_green(mut self) -> GreenNode {
        self.close();
        self.inner.finish()
    }
}

/// A word or a quoted string in the head of a DOCTYPE.
struct DoctypeItem {
    word: bool,
    range: Range<usize>,
    space_before: bool,
}

/// An element whose end tag has not come yet.
struct Open {
    /// The name in its start tag (or, if it has none, the `<`).
    name: Arc<str>,
    /// Where that name is, as an offset of the whole text.
    span: Range<usize>,
    /// Whether the tree has an `Element` node open for it.
    nested: bool,
}

/// An attribute of a start tag, as far as the checks need it.
struct Attr {
    name: Range<usize>,
    /// The value between the quotes.
    value: Option<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TagEnd {
    Closed,
    SelfClosed,
    Unterminated,
}

/// What the parser knows that outlives the text it is reading: a whole text is read at once, and one given in pieces
/// ([`PieceReader`]) is read a piece at a time, with this carried from one piece to the next.
#[derive(Default)]
struct Carried {
    /// Where the piece being read starts in the whole text: what the diagnostics and the names are offsets of.
    base: usize,
    diags: Vec<Diagnostic>,
    /// The open elements, innermost last.
    open: Vec<Open>,
    /// How many open elements have each name, so an end tag that matches none is rejected without searching the stack.
    open_names: HashMap<Arc<str>, usize>,
    ns: NsScope,
    seen_root: bool,
    seen_doctype: bool,
    reported_deep: bool,
    overflowed: bool,
    /// How many nodes of the tree are open.
    depth: usize,
}

/// How many distinct names are kept, with no element open, so that the next element of the name costs no allocation.
const KEPT_NAMES: usize = 1024;

struct Parser<'a, 'e> {
    /// The piece of the text being read.
    src: &'a str,
    lexer: Lexer<'a>,
    ahead: VecDeque<Token>,
    tree: Tree<'e>,
    limits: &'a Limits,
    c: Carried,
    /// Tokens consumed so far, to notice a step that made no progress.
    consumed: usize,
    /// Where the last consumed token ends.
    last_end: usize,
}

impl<'a, 'e> Parser<'a, 'e> {
    fn new(src: &'a str, limits: &'a Limits, tree: Tree<'e>) -> Self {
        Self::resume(src, limits, tree, Carried::default())
    }

    /// A parser for the next piece of a text, after what `carried` says of the pieces before.
    fn resume(src: &'a str, limits: &'a Limits, mut tree: Tree<'e>, carried: Carried) -> Self {
        tree.depth = carried.depth;
        Self { src, lexer: Lexer::new(src), ahead: VecDeque::new(), tree, limits, c: carried, consumed: 0, last_end: 0 }
    }

    /// What the next piece needs of this one.
    fn into_carried(mut self) -> Carried {
        self.c.depth = self.tree.depth;
        self.c.base = self.c.base.saturating_add(self.src.len());
        self.c
    }

    // --- the token stream ----------------------------------------------------------------------------------------------------

    fn fill(&mut self, n: usize) {
        while self.ahead.len() <= n {
            match self.lexer.next() {
                Some(token) => self.ahead.push_back(token),
                None => break,
            }
        }
    }

    fn peek(&mut self) -> Option<Token> {
        self.peek_nth(0)
    }

    fn peek_nth(&mut self, n: usize) -> Option<Token> {
        self.fill(n);
        self.ahead.get(n).copied()
    }

    fn kind(&mut self) -> Option<TokenKind> {
        self.peek().map(|t| t.kind)
    }

    /// Take the next token into the tree.
    fn bump(&mut self) -> Option<Token> {
        self.fill(0);
        let token = self.ahead.pop_front()?;
        self.tree.token(token.kind.into(), self.src.get(token.range()).unwrap_or_default());
        self.consumed += 1;
        self.last_end = token.end;
        Some(token)
    }

    fn skip_whitespace(&mut self) {
        while self.kind() == Some(TokenKind::Whitespace) {
            self.bump();
        }
    }

    /// Whether the first thing after the whitespace that starts at the next token is `=`. It reads the text rather than looking ahead
    /// in the tokens, so any amount of whitespace costs neither a limit nor memory.
    fn next_is_eq(&mut self) -> bool {
        let Some(token) = self.peek() else { return false };
        self.src.get(token.start..).is_some_and(|rest| rest.trim_start_matches(is_xml_space).starts_with('='))
    }

    fn slice(&self, range: &Range<usize>) -> &'a str {
        self.src.get(range.clone()).unwrap_or_default()
    }

    // --- diagnostics ---------------------------------------------------------------------------------------------------------

    /// Report a problem of the piece being read (`span` is within it).
    fn diag(&mut self, code: Code, span: Range<usize>, args: Vec<String>) {
        let span = self.in_the_text(span);
        self.diag_at(code, span, args);
    }

    /// Where `span` of the piece being read is in the whole text.
    fn in_the_text(&self, span: Range<usize>) -> Range<usize> {
        self.c.base.saturating_add(span.start)..self.c.base.saturating_add(span.end)
    }

    /// Report a problem at `span` of the whole text.
    fn diag_at(&mut self, code: Code, span: Range<usize>, args: Vec<String>) {
        if self.c.diags.len() < self.limits.max_diagnostics {
            self.c.diags.push(Diagnostic::new(code, span, args));
        } else if !self.c.overflowed {
            self.c.overflowed = true;
            self.c.diags.push(Diagnostic::new(Code::TooManyDiagnostics, span, Vec::new()));
        }
    }

    /// Text outside the root element is one problem however many tokens it spans.
    fn outside_root(&mut self, span: Range<usize>) {
        let span = self.in_the_text(span);
        if let Some(last) = self.c.diags.last_mut()
            && last.code == Code::ContentOutsideRoot
            && last.span.end == span.start
        {
            last.span.end = span.end;
            return;
        }
        self.diag_at(Code::ContentOutsideRoot, span, Vec::new());
    }

    /// Report the first character in `range` that XML does not allow.
    fn check_chars(&mut self, range: Range<usize>) {
        let found = self.slice(&range).char_indices().find(|(_, c)| !is_xml_char(*c));
        if let Some((i, c)) = found {
            let at = range.start + i;
            self.diag(Code::InvalidChar, at..at + c.len_utf8(), vec![format!("{:04X}", u32::from(c))]);
        }
    }

    // --- the document --------------------------------------------------------------------------------------------------------

    fn run(&mut self) {
        self.begin();
        self.body();
        self.epilogue();
    }

    /// What comes before the first piece of a text.
    fn begin(&mut self) {
        self.tree.start(SyntaxKind::Document);
    }

    /// Read the piece of the text.
    fn body(&mut self) {
        while let Some(token) = self.peek() {
            let before = self.consumed;
            match token.kind {
                TokenKind::TagOpen => self.start_tag(),
                TokenKind::EndTagOpen => self.end_tag(),
                TokenKind::Text => self.text(token),
                TokenKind::CharRef | TokenKind::EntityRef => self.content_reference(token),
                TokenKind::BareAmp => {
                    self.diag(Code::BareAmpersand, token.range(), Vec::new());
                    self.bump();
                }
                TokenKind::BareLt => {
                    self.diag(Code::BareLessThan, token.range(), Vec::new());
                    self.bump();
                }
                TokenKind::CommentStart => self.comment(),
                TokenKind::CdataStart => self.cdata(),
                TokenKind::PiStart => self.pi(false),
                TokenKind::DoctypeStart => self.doctype(),
                _ => {
                    let text = self.slice(&token.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, token.range(), vec![text]);
                    self.bump();
                }
            }
            if self.consumed == before {
                // Every handler takes at least its first token; this keeps a mistake from becoming a hang.
                self.bump();
            }
        }
    }

    /// What the end of the whole text says: the elements still open, and whether there was a root element at all.
    fn epilogue(&mut self) {
        while !self.c.open.is_empty() {
            self.close_unclosed();
        }
        if !self.c.seen_root {
            self.diag_at(Code::NoRootElement, 0..0, Vec::new());
        }
    }

    fn finish(self) -> Parse {
        Parse { green: self.tree.into_green(), diagnostics: self.c.diags }
    }

    // --- character data ------------------------------------------------------------------------------------------------------

    fn text(&mut self, token: Token) {
        let text = self.slice(&token.range());
        if self.c.open.is_empty() {
            // A byte-order mark that survived decoding is allowed in front of the whitespace before the root.
            let text = if self.c.base == 0 && token.start == 0 { text.strip_prefix('\u{FEFF}').unwrap_or(text) } else { text };
            if !text.chars().all(is_xml_space) {
                self.outside_root(token.range());
            }
        }
        self.check_chars(token.range());
        if let Some(i) = text.find("]]>") {
            self.diag(Code::CdataEndInContent, token.start + i..token.start + i + 3, Vec::new());
        }
        self.bump();
    }

    fn content_reference(&mut self, token: Token) {
        if self.c.open.is_empty() {
            self.outside_root(token.range());
        }
        self.check_reference(token);
        self.bump();
    }

    /// Check a character or entity reference (without taking it).
    fn check_reference(&mut self, token: Token) {
        let text = self.slice(&token.range());
        match token.kind {
            TokenKind::CharRef => {
                if char_ref_value(text).is_none() {
                    self.diag(Code::InvalidCharRef, token.range(), vec![text.to_owned()]);
                }
            }
            TokenKind::EntityRef => {
                let name = text.trim_start_matches('&').trim_end_matches(';');
                // With a DOCTYPE the entity may be declared there or in a DTD this checker has not read yet; that is the DTD's job.
                if !self.c.seen_doctype && !matches!(name, "lt" | "gt" | "amp" | "quot" | "apos") {
                    self.diag(Code::UndeclaredEntity, token.range(), vec![name.to_owned()]);
                }
            }
            _ => {}
        }
    }

    // --- elements ------------------------------------------------------------------------------------------------------------

    fn start_tag(&mut self) {
        let Some(lt) = self.peek() else { return };
        if self.c.open.is_empty() {
            if self.c.seen_root {
                self.diag(Code::MultipleRoots, lt.range(), Vec::new());
            }
            self.c.seen_root = true;
        }
        let nested = self.c.open.len() < self.limits.max_depth;
        if !nested && !self.c.reported_deep {
            self.c.reported_deep = true;
            self.diag(Code::NestingTooDeep, lt.range(), vec![self.limits.max_depth.to_string()]);
        }
        if nested {
            self.tree.start(SyntaxKind::Element);
        }
        self.tree.start(SyntaxKind::StartTag);
        self.bump();
        let name = match self.peek() {
            Some(t) if t.kind == TokenKind::Name => {
                self.bump();
                Some(t.range())
            }
            _ => None,
        };
        let mut attrs: Vec<Attr> = Vec::new();
        let mut end = TagEnd::Unterminated;
        // Where the last attribute ended: the next one must not start right there.
        let mut last_end: Option<usize> = None;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Whitespace => {
                    self.bump();
                }
                TokenKind::Name => {
                    if last_end == Some(t.start) {
                        let name = self.slice(&t.range()).to_owned();
                        self.diag(Code::MissingSpace, t.range(), vec![name]);
                    }
                    self.attribute(&mut attrs);
                    last_end = Some(self.last_end);
                }
                TokenKind::Gt => {
                    self.bump();
                    end = TagEnd::Closed;
                    break;
                }
                TokenKind::SlashGt => {
                    self.bump();
                    end = TagEnd::SelfClosed;
                    break;
                }
                TokenKind::Quote => {
                    self.diag(Code::MissingAttrName, t.range(), Vec::new());
                    self.quoted_value();
                }
                TokenKind::Eq | TokenKind::Error => {
                    let text = self.slice(&t.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    self.bump();
                }
                _ => break, // a tag left open: content begins
            }
        }
        if end == TagEnd::Unterminated {
            self.diag(Code::UnterminatedTag, name.clone().unwrap_or_else(|| lt.range()), Vec::new());
        }
        self.tree.finish();
        self.names_and_namespaces(name.as_ref(), &attrs);
        if end == TagEnd::SelfClosed {
            self.c.ns.pop_scope();
            if nested {
                self.tree.finish();
            }
        } else {
            let name = name.unwrap_or_else(|| lt.range());
            let text = self.slice(&name);
            let key: Arc<str> = self.c.open_names.get_key_value(text).map_or_else(|| Arc::from(text), |(key, _)| key.clone());
            let count = self.c.open_names.entry(key.clone()).or_insert(0);
            *count = count.saturating_add(1);
            let span = self.in_the_text(name);
            self.c.open.push(Open { name: key, span, nested });
        }
    }

    fn attribute(&mut self, attrs: &mut Vec<Attr>) {
        self.tree.start(SyntaxKind::Attribute);
        let Some(name) = self.bump() else {
            self.tree.finish();
            return;
        };
        let name_text = self.slice(&name.range());
        let mut value = None;
        if self.next_is_eq() {
            self.skip_whitespace();
            self.bump(); // =
            self.skip_whitespace();
            match self.peek() {
                Some(t) if t.kind == TokenKind::Quote => value = self.quoted_value(),
                Some(t) if t.kind == TokenKind::Name => {
                    self.diag(Code::UnquotedAttrValue, t.range(), Vec::new());
                    self.tree.start(SyntaxKind::AttrValue);
                    self.bump();
                    self.tree.finish();
                    value = Some(t.range());
                }
                _ => self.diag(Code::MissingAttrValue, name.range(), vec![name_text.to_owned()]),
            }
        } else {
            self.diag(Code::AttrWithoutValue, name.range(), vec![name_text.to_owned()]);
        }
        self.tree.finish();
        attrs.push(Attr { name: name.range(), value });
    }

    /// A quoted attribute value, quotes included, as an `AttrValue` node. Returns the range between the quotes.
    fn quoted_value(&mut self) -> Option<Range<usize>> {
        self.tree.start(SyntaxKind::AttrValue);
        let Some(open) = self.bump() else {
            self.tree.finish();
            return None;
        };
        let quote = self.slice(&open.range()).to_owned();
        let (start, mut end, mut closed) = (open.end, open.end, false);
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::AttrText => {
                    self.check_chars(t.range());
                    self.bump();
                    end = t.end;
                }
                TokenKind::CharRef | TokenKind::EntityRef => {
                    self.check_reference(t);
                    self.bump();
                    end = t.end;
                }
                TokenKind::BareAmp => {
                    self.diag(Code::BareAmpersand, t.range(), Vec::new());
                    self.bump();
                    end = t.end;
                }
                TokenKind::Quote => {
                    end = t.start;
                    self.bump();
                    closed = true;
                    break;
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedAttrValue, open.range(), vec![quote]);
        }
        self.tree.finish();
        Some(start..end)
    }

    fn end_tag(&mut self) {
        let Some(lt) = self.peek() else { return };
        let name_token = self.peek_nth(1).filter(|t| t.kind == TokenKind::Name);
        let name = name_token.map(|t| self.slice(&t.range()));
        // The end tag closes the nearest open element with its name; if none has it, it is taken as the end tag of the innermost
        // one (a typo), which reads better than leaving everything open.
        let top = self.c.open.len().checked_sub(1);
        let target = match name {
            // The search only runs when the name is open somewhere, and what it passes over is then closed: the cost is shared out.
            Some(n) if self.c.open_names.get(n).is_some_and(|count| *count > 0) => self.c.open.iter().rposition(|o| &*o.name == n).or(top),
            Some(_) => top,
            None => top,
        };
        let name_span = name_token.map_or_else(|| lt.range(), |t| lt.start..t.end);
        match (name, target) {
            (None, _) => self.diag(Code::MissingEndTagName, lt.range(), Vec::new()),
            (Some(n), None) => self.diag(Code::UnmatchedEndTag, name_span, vec![n.to_owned()]),
            (Some(n), Some(j)) => {
                let expected = self.c.open.get(j).map(|o| o.name.clone()).unwrap_or_default();
                if &*expected != n {
                    self.diag(Code::MismatchedEndTag, name_span, vec![expected.to_string(), n.to_owned()]);
                }
            }
        }
        if let Some(j) = target {
            while self.c.open.len() > j + 1 {
                self.close_unclosed();
            }
        }
        self.tree.start(SyntaxKind::EndTag);
        self.bump(); // </
        if name_token.is_some() {
            self.bump();
        }
        let mut closed = false;
        let mut reported_junk = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Whitespace => {
                    self.bump();
                }
                TokenKind::Gt | TokenKind::SlashGt => {
                    if t.kind == TokenKind::SlashGt {
                        self.diag(Code::UnexpectedCharacter, t.range(), vec!["/".to_owned()]);
                    }
                    self.bump();
                    closed = true;
                    break;
                }
                TokenKind::Name | TokenKind::Eq | TokenKind::Error | TokenKind::Quote => {
                    if !reported_junk {
                        reported_junk = true;
                        let text = self.slice(&t.range()).to_owned();
                        self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    }
                    if t.kind == TokenKind::Quote {
                        self.quoted_value();
                    } else {
                        self.bump();
                    }
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedEndTag, lt.range(), Vec::new());
        }
        self.tree.finish();
        if target.is_some() {
            self.pop_open();
        }
    }

    /// Close the innermost open element without an end tag of its own.
    fn close_unclosed(&mut self) {
        if let Some(open) = self.c.open.last() {
            let name = open.name.to_string();
            let span = open.span.clone();
            self.diag_at(Code::UnclosedElement, span, vec![name]);
        }
        self.pop_open();
    }

    fn pop_open(&mut self) {
        if let Some(open) = self.c.open.pop() {
            if let Some(count) = self.c.open_names.get_mut(&*open.name) {
                *count = count.saturating_sub(1); // at least 1: every open element was counted when it opened
                if *count == 0 && self.c.open_names.len() > KEPT_NAMES {
                    self.c.open_names.remove(&*open.name);
                }
            }
            if open.nested {
                self.tree.finish();
            }
            self.c.ns.pop_scope();
        }
    }

    // --- names and namespaces ------------------------------------------------------------------------------------------------

    /// Check the names of a start tag and open its namespace scope (which closes with the element).
    fn names_and_namespaces(&mut self, element: Option<&Range<usize>>, attrs: &[Attr]) {
        self.c.ns.push_scope();
        self.find_duplicate_attributes(attrs);
        // Declarations first: they apply to the element's own name and attributes.
        for attr in attrs {
            let name = self.slice(&attr.name);
            if name == "xmlns" {
                self.declare(None, attr);
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                self.declare(Some(prefix), attr);
            }
        }
        if let Some(range) = element
            && let Some((Some(prefix), _)) = self.qname(range)
        {
            self.check_prefix(prefix, range);
        }
        let mut expanded: HashMap<(String, &'a str), &'a str> = HashMap::new();
        for attr in attrs {
            let name = self.slice(&attr.name);
            if name == "xmlns" || name.starts_with("xmlns:") {
                continue;
            }
            if let Some((Some(prefix), local)) = self.qname(&attr.name)
                && let Some(uri) = self.check_prefix(prefix, &attr.name)
                && let Some(first) = expanded.insert((uri, local), name)
            {
                self.diag(Code::DuplicateExpandedAttribute, attr.name.clone(), vec![first.to_owned(), name.to_owned()]);
            }
        }
    }

    fn find_duplicate_attributes(&mut self, attrs: &[Attr]) {
        let mut seen: HashSet<&str> = HashSet::new();
        for attr in attrs {
            let name = self.slice(&attr.name);
            if !seen.insert(name) {
                self.diag(Code::DuplicateAttribute, attr.name.clone(), vec![name.to_owned()]);
            }
        }
    }

    /// The prefix and local part of the name at `range`, reporting a name that is not a valid (qualified) name.
    fn qname(&mut self, range: &Range<usize>) -> Option<(Option<&'a str>, &'a str)> {
        let name = self.slice(range);
        if !name.chars().next().is_some_and(is_name_start_char) {
            self.diag(Code::InvalidName, range.clone(), vec![name.to_owned()]);
            return None;
        }
        let split = split_qname(name);
        if split.is_none() {
            self.diag(Code::InvalidQName, range.clone(), vec![name.to_owned()]);
        }
        split
    }

    /// Look the prefix of the name at `range` up; report it if it is not declared.
    fn check_prefix(&mut self, prefix: &str, range: &Range<usize>) -> Option<String> {
        let uri = self.c.ns.lookup(Some(prefix)).map(str::to_owned);
        if uri.is_none() {
            self.diag(Code::UnboundPrefix, range.start..range.start + prefix.len(), vec![prefix.to_owned()]);
        }
        uri
    }

    // --- comments, CDATA and processing instructions --------------------------------------------------------------------------

    fn comment(&mut self) {
        let Some(start) = self.peek() else { return };
        self.tree.start(SyntaxKind::Comment);
        self.bump();
        let mut closed = false;
        let mut last_text_ends_with_hyphen = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::CommentText => {
                    let text = self.slice(&t.range());
                    if let Some(i) = text.find("--") {
                        self.diag(Code::DoubleHyphenInComment, t.start + i..t.start + i + 2, Vec::new());
                    }
                    last_text_ends_with_hyphen = text.ends_with('-');
                    self.check_chars(t.range());
                    self.bump();
                }
                TokenKind::CommentEnd => {
                    if last_text_ends_with_hyphen {
                        // `--->`: the last hyphen of the text and the first of the end.
                        self.diag(Code::DoubleHyphenInComment, t.start.saturating_sub(1)..t.start + 1, Vec::new());
                    }
                    self.bump();
                    closed = true;
                    break;
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedComment, start.range(), Vec::new());
        }
        self.tree.finish();
    }

    fn cdata(&mut self) {
        let Some(start) = self.peek() else { return };
        if self.c.open.is_empty() {
            self.outside_root(start.range());
        }
        self.tree.start(SyntaxKind::CData);
        self.bump();
        let mut closed = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::CdataText => {
                    self.check_chars(t.range());
                    self.bump();
                }
                TokenKind::CdataEnd => {
                    self.bump();
                    closed = true;
                    break;
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedCdata, start.range(), Vec::new());
        }
        self.tree.finish();
    }

    /// A processing instruction, or the XML declaration. In the DTD's internal subset (`in_subset`) there is no declaration.
    fn pi(&mut self, in_subset: bool) {
        let Some(start) = self.peek() else { return };
        let target = self.peek_nth(1).filter(|t| t.kind == TokenKind::PiTarget);
        if !in_subset && target.is_some_and(|t| self.slice(&t.range()) == "xml") {
            self.xml_decl(start);
            return;
        }
        self.tree.start(SyntaxKind::ProcessingInstruction);
        self.bump();
        match target {
            Some(t) => {
                let name = self.slice(&t.range());
                if name.eq_ignore_ascii_case("xml") {
                    self.diag(Code::ReservedPiTarget, t.range(), vec![name.to_owned()]);
                }
                if name.contains(':') {
                    self.diag(Code::ColonInName, t.range(), vec![name.to_owned()]);
                }
                self.bump();
            }
            None => self.diag(Code::MissingPiTarget, start.range(), Vec::new()),
        }
        let mut closed = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::PiText => {
                    // The data is separated from the target by whitespace.
                    let text = self.slice(&t.range());
                    if target.is_some_and(|target| target.end == t.start) && !text.starts_with(is_xml_space) {
                        self.diag(
                            Code::MissingSpace,
                            t.start..t.start + text.chars().next().map_or(0, char::len_utf8),
                            vec![text.chars().take(1).collect()],
                        );
                    }
                    self.check_chars(t.range());
                    self.bump();
                }
                TokenKind::PiEnd => {
                    self.bump();
                    closed = true;
                    break;
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedPi, start.range(), Vec::new());
        }
        self.tree.finish();
    }

    /// `<?xml version="1.0" encoding="UTF-8"?>`; `start` is its `<?`.
    fn xml_decl(&mut self, start: Token) {
        let misplaced = !(self.c.base == 0 && (start.start == 0 || (start.start == '\u{FEFF}'.len_utf8() && self.src.starts_with('\u{FEFF}'))));
        self.tree.start(if misplaced { SyntaxKind::ProcessingInstruction } else { SyntaxKind::XmlDecl });
        self.bump(); // <?
        let target = self.bump().map_or(start.range(), |t| t.range()); // xml
        if misplaced {
            self.diag(Code::MisplacedXmlDecl, start.start..target.end, Vec::new());
        }
        let mut pseudo: Vec<(Range<usize>, Option<Range<usize>>)> = Vec::new();
        let mut last_end: Option<usize> = None;
        let mut closed = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Whitespace => {
                    self.bump();
                }
                TokenKind::PiEnd => {
                    self.bump();
                    closed = true;
                    break;
                }
                TokenKind::Name => {
                    let name_text = self.slice(&t.range()).to_owned();
                    if last_end == Some(t.start) {
                        self.diag(Code::MissingSpace, t.range(), vec![name_text.clone()]);
                    }
                    self.bump();
                    let mut value = None;
                    if self.next_is_eq() {
                        self.skip_whitespace();
                        self.bump();
                        self.skip_whitespace();
                        if self.kind() == Some(TokenKind::Quote) {
                            value = self.literal();
                        } else {
                            self.diag(Code::MissingAttrValue, t.range(), vec![name_text]);
                        }
                    } else {
                        self.diag(Code::AttrWithoutValue, t.range(), vec![name_text]);
                    }
                    pseudo.push((t.range(), value));
                    last_end = Some(self.last_end);
                }
                TokenKind::Quote => {
                    self.diag(Code::UnexpectedCharacter, t.range(), vec!["\"".to_owned()]);
                    self.literal();
                }
                TokenKind::Eq | TokenKind::LiteralText | TokenKind::Error => {
                    let text = self.slice(&t.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    self.bump();
                }
                _ => break, // a declaration left open: content begins
            }
        }
        if !closed {
            self.diag(Code::UnterminatedXmlDecl, start.range(), Vec::new());
        }
        self.tree.finish();
        if !misplaced {
            self.check_xml_decl(&target, &pseudo);
        }
    }

    /// The version, encoding and standalone pseudo-attributes, in that order, with legal values.
    fn check_xml_decl(&mut self, target: &Range<usize>, pseudo: &[(Range<usize>, Option<Range<usize>>)]) {
        const ORDER: [&str; 3] = ["version", "encoding", "standalone"];
        let mut last: Option<usize> = None;
        let mut seen = [false; 3];
        for (name_range, value_range) in pseudo {
            let name = self.slice(name_range);
            let value = value_range.as_ref().map(|r| (self.slice(r), r.clone()));
            let Some(index) = ORDER.iter().position(|n| *n == name) else {
                self.diag(Code::UnknownPseudoAttr, name_range.clone(), vec![name.to_owned()]);
                continue;
            };
            if seen[index] {
                self.diag(Code::DuplicatePseudoAttr, name_range.clone(), vec![name.to_owned()]);
                continue;
            }
            seen[index] = true;
            if let Some(prev) = last.filter(|prev| *prev > index) {
                self.diag(Code::PseudoAttrOrder, name_range.clone(), vec![name.to_owned(), ORDER.get(prev).copied().unwrap_or_default().to_owned()]);
            }
            last = Some(last.map_or(index, |prev| prev.max(index)));
            let Some((text, span)) = value else { continue };
            match index {
                0 => {
                    let minor = text.strip_prefix("1.").filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()));
                    if text != "1.0" {
                        if minor.is_some() {
                            self.diag(Code::UnsupportedVersion, span, vec![text.to_owned()]);
                        } else {
                            self.diag(Code::BadVersion, span, vec![text.to_owned()]);
                        }
                    }
                }
                1 => {
                    let mut chars = text.chars();
                    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
                    if !valid {
                        self.diag(Code::BadEncodingName, span, vec![text.to_owned()]);
                    }
                }
                _ => {
                    if !matches!(text, "yes" | "no") {
                        self.diag(Code::BadStandalone, span, vec![text.to_owned()]);
                    }
                }
            }
        }
        if !seen[0] {
            self.diag(Code::MissingVersion, target.clone(), Vec::new());
        }
    }

    /// A quoted literal of the DOCTYPE, a declaration or the XML declaration: quotes and text are tokens of the current node. Returns
    /// the range between the quotes.
    fn literal(&mut self) -> Option<Range<usize>> {
        let open = self.bump()?;
        let quote = self.slice(&open.range()).to_owned();
        let (start, mut end, mut closed) = (open.end, open.end, false);
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::LiteralText => {
                    self.check_chars(t.range());
                    self.bump();
                    end = t.end;
                }
                TokenKind::Quote => {
                    end = t.start;
                    self.bump();
                    closed = true;
                    break;
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedLiteral, open.range(), vec![quote]);
        }
        Some(start..end)
    }

    // --- DOCTYPE -------------------------------------------------------------------------------------------------------------

    fn doctype(&mut self) {
        let Some(start) = self.peek() else { return };
        if !self.c.open.is_empty() || self.c.seen_root {
            self.diag(Code::MisplacedDoctype, start.range(), Vec::new());
        } else if self.c.seen_doctype {
            self.diag(Code::MultipleDoctype, start.range(), Vec::new());
        }
        self.c.seen_doctype = true;
        self.tree.start(SyntaxKind::Doctype);
        self.bump();
        // What the head of the declaration is made of, in order: a word or a quoted string, and whether white space came before it.
        let mut items: Vec<DoctypeItem> = Vec::new();
        let mut space = true;
        let mut after_subset = false;
        let mut closed = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Whitespace => {
                    self.bump();
                    space = true;
                }
                TokenKind::Name => {
                    if after_subset {
                        let text = self.slice(&t.range()).to_owned();
                        self.diag(Code::BadDoctype, t.range(), vec![format!("unexpected '{text}' after the internal subset")]);
                    } else {
                        items.push(DoctypeItem { word: true, range: t.range(), space_before: space });
                    }
                    self.bump();
                    space = false;
                }
                TokenKind::Quote => {
                    let range = self.literal();
                    if !after_subset {
                        let first_literal = !items.iter().any(|item| !item.word);
                        items.push(DoctypeItem { word: false, range: range.clone().unwrap_or_else(|| t.range()), space_before: space });
                        if first_literal
                            && let Some(range) = range
                            && items.get(1).is_some_and(|w| w.word && self.slice(&w.range) == "PUBLIC")
                        {
                            self.check_pubid(range);
                        }
                    } else if let Some(range) = range {
                        let text = self.slice(&range).to_owned();
                        self.diag(Code::BadDoctype, range, vec![format!("unexpected '{text}' after the internal subset")]);
                    }
                    space = false;
                }
                TokenKind::LBracket => {
                    self.subset();
                    after_subset = true;
                    space = false;
                }
                TokenKind::Gt => {
                    self.bump();
                    closed = true;
                    break;
                }
                TokenKind::Error => {
                    let text = self.slice(&t.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    self.bump();
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedDoctype, start.range(), Vec::new());
        }
        self.tree.finish();
        self.check_doctype_head(&start, &items);
    }

    /// `<!DOCTYPE` S Name (S `SYSTEM` S SystemLiteral | S `PUBLIC` S PubidLiteral S SystemLiteral)? ...: the words and quoted strings in
    /// that order, each after white space.
    fn check_doctype_head(&mut self, start: &Token, items: &[DoctypeItem]) {
        let Some(name) = items.first().filter(|item| item.word) else {
            self.diag(Code::MissingDoctypeName, start.range(), Vec::new());
            return;
        };
        if !name.space_before {
            self.diag(Code::MissingSpace, name.range.clone(), vec!["the DOCTYPE's name".to_owned()]);
        }
        let Some(second) = items.get(1) else { return };
        if !second.word {
            self.diag(Code::BadDoctype, second.range.clone(), vec!["a quoted string needs SYSTEM or PUBLIC before it".to_owned()]);
            return;
        }
        let keyword = self.slice(&second.range).to_owned();
        let wanted = match keyword.as_str() {
            "SYSTEM" => 1,
            "PUBLIC" => 2,
            other => {
                self.diag(Code::BadDoctype, second.range.clone(), vec![format!("unexpected '{other}', expected SYSTEM or PUBLIC")]);
                return;
            }
        };
        if !second.space_before {
            self.diag(Code::MissingSpace, second.range.clone(), vec![keyword.clone()]);
        }
        let plural = if wanted == 1 { "" } else { "s" };
        let mut literals = 0;
        for item in items.get(2..).unwrap_or_default() {
            if item.word {
                let message = if literals < wanted {
                    format!("{keyword} must be followed by {wanted} quoted string{plural}")
                } else {
                    "unexpected extra name".to_owned()
                };
                self.diag(Code::BadDoctype, item.range.clone(), vec![message]);
                return;
            }
            literals += 1;
            if literals > wanted {
                self.diag(Code::BadDoctype, item.range.clone(), vec!["unexpected extra quoted string".to_owned()]);
                return;
            }
            if !item.space_before {
                self.diag(Code::MissingSpace, item.range.clone(), vec!["the quoted string".to_owned()]);
            }
        }
        if literals < wanted {
            self.diag(Code::BadDoctype, second.range.clone(), vec![format!("{keyword} must be followed by {wanted} quoted string{plural}")]);
        }
    }

    /// The internal subset: `[` declarations `]`.
    fn subset(&mut self) {
        self.tree.start(SyntaxKind::DoctypeSubset);
        self.bump();
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Whitespace | TokenKind::PercentRef => {
                    self.bump();
                }
                TokenKind::DeclStart => self.markup_decl(),
                TokenKind::CommentStart => self.comment(),
                TokenKind::PiStart => self.pi(true),
                TokenKind::RBracket => {
                    self.bump();
                    break;
                }
                _ => {
                    let text = self.slice(&t.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    self.bump();
                }
            }
        }
        self.tree.finish();
    }

    /// `<!ELEMENT ...>` and its kin. The DTD parser reads the content; here the extent matters, and the few rules of well-formedness
    /// that do not depend on the declarations around it.
    fn markup_decl(&mut self) {
        let Some(start) = self.peek() else { return };
        let keyword = self.slice(&start.range());
        if !matches!(keyword, "<!ELEMENT" | "<!ATTLIST" | "<!ENTITY" | "<!NOTATION") {
            self.diag(Code::UnknownDeclaration, start.range(), vec![keyword.to_owned()]);
        }
        let (is_entity, is_notation) = (keyword == "<!ENTITY", keyword == "<!NOTATION");
        self.tree.start(SyntaxKind::MarkupDecl);
        self.bump();
        // Names seen so far: the declared name comes first, and `SYSTEM` or `PUBLIC` count only straight after it.
        let mut names = 0usize;
        let mut external = false;
        let mut public_literals_left = 0;
        let mut closed = false;
        while let Some(t) = self.peek() {
            match t.kind {
                TokenKind::Gt => {
                    self.bump();
                    closed = true;
                    break;
                }
                TokenKind::Name => {
                    let name = self.slice(&t.range());
                    if names == 0 && (is_entity || is_notation) && name.contains(':') {
                        self.diag(Code::ColonInName, t.range(), vec![name.to_owned()]);
                    }
                    if names == 1 {
                        match name {
                            "SYSTEM" => external = true,
                            "PUBLIC" => {
                                external = true;
                                public_literals_left = 1;
                            }
                            _ => {}
                        }
                    }
                    names += 1;
                    self.bump();
                }
                TokenKind::PercentRef => {
                    self.diag(Code::PeInDeclaration, t.range(), Vec::new());
                    self.bump();
                }
                TokenKind::Whitespace | TokenKind::Punct => {
                    self.bump();
                }
                TokenKind::Quote => {
                    if let Some(range) = self.literal() {
                        if public_literals_left > 0 {
                            public_literals_left -= 1;
                            self.check_pubid(range);
                        } else if is_entity && !external {
                            self.check_entity_value(range);
                        }
                    }
                }
                TokenKind::Error => {
                    let text = self.slice(&t.range()).to_owned();
                    self.diag(Code::UnexpectedCharacter, t.range(), vec![text]);
                    self.bump();
                }
                _ => break,
            }
        }
        if !closed {
            self.diag(Code::UnterminatedDecl, start.range(), Vec::new());
        }
        self.tree.finish();
    }

    /// A public identifier uses only the characters of `PubidChar`.
    fn check_pubid(&mut self, range: Range<usize>) {
        let found = self
            .slice(&range)
            .char_indices()
            .find(|(_, c)| !(matches!(c, ' ' | '\r' | '\n') || c.is_ascii_alphanumeric() || "-'()+,./:=?;!*#@$_%".contains(*c)));
        if let Some((i, c)) = found {
            self.diag(Code::BadPubidLiteral, range.start + i..range.start + i + c.len_utf8(), vec![c.to_string()]);
        }
    }

    /// An entity value holds references, and a `&` or `%` that does not start one is an error. In the internal subset a parameter-entity
    /// reference is not allowed inside a declaration at all.
    fn check_entity_value(&mut self, range: Range<usize>) {
        let text = self.slice(&range);
        let mut at = 0;
        while let Some(i) = text.get(at..).and_then(|rest| rest.find(['&', '%'])) {
            let from = at + i;
            let rest = text.get(from..).unwrap_or_default();
            let bad = |this: &mut Self, c: &str| this.diag(Code::BadEntityValue, range.start + from..range.start + from + 1, vec![c.to_owned()]);
            // The length of the name at the start of `after` when `;` follows it.
            let name_len = |after: &str| -> Option<usize> {
                let end = after.find(|c| !crate::chars::is_name_char(c)).unwrap_or(after.len());
                let valid = after.chars().next().is_some_and(is_name_start_char) && after.get(end..).is_some_and(|r| r.starts_with(';'));
                valid.then_some(end)
            };
            if rest.starts_with('&') {
                let after = rest.get(1..).unwrap_or_default();
                let length = if after.starts_with('#') {
                    after.find(';').filter(|e| char_ref_value(&format!("&{}", after.get(..=*e).unwrap_or_default())).is_some()).map(|e| e + 1)
                } else {
                    let len = name_len(after);
                    if let Some(len) = len {
                        self.colon_in_reference(range.start + from + 1, after.get(..len).unwrap_or_default());
                    }
                    len.map(|len| len + 1)
                };
                match length {
                    Some(n) => at = from + 1 + n,
                    None => {
                        bad(self, "&");
                        at = from + 1;
                    }
                }
            } else {
                let after = rest.get(1..).unwrap_or_default();
                match name_len(after) {
                    Some(len) => {
                        self.colon_in_reference(range.start + from + 1, after.get(..len).unwrap_or_default());
                        self.diag(Code::PeInDeclaration, range.start + from..range.start + from + 2 + len, Vec::new());
                        at = from + 2 + len;
                    }
                    None => {
                        bad(self, "%");
                        at = from + 1;
                    }
                }
            }
        }
    }

    /// Entity names are NCNames when namespaces are in force, so a reference to one may not contain a colon.
    fn colon_in_reference(&mut self, start: usize, name: &str) {
        if name.contains(':') {
            self.diag(Code::ColonInName, start..start + name.len(), vec![name.to_owned()]);
        }
    }

    fn declare(&mut self, prefix: Option<&str>, attr: &Attr) {
        let span = attr.name.clone();
        if prefix.is_some_and(|p| !is_ncname(p)) {
            let name = self.slice(&span).to_owned();
            self.diag(Code::InvalidQName, span, vec![name]);
            return;
        }
        let Some(value) = attr.value.clone() else { return };
        let uri = decode_references(self.slice(&value));
        match prefix {
            Some("xmlns") => self.diag(Code::ReservedPrefix, span, vec!["xmlns".to_owned()]),
            Some("xml") => {
                if uri != XML_NAMESPACE {
                    self.diag(Code::ReservedPrefix, span, vec!["xml".to_owned()]);
                }
            }
            Some(p) if uri.is_empty() => self.diag(Code::EmptyNamespaceName, span, vec![p.to_owned()]),
            _ if uri == XML_NAMESPACE || uri == XMLNS_NAMESPACE => {
                self.diag(Code::ReservedNamespace, span, vec![uri, prefix.unwrap_or_default().to_owned()]);
            }
            _ => {
                self.c.ns.declare(prefix, &uri);
            }
        }
    }
}

/// The character a reference like `&#65;` or `&#x41;` stands for, if it is one XML allows.
pub fn char_ref_value(reference: &str) -> Option<char> {
    let digits = reference.strip_prefix("&#")?.strip_suffix(';')?;
    let code = match digits.strip_prefix('x') {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => digits.parse::<u32>().ok()?,
    };
    char::from_u32(code).filter(|c| is_xml_char(*c))
}

/// `raw` with the predefined entities and valid character references replaced; anything else is left as written.
pub fn decode_references(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(rest.get(..i).unwrap_or_default());
        let tail = rest.get(i..).unwrap_or_default();
        let end = tail.find(';').map_or(tail.len(), |e| e + 1);
        let reference = tail.get(..end).unwrap_or_default();
        let decoded = match reference {
            "&lt;" => Some('<'),
            "&gt;" => Some('>'),
            "&amp;" => Some('&'),
            "&quot;" => Some('"'),
            "&apos;" => Some('\''),
            _ => char_ref_value(reference),
        };
        match decoded {
            Some(c) => out.push(c),
            None => out.push_str(reference),
        }
        rest = tail.get(end..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}
