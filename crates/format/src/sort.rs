//! Sorting the keys of a JSON object or a YAML mapping, by moving its members as whole slices of the text.
//!
//! - **Order:** by the key as it reads (escapes decoded, quotes removed), in a [`KeyOrder`]: by Unicode code point (digits before
//!   upper case before lower case, `B` before `a`, `<<` before letters), naturally (numbers in keys by their value, `item2` before
//!   `item10`) or ignoring case. The sort is stable: repeated keys keep their order. A sorted object is left as it is (no edit).
//! - **Slices:** a member moves with its comments: the comment lines directly above it, and the comments after it on its line (in
//!   JSON also those after its comma). Everything between members (line breaks, indentation, blank lines, a comment set apart by a blank
//!   line) stays where it is. A comma moves with its member's position: the member that comes last loses its comma unless the object
//!   ended with a trailing comma, the one that leaves the end gets one.
//! - **Scope:** the object at the caret (the innermost one whose text, from its key on, holds the caret), or every object at the top
//!   when the caret is in none; `recursive` sorts every object inside it too.
//! - **Safety:** a text with a syntax error is refused, and so is a result that does not read as the same data (each object compared
//!   as its members in sorted order). In YAML that refuses an alias that would come before its anchor, an alias that would name
//!   another anchor of the same name, a block scalar that would gain or lose a line break at its end, explicit (`?`) and complex keys,
//!   and flow mappings with comments between their entries; the message says which.

use std::cmp::Ordering;
use std::ops::Range;

use xmlcraft_json_syntax::{Data, Dialect, Options as JsonOptions, TokenKind, Value, parse as parse_json, parse_lines, tokens};
use xmlcraft_syntax::Severity;
use xmlcraft_text::Edit;
use xmlcraft_yaml_syntax::{Chomping, Node as YamlNode, NodeKind};

use crate::FormatError;

/// What the text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortSyntax {
    /// One JSON value (JSON, JSONC, JSON5 by the dialect).
    Json(Dialect),
    /// JSON Lines: one value per line, each line its own top.
    JsonLines(Dialect),
    /// A YAML stream: each document its own top.
    Yaml,
}

/// What order keys are sorted into.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyOrder {
    /// By Unicode code point.
    #[default]
    CodePoint,
    /// By code point, with each run of the digits 0-9 compared as the number it is; keys that differ only in leading zeros are then
    /// ordered by code point.
    Natural,
    /// By the code points of the lower case of the keys; keys that differ only in case keep their order.
    IgnoreCase,
}

impl KeyOrder {
    /// The order of two keys. A total order (two keys are equal under [`KeyOrder::IgnoreCase`] when only case tells them apart).
    pub fn compare(self, a: &str, b: &str) -> Ordering {
        match self {
            KeyOrder::CodePoint => a.cmp(b),
            KeyOrder::Natural => natural(a, b),
            KeyOrder::IgnoreCase => a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase)),
        }
    }
}

fn natural(a: &str, b: &str) -> Ordering {
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(c), Some(d)) = (x.chars().next(), y.chars().next()) else {
            // The one that goes on comes after; two that are alike in every number and character are told apart as they are written.
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        if c.is_ascii_digit() && d.is_ascii_digit() {
            let (m, x_rest) = x.split_at(digits(x));
            let (n, y_rest) = y.split_at(digits(y));
            // (Compared as text once the leading zeros are gone, so a number of any length compares.)
            let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
            match m.len().cmp(&n.len()).then_with(|| m.cmp(n)) {
                Ordering::Equal => (x, y) = (x_rest, y_rest),
                other => return other,
            }
        } else if c == d {
            (x, y) = (x.get(c.len_utf8()..).unwrap_or_default(), y.get(d.len_utf8()..).unwrap_or_default());
        } else {
            return c.cmp(&d);
        }
    }
}

/// More tokens than this and the text is refused (a JSON text of hundreds of megabytes).
const MAX_TOKENS: usize = 4 * 1024 * 1024;

/// The edits that sort the keys of the object or mapping at `caret` (all of them below it too, when `recursive`); with `caret` in
/// no object (or `None`), the objects at the top of the document, of every line of JSON Lines, of every YAML document. Empty when
/// everything is sorted already. The edits are ascending and disjoint, one for each top that changed (from its first changed byte to
/// its last), to be applied as one undoable step.
pub fn sort_keys(text: &str, syntax: SortSyntax, caret: Option<usize>, recursive: bool, order: KeyOrder) -> Result<Vec<Edit>, FormatError> {
    let roots = match syntax {
        SortSyntax::Json(dialect) => json_roots(text, dialect, false)?,
        SortSyntax::JsonLines(dialect) => json_roots(text, dialect, true)?,
        SortSyntax::Yaml => yaml_roots(text)?,
    };
    let targets: Vec<&Node> = match caret.and_then(|at| roots.iter().find_map(|r| innermost(r, r.range.start, at))) {
        Some(object) => vec![object],
        None if recursive => roots.iter().filter(|r| !matches!(r.kind, Kind::Leaf)).collect(),
        None => roots.iter().filter(|r| matches!(r.kind, Kind::Map(_))).collect(),
    };
    if targets.is_empty() {
        return Err(refused(if syntax == SortSyntax::Yaml {
            "there is no mapping here whose keys could be sorted"
        } else {
            "there is no object here whose keys could be sorted"
        }));
    }
    let mut edits = Vec::new();
    for target in targets {
        let mut out = String::with_capacity(target.range.len());
        let writer = Writer { text, recursive, order };
        writer.node(target, true, &mut out)?;
        let old = text.get(target.range.clone()).ok_or_else(internal)?;
        if let Some(edit) = changed(old, &out, target.range.start) {
            edits.push(edit);
        }
    }
    if !edits.is_empty() {
        verify(text, syntax, &edits)?;
    }
    Ok(edits)
}

/// One edit from `old` (at `at`) to `new`, without the bytes they begin and end with alike; none when they are equal.
fn changed(old: &str, new: &str, at: usize) -> Option<Edit> {
    if old == new {
        return None;
    }
    let mut prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(prefix) && new.is_char_boundary(prefix)) {
        prefix = prefix.saturating_sub(1);
    }
    let room = old.len().min(new.len()).saturating_sub(prefix);
    let mut suffix = old.bytes().rev().zip(new.bytes().rev()).take(room).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(old.len().saturating_sub(suffix)) && new.is_char_boundary(new.len().saturating_sub(suffix))) {
        suffix = suffix.saturating_sub(1);
    }
    let replacement = new.get(prefix..new.len().saturating_sub(suffix))?;
    Some(Edit::replace(at.saturating_add(prefix)..at.saturating_add(old.len().saturating_sub(suffix)), replacement))
}

fn refused(message: &str) -> FormatError {
    FormatError::Refused { message: message.to_owned() }
}

fn internal() -> FormatError {
    refused("the members of this object could not be told apart in the text, so nothing was changed")
}

/// A value as far as sorting goes.
#[derive(Debug)]
struct Node {
    /// The text the node is written as (for a YAML block collection: from its first member's slice to its last's).
    range: Range<usize>,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Leaf,
    /// The items that are collections (the others are copied as they are).
    Seq(Vec<Node>),
    Map(Result<Vec<Slot>, String>),
}

/// One member's slice of the text.
#[derive(Debug)]
struct Slot {
    key: String,
    /// Where the member's key starts: the caret from here on is in the member's value.
    key_start: usize,
    range: Range<usize>,
    value: Node,
    /// The comma of the member, inside `range` (JSON).
    comma: Option<usize>,
    /// Where a comma goes when the member gets one.
    comma_at: usize,
}

/// The innermost object whose text from `from` (its key, for a member's value) holds `at`.
fn innermost(node: &Node, from: usize, at: usize) -> Option<&Node> {
    if !(from <= at && at <= node.range.end) {
        return None;
    }
    let inner = match &node.kind {
        Kind::Leaf => None,
        Kind::Seq(items) => items.iter().find_map(|item| innermost(item, item.range.start, at)),
        Kind::Map(Ok(slots)) => slots.iter().find_map(|slot| innermost(&slot.value, slot.key_start.min(slot.value.range.start), at)),
        Kind::Map(Err(_)) => None,
    };
    inner.or_else(|| matches!(node.kind, Kind::Map(_)).then_some(node))
}

struct Writer<'a> {
    text: &'a str,
    recursive: bool,
    order: KeyOrder,
}

impl Writer<'_> {
    fn copy(&self, range: Range<usize>, out: &mut String) -> Result<(), FormatError> {
        out.push_str(self.text.get(range).ok_or_else(internal)?);
        Ok(())
    }

    /// The node's text with its keys sorted (`sort`), or as it is with the objects below it sorted (`recursive`).
    fn node(&self, node: &Node, sort: bool, out: &mut String) -> Result<(), FormatError> {
        match &node.kind {
            Kind::Leaf => self.copy(node.range.clone(), out),
            _ if !sort => self.copy(node.range.clone(), out),
            Kind::Seq(items) => {
                let mut at = node.range.start;
                for item in items {
                    self.copy(at..item.range.start, out)?;
                    self.node(item, self.recursive, out)?;
                    at = item.range.end;
                }
                self.copy(at..node.range.end, out)
            }
            Kind::Map(Err(why)) => Err(FormatError::Refused { message: why.clone() }),
            Kind::Map(Ok(slots)) => {
                let mut sorted: Vec<&Slot> = slots.iter().collect();
                sorted.sort_by(|a, b| self.order.compare(&a.key, &b.key));
                let mut at = node.range.start;
                for (place, slot) in slots.iter().zip(sorted) {
                    self.copy(at..place.range.start, out)?;
                    self.slot(slot, place.comma.is_some(), out)?;
                    at = place.range.end;
                }
                self.copy(at..node.range.end, out)
            }
        }
    }

    /// A member's slice, its value sorted when `recursive`, with a comma or without.
    fn slot(&self, slot: &Slot, comma: bool, out: &mut String) -> Result<(), FormatError> {
        self.copy(slot.range.start..slot.value.range.start, out)?;
        self.node(&slot.value, self.recursive, out)?;
        let rest = slot.value.range.end..slot.range.end;
        match (slot.comma, comma) {
            (Some(at), false) => {
                self.copy(rest.start..at, out)?;
                self.copy(at.saturating_add(1)..rest.end, out)
            }
            (None, true) => {
                self.copy(rest.start..slot.comma_at, out)?;
                out.push(',');
                self.copy(slot.comma_at..rest.end, out)
            }
            _ => self.copy(rest, out),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------------- JSON

fn json_options(dialect: Dialect) -> JsonOptions {
    JsonOptions { dialect, ..JsonOptions::default() }
}

/// The value of each top (the text, or each line), refused at the first error.
fn json_values(text: &str, dialect: Dialect, lines: bool) -> Result<Vec<Value>, FormatError> {
    let parses = if lines {
        parse_lines(text, &json_options(dialect)).into_iter().map(|(_, p)| p).collect()
    } else {
        vec![parse_json(text, &json_options(dialect))]
    };
    let mut roots = Vec::with_capacity(parses.len());
    for parse in parses {
        if let Some(d) = parse.diagnostics.iter().find(|d| d.severity() == Severity::Error) {
            return Err(FormatError::NotWellFormed { message: d.message(), offset: d.span.start });
        }
        roots.extend(parse.root);
    }
    Ok(roots)
}

fn json_roots(text: &str, dialect: Dialect, lines: bool) -> Result<Vec<Node>, FormatError> {
    let values = json_values(text, dialect, lines)?;
    let (found, _, more) = tokens(text, dialect, MAX_TOKENS);
    if more {
        return Err(refused("the text is too large to sort"));
    }
    let json = Json { text, tokens: &found };
    Ok(values.iter().map(|v| json.node(v)).collect())
}

struct Json<'a> {
    text: &'a str,
    tokens: &'a [xmlcraft_json_syntax::Token],
}

impl Json<'_> {
    /// The tokens that start in `range`.
    fn tokens_in(&self, range: Range<usize>) -> &[xmlcraft_json_syntax::Token] {
        let from = self.tokens.partition_point(|t| t.span.start < range.start);
        let to = self.tokens.partition_point(|t| t.span.start < range.end);
        self.tokens.get(from..to.max(from)).unwrap_or_default()
    }

    /// Whether a line break is between `a` and `b`.
    fn broken(&self, a: usize, b: usize) -> bool {
        self.text.get(a.min(b)..b.max(a)).is_some_and(|t| t.contains(['\n', '\r']))
    }

    /// Whether there is a blank line between `a` and `b`, where there is only white space: two line breaks (`\n`, `\r\n` or `\r`).
    fn blank_line(&self, a: usize, b: usize) -> bool {
        let gap = self.text.get(a..b).unwrap_or_default();
        gap.replace("\r\n", "\n").matches(['\n', '\r']).count() > 1
    }

    // (Recursion is bounded by the reader's depth limit: deeper values are an error, and refused above.)
    fn node(&self, value: &Value) -> Node {
        let range = value.span.clone();
        match &value.data {
            Data::Array(items) => Node {
                range,
                kind: Kind::Seq(items.iter().filter(|v| matches!(v.data, Data::Array(_) | Data::Object(_))).map(|v| self.node(v)).collect()),
            },
            Data::Object(members) => Node { kind: Kind::Map(self.slots(&range, members)), range },
            _ => Node { range, kind: Kind::Leaf },
        }
    }

    fn slots(&self, object: &Range<usize>, members: &[xmlcraft_json_syntax::Member]) -> Result<Vec<Slot>, String> {
        let odd = || "the object has something between its members that is not a comment or a comma".to_owned();
        let close = object.end.saturating_sub(1);
        let mut anchor = object.start.saturating_add(1);
        let mut slots = Vec::with_capacity(members.len());
        for (i, member) in members.iter().enumerate() {
            let key = member.key_span.start;
            // The comments directly above the key (or before it on its line) are the member's; a blank line sets the ones above it apart,
            // and for the first member those on the line of `{` with the key on a later line are about the object.
            let before = self.tokens_in(anchor..key);
            if before.iter().any(|t| !matches!(t.kind, TokenKind::LineComment | TokenKind::BlockComment)) {
                return Err(odd());
            }
            let mut start = key;
            for token in before.iter().rev() {
                let about_object = i == 0 && !self.broken(anchor, token.span.start) && self.broken(token.span.start, key);
                if about_object || self.blank_line(token.span.end, start) {
                    break;
                }
                start = token.span.start;
            }
            let value_end = member.value.span.end;
            let next = members.get(i + 1).map_or(close, |m| m.key_span.start);
            let tail = self.tokens_in(value_end..next);
            let mut end = value_end;
            let mut comma = None;
            let mut line_comment = false;
            let last = i + 1 == members.len();
            for token in tail {
                match token.kind {
                    TokenKind::Comma if comma.is_none() => {
                        comma = Some(token.span.start);
                        end = token.span.end;
                    }
                    TokenKind::LineComment | TokenKind::BlockComment => {
                        // Before the comma: the member's. After the comma, or after the last member's value: the member's when on the
                        // same line, and (after a comma) the next member is on a later line.
                        let before_comma = comma.is_none() && !last;
                        if !before_comma && (self.broken(end, token.span.start) || (comma.is_some() && !last && !self.broken(token.span.end, next))) {
                            break;
                        }
                        line_comment |= token.kind == TokenKind::LineComment;
                        end = token.span.end;
                    }
                    _ => return Err(odd()),
                }
            }
            if !last && comma.is_none() {
                return Err(odd());
            }
            // A comma the member gets goes after its comments, unless a line comment is among them.
            let comma_at = if line_comment { value_end } else { end };
            slots.push(Slot { key: member.key.clone(), key_start: key, range: start..end, value: self.node(&member.value), comma, comma_at });
            anchor = end;
        }
        Ok(slots)
    }
}

// ---------------------------------------------------------------------------------------------------------------------------- YAML

fn yaml_roots(text: &str) -> Result<Vec<Node>, FormatError> {
    let parse = xmlcraft_yaml_syntax::parse(text, &xmlcraft_yaml_syntax::Options::default());
    if let Some(d) = parse.diagnostics.iter().find(|d| d.severity() == Severity::Error) {
        return Err(FormatError::NotWellFormed { message: d.message(), offset: d.span.start });
    }
    let documents = xmlcraft_yaml_syntax::tree(text).map_err(|e| FormatError::NotWellFormed { message: e.message, offset: e.offset })?;
    let yaml = Yaml { text };
    Ok(documents.iter().map(|d| yaml.node(d)).collect())
}

struct Yaml<'a> {
    text: &'a str,
}

/// The lines of a text from `at` on: (start, end without the break, the next line's start).
fn lines_from(text: &str, at: usize) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    let mut start = at;
    std::iter::from_fn(move || {
        let rest = text.get(start..)?;
        if rest.is_empty() {
            return None;
        }
        let len = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let line = rest.get(..len)?;
        let content = line.trim_end_matches(['\n', '\r']).len();
        let item = (start, start + content, start + len);
        start += len;
        Some(item)
    })
}

impl Yaml<'_> {
    fn line_start(&self, at: usize) -> usize {
        self.text.get(..at).and_then(|t| t.rfind(['\n', '\r'])).map_or(0, |i| i + 1)
    }

    /// The line from `start` to `end`: its indentation, and whether it is blank or a comment.
    fn line_kind(&self, start: usize, end: usize) -> (usize, LineKind) {
        let line = self.text.get(start..end).unwrap_or_default();
        let body = line.trim_start_matches([' ', '\t']);
        let indent = line.len() - body.len();
        let kind = if body.trim().is_empty() {
            LineKind::Blank
        } else if body.starts_with('#') {
            LineKind::Comment
        } else {
            LineKind::Other
        };
        (indent, kind)
    }

    /// Where a node's own text ends: its last character, or for a block scalar its content (with the line breaks it keeps).
    fn content_end(&self, node: &YamlNode) -> usize {
        match &node.kind {
            NodeKind::Scalar { block: Some(chomping), .. } => self.block_end(&node.span, *chomping),
            NodeKind::Scalar { .. } | NodeKind::Alias => node.span.end,
            NodeKind::Sequence { flow: true, .. } | NodeKind::Mapping { flow: true, .. } => node.span.end,
            NodeKind::Sequence { items, .. } => items.iter().map(|n| self.content_end(n)).max().unwrap_or(node.span.end),
            NodeKind::Mapping { entries, .. } => {
                entries.iter().map(|e| self.content_end(&e.value).max(self.content_end(&e.key))).max().unwrap_or(node.span.end)
            }
        }
    }

    /// The end of a block scalar's content: its last line that is not blank, and for `|+` the line breaks after it but the last one
    /// (which is between this member and the next).
    fn block_end(&self, span: &Range<usize>, chomping: Chomping) -> usize {
        let column = span.start.saturating_sub(self.line_start(span.start));
        let mut last = span.start;
        let mut stop = span.end;
        for (start, end, _) in lines_from(self.text, self.line_start(span.start)) {
            if start >= span.end {
                break;
            }
            let (indent, kind) = self.line_kind(start, end);
            if kind == LineKind::Blank {
                continue;
            }
            if indent < column && start > span.start {
                stop = start;
                break;
            }
            last = end;
        }
        if chomping != Chomping::Keep {
            return last;
        }
        let after = self.text.get(last..stop).unwrap_or_default();
        let trimmed = after.trim_end_matches([' ', '\t']);
        match trimmed.rfind(['\n', '\r']) {
            // (A `\r\n` is one break: the slice ends before its `\r`.)
            Some(i) if trimmed.get(..i).is_some_and(|t| t.ends_with('\r')) && trimmed.get(i..i + 1) == Some("\n") => last + i - 1,
            Some(i) => last + i,
            None => last + trimmed.len(),
        }
    }

    fn node(&self, node: &YamlNode) -> Node {
        let range = node.span.start..self.content_end(node).max(node.span.start);
        match &node.kind {
            NodeKind::Scalar { .. } | NodeKind::Alias => Node { range, kind: Kind::Leaf },
            NodeKind::Sequence { items, .. } => Node {
                range,
                kind: Kind::Seq(
                    items.iter().filter(|n| matches!(n.kind, NodeKind::Sequence { .. } | NodeKind::Mapping { .. })).map(|n| self.node(n)).collect(),
                ),
            },
            NodeKind::Mapping { flow: true, entries } => {
                let slots = self.flow_slots(&range, entries);
                Node { range, kind: Kind::Map(slots) }
            }
            NodeKind::Mapping { flow: false, entries } => match self.block_slots(entries) {
                Ok(slots) => {
                    let start = slots.first().map_or(range.start, |s| s.range.start.min(range.start));
                    let end = slots.last().map_or(range.end, |s| s.range.end.max(range.end));
                    Node { range: start..end, kind: Kind::Map(Ok(slots)) }
                }
                Err(why) => Node { range, kind: Kind::Map(Err(why)) },
            },
        }
    }

    fn key(&self, entry: &xmlcraft_yaml_syntax::Entry) -> Result<String, String> {
        match &entry.key.kind {
            NodeKind::Scalar { value, block: None } => Ok(value.clone()),
            NodeKind::Alias => Ok(self.text.get(entry.key.span.clone()).unwrap_or_default().to_owned()),
            _ => Err("the mapping has a key that is a collection or a block scalar, and such mappings are not sorted".to_owned()),
        }
    }

    fn flow_slots(&self, range: &Range<usize>, entries: &[xmlcraft_yaml_syntax::Entry]) -> Result<Vec<Slot>, String> {
        let mut slots: Vec<Slot> = Vec::with_capacity(entries.len());
        for entry in entries {
            let key = self.key(entry)?;
            let start = entry.key.span.start;
            let end = self.content_end(&entry.value).max(entry.key.span.end);
            if slots.last().is_some_and(|s| s.range.end > start) || start < range.start || end > range.end {
                return Err("the entries of this flow mapping could not be told apart in the text".to_owned());
            }
            let between = slots.last().map_or(range.start, |s| s.range.end);
            if self.text.get(between..start).is_some_and(|t| t.contains('#') || t.contains('?')) {
                return Err("a flow mapping with comments or explicit keys (`?`) between its entries is not sorted".to_owned());
            }
            slots.push(Slot { key, key_start: start, range: start..end, value: self.node(&entry.value), comma: None, comma_at: end });
        }
        Ok(slots)
    }

    fn block_slots(&self, entries: &[xmlcraft_yaml_syntax::Entry]) -> Result<Vec<Slot>, String> {
        let explicit = || "the mapping has explicit keys (`?`), and such mappings are not sorted".to_owned();
        let Some(first) = entries.first() else { return Ok(Vec::new()) };
        let column = first.key.span.start.saturating_sub(self.line_start(first.key.span.start));
        // Where each member starts: its key, or the comment lines directly above it at its column.
        let mut starts = Vec::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            let key = entry.key.span.start;
            let line = self.line_start(key);
            let before = self.text.get(line..key).unwrap_or_default();
            if before.contains('?') {
                return Err(explicit());
            }
            let first_on_line = before.chars().all(|c| c == ' ');
            if i > 0 && (!first_on_line || before.len() != column) {
                return Err(explicit());
            }
            let mut start = key;
            if first_on_line {
                let mut line_start = line;
                while line_start > 0 {
                    // The line above ends before the one break in front of `line_start`.
                    let break_len = if self.text.get(..line_start).is_some_and(|t| t.ends_with("\r\n")) { 2 } else { 1 };
                    let end = line_start.saturating_sub(break_len);
                    let above = self.line_start(end);
                    let (indent, kind) = self.line_kind(above, end);
                    if kind != LineKind::Comment || indent != column {
                        break;
                    }
                    line_start = above;
                    start = above + column;
                }
            }
            starts.push(start);
        }
        let mut slots = Vec::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            let key = self.key(entry)?;
            let start = starts.get(i).copied().unwrap_or(entry.key.span.start);
            let content = self.content_end(&entry.value).max(entry.key.span.end);
            let mut end = content;
            match starts.get(i + 1) {
                Some(&next) => {
                    // The last line before the next member that is not blank and not a comment at this column or left of it.
                    for (line, line_end, _) in lines_from(self.text, self.line_start(content)) {
                        if line_end > next || line >= next {
                            break;
                        }
                        let (indent, kind) = self.line_kind(line, line_end);
                        if kind == LineKind::Other || (kind == LineKind::Comment && indent > column) {
                            end = end.max(line_end);
                        }
                    }
                }
                None => {
                    // The rest of its line, and the comments right after the last member that are deeper than its key.
                    let mut lines = lines_from(self.text, self.line_start(content));
                    if let Some((_, line_end, _)) = lines.next() {
                        end = end.max(line_end);
                    }
                    for (line, line_end, _) in lines {
                        let (indent, kind) = self.line_kind(line, line_end);
                        match kind {
                            LineKind::Blank => {}
                            LineKind::Comment if indent > column => end = end.max(line_end),
                            _ => break,
                        }
                    }
                }
            }
            if slots.last().is_some_and(|s: &Slot| s.range.end > start) || start > end || starts.get(i + 1).is_some_and(|n| end > *n) {
                return Err("the members of this mapping could not be told apart in the text".to_owned());
            }
            slots.push(Slot { key, key_start: entry.key.span.start, range: start..end, value: self.node(&entry.value), comma: None, comma_at: end });
        }
        Ok(slots)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Blank,
    Comment,
    Other,
}

// ---------------------------------------------------------------------------------------------------------------------------- check

/// A value with every object's members in sorted order and no places: two texts whose data is the same up to key order have equal ones.
#[derive(Debug, PartialEq)]
enum Canonical {
    Scalar(Data),
    Array(Vec<Canonical>),
    Object(Vec<(String, Canonical)>),
}

fn canonical(value: Value) -> Canonical {
    match value.data {
        Data::Array(items) => Canonical::Array(items.into_iter().map(canonical).collect()),
        Data::Object(members) => {
            let mut members: Vec<(String, Canonical)> = members.into_iter().map(|m| (m.key, canonical(m.value))).collect();
            members.sort_by(|a, b| a.0.cmp(&b.0));
            Canonical::Object(members)
        }
        other => Canonical::Scalar(other),
    }
}

/// Refuse the edits unless the result reads without an error as the same data.
fn verify(text: &str, syntax: SortSyntax, edits: &[Edit]) -> Result<(), FormatError> {
    let result = crate::apply(text, edits);
    let same = match syntax {
        SortSyntax::Json(dialect) | SortSyntax::JsonLines(dialect) => {
            let lines = matches!(syntax, SortSyntax::JsonLines(_));
            let before = json_values(text, dialect, lines)?;
            match json_values(&result, dialect, lines) {
                Ok(after) => before.into_iter().map(canonical).eq(after.into_iter().map(canonical)),
                Err(_) => false,
            }
        }
        SortSyntax::Yaml => {
            let options = xmlcraft_yaml_syntax::Options::default();
            let after = xmlcraft_yaml_syntax::parse(&result, &options);
            if let Some(d) = after.diagnostics.iter().find(|d| d.severity() == Severity::Error) {
                let message = d.message();
                return Err(refused(if message.contains("anchor") || message.contains("alias") {
                    "sorting would put an alias (*name) before its anchor (&name), so nothing was changed"
                } else {
                    "the sorted text would not read as YAML, so nothing was changed"
                }));
            }
            let before = xmlcraft_yaml_syntax::parse(text, &options);
            // A block scalar that ends a text with no final line break has none of its own (YAML 1.2, 8.1.1.2): one that would come
            // there, or leave there, would change; the reader is not relied on to see that.
            let ends_text = |t: &str| -> Option<String> {
                if t.ends_with(['\n', '\r']) {
                    return None;
                }
                let mut node = xmlcraft_yaml_syntax::tree(t).ok()?.pop()?;
                loop {
                    node = match node.kind {
                        NodeKind::Mapping { mut entries, flow: false } => entries.pop()?.value,
                        NodeKind::Sequence { mut items, flow: false } => items.pop()?,
                        NodeKind::Scalar { block: Some(Chomping::Clip | Chomping::Keep), .. } => return t.get(node.span).map(str::to_owned),
                        _ => return None,
                    };
                }
            };
            ends_text(text) == ends_text(&result) && before.documents.into_iter().map(canonical).eq(after.documents.into_iter().map(canonical))
        }
    };
    if same {
        Ok(())
    } else if syntax == SortSyntax::Yaml {
        Err(refused(
            "sorting would change what the document means (an alias would name another anchor, or a block scalar would gain or lose a line break at its end, as the last member of a text without a final line break), so nothing was changed",
        ))
    } else {
        Err(refused("sorting would put a line comment before other text on its line (a member or a closing bracket), so nothing was changed"))
    }
}
