//! Three-way merge by tree: what theirs changed is made in ours, node by node (an element, an attribute, a member, an item), so two
//! edits of different nodes on one line do not meet, and the result is a document again (no markers).
//!
//! The text is the model: the result is ours' text with small edits, every byte theirs did not ask to change staying as it was. Where
//! both changed one node (differently), that is a conflict: ours stays unless asked otherwise, and each conflict is listed with the
//! three texts of the node. The result is read back and compared with the tree the merge meant; a text that does not read as that
//! tree is refused (the documents can still be merged by lines).
//!
//! What a tree does not hold (comments in JSON and YAML, the XML declaration and the DOCTYPE, layout) is ours'; a change theirs made
//! there is named in [`TreeMerge::left_out`].

use std::collections::HashMap;
use std::ops::Range;

use xmlcraft_json_syntax::{Dialect, Options as JsonOptions, Severity};

use crate::compare::{Family, stand_for};
use crate::node::{DiffError, Node, NodeKind, TreeOptions};

/// What to put where both changed a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Ours,
    Theirs,
    Base,
}

/// A node both versions changed, differently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeConflict {
    /// Where it is (an XPath-like path for XML, a JSON Pointer for data).
    pub path: String,
    /// The node as each has it (none: it is not there).
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
    /// What the merged text has.
    pub taken: Take,
}

/// The merge of three documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeMerge {
    pub text: String,
    /// The conflicts, at most [`MAX_CONFLICTS`] (`conflict_count` counts them all).
    pub conflicts: Vec<TreeConflict>,
    pub conflict_count: usize,
    /// How many changes of theirs were made (without the conflicts).
    pub from_theirs: usize,
    /// What theirs changed that was not merged, because a tree does not hold it.
    pub left_out: Vec<String>,
}

/// The most conflicts listed.
pub const MAX_CONFLICTS: usize = 1000;

/// A node with the text it is in.
#[derive(Clone, Copy)]
struct Of<'a> {
    node: &'a Node,
    text: &'a str,
}

impl<'a> Of<'a> {
    fn with(self, node: &'a Node) -> Of<'a> {
        Of { node, text: self.text }
    }

    fn slice(self, range: Range<usize>) -> &'a str {
        self.text.get(range).unwrap_or_default()
    }

    /// The node in the text. (A YAML value's span runs on to what follows it, so a collection ends where its last value does and a
    /// scalar where its text does.)
    fn range(self) -> Range<usize> {
        let n = self.node;
        let span = n.span.clone();
        match n.kind {
            NodeKind::Object | NodeKind::Array if !self.flow() => {
                let first = n.children.first().map(|c| self.entry_start(c));
                let start = first.map_or(span.start, |f| f.min(span.start));
                let end = n.children.iter().map(|c| self.with(c).range().end).max();
                let end = end.unwrap_or_else(|| span.start + self.slice(span.clone()).trim_end().len());
                // (A comment after the last value on its line goes with the collection: what is appended comes after it.)
                let line = self.text.get(end..).unwrap_or_default().split('\n').next().unwrap_or_default().trim_end();
                let comment = if line.trim_start().starts_with('#') { line.len() } else { 0 };
                start..end + comment
            }
            NodeKind::String | NodeKind::Number | NodeKind::Bool | NodeKind::Null => span.start..span.start + self.slice(span).trim_end().len(),
            _ => span,
        }
    }

    /// Whether this is a mapping or a sequence in block style (YAML).
    fn block(self) -> bool {
        matches!(self.node.kind, NodeKind::Object | NodeKind::Array) && !self.flow()
    }

    /// Whether this collection is written with brackets.
    fn flow(self) -> bool {
        matches!(self.slice(self.node.span.clone()).chars().next(), Some('{' | '['))
    }

    /// Where a child's entry starts: its key, its `- `, or the value itself.
    fn entry_start(self, child: &Node) -> usize {
        if !child.name_span.is_empty() {
            return child.name_span.start;
        }
        let start = child.span.start;
        if self.flow() {
            return start;
        }
        let before = self.text.get(..start).unwrap_or_default().trim_end();
        match before.strip_suffix('-') {
            Some(rest) => rest.len(),
            None => start,
        }
    }

    fn entry(self, child: &Node) -> Range<usize> {
        self.entry_start(child)..self.with(child).range().end
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text.get(..at).and_then(|t| t.rfind('\n')).map_or(0, |n| n + 1)
}

/// The white space the line of `at` starts with.
fn indentation(text: &str, at: usize) -> &str {
    let line = text.get(line_start(text, at)..).unwrap_or_default();
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    line.get(..n).unwrap_or_default()
}

/// How far into its line `at` is, in characters.
fn column(text: &str, at: usize) -> usize {
    text.get(line_start(text, at)..at).map_or(0, |t| t.chars().count())
}

/// Whether only white space is on the line before `at`.
fn starts_line(text: &str, at: usize) -> bool {
    text.get(line_start(text, at)..at).is_some_and(|t| t.trim().is_empty())
}

/// `slice` with its line breaks written as `eol` and its later lines moved from the indentation `from` to `to`.
fn reindent(slice: &str, from: &str, to: &str, eol: &str) -> String {
    let mut out = String::with_capacity(slice.len());
    for (i, line) in slice.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if i == 0 {
            out.push_str(line);
            continue;
        }
        out.push_str(eol);
        match line.strip_prefix(from) {
            Some(rest) if !line.is_empty() => {
                out.push_str(to);
                out.push_str(rest);
            }
            _ => out.push_str(line),
        }
    }
    out
}

/// Whether an XML node has line breaks that are part of what it says (in text, comments, values): it is then not re-indented.
fn says_in_lines(node: &Node) -> bool {
    let xml = matches!(node.kind, NodeKind::Element | NodeKind::Attribute | NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction);
    xml && (node.text.contains(['\n', '\r']) || node.children.iter().any(says_in_lines))
}

/// The text of `range` of `x`, as it is to be written at `at` of `into`.
fn adapt(x: Of<'_>, range: Range<usize>, into: &str, at: usize, eol: &str) -> String {
    if says_in_lines(x.node) {
        return reindent(x.slice(range), "", "", eol);
    }
    reindent(x.slice(range.clone()), indentation(x.text, range.start), indentation(into, at), eol)
}

/// Apply edits (ranges of `text`, relative to `base`) from the start; an edit that overlaps an earlier one is left out (the check of the
/// result then refuses it).
fn apply(text: &str, base: usize, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (range, new) in edits {
        let (Some(start), Some(end)) = (range.start.checked_sub(base), range.end.checked_sub(base)) else { continue };
        if start < done {
            continue;
        }
        let Some(kept) = text.get(done..start) else { continue };
        out.push_str(kept);
        out.push_str(&new);
        done = end.max(start);
    }
    out.push_str(text.get(done..).unwrap_or_default());
    out
}

/// What becomes of a list of ours' children, and what is put in between them.
#[derive(Default)]
struct Plan {
    /// Per child of ours: its new text (none: unchanged) and node; `None` when it is deleted.
    kept: Vec<Option<(Option<Rewrite>, Node)>>,
    /// New entries, in the order of theirs.
    inserted: Vec<Inserted>,
}

/// How the text of a node of ours changes.
enum Change {
    /// Its parts were merged.
    Merged(String),
    /// Another document's was taken as a whole.
    Taken(String),
}

impl Change {
    fn into_text(self) -> String {
        match self {
            Change::Merged(text) | Change::Taken(text) => text,
        }
    }
}

/// The new text of a child of ours.
struct Rewrite {
    value: String,
    /// The whole entry, taken from another document: when a value turns into a collection in block style (YAML) or the other way
    /// round, where the value is written changes with it.
    entry: Option<Inserted>,
}

/// An entry to put into ours, taken from another document.
struct Inserted {
    /// After which child of ours (none: at the start).
    anchor: Option<usize>,
    /// Its place in theirs' list.
    order: usize,
    /// Its text there, the indentation of the line it starts on, and how far into that line it starts.
    text: String,
    indent: String,
    column: usize,
    node: Node,
}

impl Inserted {
    fn new(anchor: Option<usize>, order: usize, from: Of<'_>, node: &Node) -> Self {
        let range = match from.node.kind {
            NodeKind::Object | NodeKind::Array => from.entry(node),
            _ => node.span.clone(),
        };
        Self {
            anchor,
            order,
            indent: indentation(from.text, range.start).to_owned(),
            column: column(from.text, range.start),
            text: from.slice(range).to_owned(),
            node: node.clone(),
        }
    }
}

/// The attributes of an element and the members of an object, and the rest of the children.
fn split_children(n: &Node) -> (Vec<&Node>, Vec<&Node>) {
    n.children.iter().partition(|c| c.kind == NodeKind::Attribute || n.kind == NodeKind::Object)
}

impl Plan {
    fn new(olds: &[&Node]) -> Self {
        Self { kept: olds.iter().map(|n| Some((None, (*n).clone()))).collect(), inserted: Vec::new() }
    }

    fn set(&mut self, i: usize, entry: Option<(Option<Rewrite>, Node)>) {
        if let Some(slot) = self.kept.get_mut(i) {
            *slot = entry;
        }
    }

    fn changes_the_list(&self) -> bool {
        !self.inserted.is_empty() || self.kept.iter().any(Option::is_none)
    }

    /// The nodes in the order the text will have them.
    fn nodes(&self) -> Vec<Node> {
        let mut out = Vec::new();
        let at = |anchor: Option<usize>, out: &mut Vec<Node>| {
            out.extend(self.inserted.iter().filter(|i| i.anchor == anchor).map(|i| i.node.clone()));
        };
        at(None, &mut out);
        for (i, kept) in self.kept.iter().enumerate() {
            if let Some((_, node)) = kept {
                out.push(node.clone());
            }
            at(Some(i), &mut out);
        }
        out
    }
}

struct Merger<'t> {
    eol: &'static str,
    budget: usize,
    take: &'t dyn Fn(usize) -> Take,
    conflicts: Vec<TreeConflict>,
    count: usize,
    from_theirs: usize,
}

fn join(path: &str, label: &str) -> String {
    format!("{}/{label}", path.trim_end_matches('/'))
}

/// The name a child has in a path: by its name and place among those of its name.
fn label(parent: &Node, children: &[&Node], i: usize) -> String {
    let Some(n) = children.get(i) else { return i.to_string() };
    let nth = || children.iter().take(i + 1).filter(|c| c.kind == n.kind && c.name == n.name).count();
    match (parent.kind, n.kind) {
        (NodeKind::Object, _) => n.name.replace('~', "~0").replace('/', "~1"),
        (NodeKind::Array, _) => i.to_string(),
        (_, NodeKind::Element) => format!("{}[{}]", n.name, nth()),
        (_, NodeKind::Attribute) => format!("@{}", n.name),
        (_, NodeKind::Text) => format!("text()[{}]", nth()),
        (_, NodeKind::Comment) => format!("comment()[{}]", nth()),
        (_, NodeKind::ProcessingInstruction) => format!("processing-instruction('{}')[{}]", n.name, nth()),
        _ => i.to_string(),
    }
}

impl<'t> Merger<'t> {
    fn conflict(&mut self, path: String, base: Option<String>, ours: Option<String>, theirs: Option<String>) -> Take {
        let taken = (self.take)(self.count);
        self.count = self.count.saturating_add(1);
        // (There is no base to take when the documents had none for this node: ours stays.)
        let taken = if taken == Take::Base && base.is_none() { Take::Ours } else { taken };
        if self.conflicts.len() < MAX_CONFLICTS {
            self.conflicts.push(TreeConflict { path, base, ours, theirs, taken });
        }
        taken
    }

    /// What becomes of a child of ours whose value is now `change`: taken from theirs (`theirs`) or from the base (`was`), each with its
    /// list, or merged in place.
    fn rewrite(change: Change, node: &Node, ours: Of<'_>, was: Option<(Of<'_>, &Node)>, theirs: Option<(Of<'_>, &Node)>) -> Rewrite {
        let (value, taken) = match change {
            Change::Merged(value) => (value, false),
            Change::Taken(value) => (value, true),
        };
        let source = theirs.filter(|(_, n)| n.hash == node.hash).or(was.filter(|(_, n)| n.hash == node.hash));
        let entry = source.filter(|(list, n)| taken && (ours.block() || list.with(n).block())).map(|(list, n)| Inserted::new(None, 0, list, n));
        Rewrite { value, entry }
    }

    fn text(x: Of<'_>) -> String {
        x.slice(x.range()).to_owned()
    }

    /// Two nodes that stand for each other, with the node of the base they were made from: the new text of ours' (none: as it is) and the
    /// node it then is.
    fn pair(&mut self, b: Option<Of<'_>>, o: Of<'_>, t: Of<'_>, path: &str) -> (Option<Change>, Node) {
        let keep = || (None, o.node.clone());
        if o.node.hash == t.node.hash || b.is_some_and(|b| t.node.hash == b.node.hash) {
            return keep();
        }
        // (A collection in brackets and one in block style are not merged into each other.)
        if o.node.kind == t.node.kind && o.node.name == t.node.name && !o.node.kind.is_leaf() && o.block() == t.block() {
            let (text, node) = self.container(b.filter(|b| b.node.kind == o.node.kind), o, t, path);
            return ((text != o.slice(o.range())).then_some(Change::Merged(text)), node);
        }
        let take = |x: Of<'_>, eol| (Some(Change::Taken(adapt(x, x.range(), o.text, o.range().start, eol))), x.node.clone());
        if b.is_some_and(|b| o.node.hash == b.node.hash) {
            self.from_theirs += 1;
            return take(t, self.eol);
        }
        match self.conflict(path.to_owned(), b.map(Self::text), Some(Self::text(o)), Some(Self::text(t))) {
            Take::Ours => keep(),
            Take::Theirs => take(t, self.eol),
            Take::Base => b.map_or_else(keep, |b| take(b, self.eol)),
        }
    }

    /// The new text and node of a container both have, one of them changed from the other.
    fn container(&mut self, b: Option<Of<'_>>, o: Of<'_>, t: Of<'_>, path: &str) -> (String, Node) {
        let (bk, bo) = b.map_or_else(Default::default, |b| split_children(b.node));
        let (ok, oo) = split_children(o.node);
        let (tk, to) = split_children(t.node);
        let keyed = self.keyed(o.node, [b, Some(o), Some(t)], [&bk, &ok, &tk], path);
        // Text between the tags of an element is not moved piece by piece: when nodes come or go among it, the content is one thing.
        let shape = |list: &[&Node]| list.iter().map(|n| (n.kind, n.name.clone())).collect::<Vec<_>>();
        let has_text = bo.iter().chain(&oo).chain(&to).any(|n| n.kind == NodeKind::Text);
        let as_one = o.node.kind == NodeKind::Element && has_text && (shape(&bo) != shape(&oo) || shape(&oo) != shape(&to));
        let (ordered, from) = if as_one {
            (Plan::new(&oo), self.content(b.map(|b| (b, bo.as_slice())), (o, &oo), (t, &to), path))
        } else {
            (self.ordered(o.node, [b, Some(o), Some(t)], [&bo, &oo, &to], path), None)
        };
        let mut node = o.node.clone();
        node.children = keyed.nodes();
        match from {
            Some(from) => node.children.extend(split_children(from.node).1.into_iter().cloned()),
            None => node.children.extend(ordered.nodes()),
        }
        let text = match o.node.kind {
            NodeKind::Element | NodeKind::Document => self.write_xml(o, [(&ok, keyed), (&oo, ordered)], from),
            NodeKind::Object => self.write_list(o, &ok, &keyed),
            _ => self.write_list(o, &oo, &ordered),
        };
        (text, node)
    }

    /// Which element's content an element with text among it gets: none when ours stays.
    fn content<'a>(&mut self, b: Option<(Of<'a>, &[&Node])>, o: (Of<'a>, &[&Node]), t: (Of<'a>, &[&Node]), path: &str) -> Option<Of<'a>> {
        let hashes = |list: &[&Node]| list.iter().map(|n| n.hash).collect::<Vec<_>>();
        let (ours, theirs) = (hashes(o.1), hashes(t.1));
        let base = b.map(|b| hashes(b.1));
        if ours == theirs || base.as_ref() == Some(&theirs) {
            return None;
        }
        if base.as_ref() == Some(&ours) {
            self.from_theirs += 1;
            return Some(t.0);
        }
        let written = |x: Of<'_>| x.slice(inner(x)).to_owned();
        match self.conflict(path.to_owned(), b.map(|b| written(b.0)), Some(written(o.0)), Some(written(t.0))) {
            Take::Ours => None,
            Take::Theirs => Some(t.0),
            Take::Base => b.map(|b| b.0),
        }
    }

    /// Attributes and members: found by name (the n-th of a repeated name by its number).
    fn keyed(&mut self, parent: &Node, of: [Option<Of<'_>>; 3], lists: [&[&Node]; 3], path: &str) -> Plan {
        fn ids<'n>(nodes: &[&'n Node]) -> Vec<(&'n str, usize)> {
            let mut seen: HashMap<&str, usize> = HashMap::new();
            nodes
                .iter()
                .map(|n| {
                    let k = seen.entry(n.name.as_str()).and_modify(|c| *c += 1).or_insert(0);
                    (n.name.as_str(), *k)
                })
                .collect()
        }
        let [b, o, t] = of;
        let [bs, os, ts] = lists;
        let mut plan = Plan::new(os);
        let (Some(o), Some(t)) = (o, t) else { return plan };
        let (bi, oi, ti) = (ids(bs), ids(os), ids(ts));
        let at = |list: &[(&str, usize)]| -> HashMap<(String, usize), usize> {
            list.iter().enumerate().map(|(i, (n, k))| (((*n).to_owned(), *k), i)).collect()
        };
        let (bm, om, tm) = (at(&bi), at(&oi), at(&ti));
        let in_base = |id: &(&str, usize)| b.zip(bm.get(&(id.0.to_owned(), id.1)).and_then(|&i| bs.get(i))).map(|(b, n)| b.with(n));
        for (i, (on, id)) in os.iter().zip(&oi).enumerate() {
            let ours = o.with(on);
            let theirs = tm.get(&(id.0.to_owned(), id.1)).and_then(|&k| ts.get(k)).map(|n| t.with(n));
            let was = in_base(id);
            let path = join(path, &label(parent, os, i));
            match (was, theirs) {
                (was, Some(theirs)) => {
                    let (change, node) = self.pair(was, ours, theirs, &path);
                    let change = change.map(|c| Self::rewrite(c, &node, ours, b.zip(was.map(|w| w.node)), Some((t, theirs.node))));
                    plan.set(i, Some((change, node)));
                }
                (Some(was), None) => {
                    let Some(b) = b else { continue };
                    self.deleted_by_theirs(&mut plan, i, (b, was), ours, path);
                }
                (None, None) => {}
            }
        }
        // Where an entry of theirs goes: after the one of ours that theirs has before it.
        let mut anchor = None;
        for (k, (tn, id)) in ts.iter().zip(&ti).enumerate() {
            let key = (id.0.to_owned(), id.1);
            if let Some(&i) = om.get(&key) {
                anchor = Some(i);
                continue;
            }
            let theirs = t.with(tn);
            let path = join(path, &label(parent, ts, k));
            match b.zip(in_base(id)) {
                Some((b, was)) => self.deleted_by_ours(&mut plan, anchor, k, (b, was), (t, theirs), path),
                None => {
                    self.from_theirs += 1;
                    plan.inserted.push(Inserted::new(anchor, k, t, tn));
                }
            }
        }
        plan
    }

    /// Children in their order, matched with those of the base they stand for.
    fn ordered(&mut self, parent: &Node, of: [Option<Of<'_>>; 3], lists: [&[&Node]; 3], path: &str) -> Plan {
        let [b, o, t] = of;
        let [bs, os, ts] = lists;
        let mut plan = Plan::new(os);
        let (Some(o), Some(t)) = (o, t) else { return plan };
        let to_ours = stand_for(bs, os, false, self.budget);
        let to_theirs = stand_for(bs, ts, false, self.budget);
        // Which of ours and of theirs stand for a node of the base.
        let mut ours_of_base = vec![false; os.len()];
        for j in to_ours.iter().flatten() {
            if let Some(slot) = ours_of_base.get_mut(*j) {
                *slot = true;
            }
        }
        let mut base_of_theirs: Vec<Option<usize>> = vec![None; ts.len()];
        for (i, k) in to_theirs.iter().enumerate() {
            if let Some(slot) = k.and_then(|k| base_of_theirs.get_mut(k)) {
                *slot = Some(i);
            }
        }
        // Additions of ours, by what they are: the same addition of theirs is not made twice.
        let mut added_by_ours: HashMap<u128, usize> = HashMap::new();
        for (j, n) in os.iter().enumerate() {
            if ours_of_base.get(j) == Some(&false) {
                *added_by_ours.entry(n.hash).or_default() += 1;
            }
        }
        // Theirs' list from its start: the place in ours follows the nodes of the base both know, then ours' own additions there.
        let after = |j: Option<usize>| {
            let mut at = j;
            loop {
                let next = at.map_or(0, |a| a + 1);
                if ours_of_base.get(next) != Some(&false) {
                    return at;
                }
                at = Some(next);
            }
        };
        let mut anchor = after(None);
        for (k, tn) in ts.iter().enumerate() {
            let theirs = t.with(tn);
            let path = join(path, &label(parent, ts, k));
            let Some(i) = base_of_theirs.get(k).copied().flatten() else {
                if let Some(left) = added_by_ours.get_mut(&tn.hash).filter(|n| **n > 0) {
                    *left -= 1;
                    continue;
                }
                self.from_theirs += 1;
                plan.inserted.push(Inserted::new(anchor, k, t, tn));
                continue;
            };
            let Some((b, was)) = b.zip(bs.get(i)).map(|(b, n)| (b, b.with(n))) else { continue };
            match to_ours.get(i).copied().flatten() {
                Some(j) => {
                    anchor = after(Some(j));
                    if let Some(on) = os.get(j) {
                        let ours = o.with(on);
                        let (change, node) = self.pair(Some(was), ours, theirs, &path);
                        let change = change.map(|c| Self::rewrite(c, &node, ours, Some((b, was.node)), Some((t, tn))));
                        plan.set(j, Some((change, node)));
                    }
                }
                None => self.deleted_by_ours(&mut plan, anchor, k, (b, was), (t, theirs), path),
            }
        }
        // What theirs deleted.
        for (i, bn) in bs.iter().enumerate() {
            if to_theirs.get(i).copied().flatten().is_some() {
                continue;
            }
            let Some(j) = to_ours.get(i).copied().flatten() else { continue };
            let (Some(b), Some(on)) = (b, os.get(j)) else { continue };
            let path = join(path, &label(parent, bs, i));
            self.deleted_by_theirs(&mut plan, j, (b, b.with(bn)), o.with(on), path);
        }
        plan.inserted.sort_by_key(|i| i.order);
        plan
    }

    /// A node of the base (`was`, with its list) that theirs no longer has and ours still does.
    fn deleted_by_theirs(&mut self, plan: &mut Plan, i: usize, was: (Of<'_>, Of<'_>), ours: Of<'_>, path: String) {
        let (list, was) = was;
        if ours.node.hash == was.node.hash {
            self.from_theirs += 1;
            plan.set(i, None);
            return;
        }
        match self.conflict(path, Some(Self::text(was)), Some(Self::text(ours)), None) {
            Take::Ours => {}
            Take::Theirs => plan.set(i, None),
            Take::Base => {
                let text = adapt(was, was.range(), ours.text, ours.range().start, self.eol);
                let text = Self::rewrite(Change::Taken(text), was.node, ours, Some((list, was.node)), None);
                plan.set(i, Some((Some(text), was.node.clone())));
            }
        }
    }

    /// A node of the base that ours no longer has and theirs still does; `was` and `theirs` come with the lists they are in.
    fn deleted_by_ours(
        &mut self,
        plan: &mut Plan,
        anchor: Option<usize>,
        order: usize,
        was: (Of<'_>, Of<'_>),
        theirs: (Of<'_>, Of<'_>),
        path: String,
    ) {
        if theirs.1.node.hash == was.1.node.hash {
            return;
        }
        match self.conflict(path, Some(Self::text(was.1)), None, Some(Self::text(theirs.1))) {
            Take::Ours => {}
            Take::Theirs => plan.inserted.push(Inserted::new(anchor, order, theirs.0, theirs.1.node)),
            Take::Base => plan.inserted.push(Inserted::new(anchor, order, was.0, was.1.node)),
        }
    }

    /// An element (or the whole document) with its attributes and content changed.
    fn write_xml(&self, o: Of<'_>, lists: [(&[&Node], Plan); 2], from: Option<Of<'_>>) -> String {
        let span = o.node.span.clone();
        let text = o.slice(span.clone());
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        let [(attributes, keyed), (content, ordered)] = lists;
        // The end of the start tag's last attribute, or of its name.
        let mut attributes_end = o.node.name_span.end;
        for (i, a) in attributes.iter().enumerate() {
            attributes_end = attributes_end.max(a.span.end);
            match keyed.kept.get(i) {
                Some(Some((Some(new), _))) => edits.push((a.span.clone(), new.value.clone())),
                Some(None) => {
                    let before = o.text.get(..a.span.start).unwrap_or_default().trim_end();
                    edits.push((before.len()..a.span.end, String::new()));
                }
                _ => {}
            }
        }
        let new_attributes: String = keyed.inserted.iter().map(|i| format!(" {}", i.text)).collect();
        for (j, child) in content.iter().enumerate() {
            match ordered.kept.get(j) {
                Some(Some((Some(new), _))) => edits.push((child.span.clone(), new.value.clone())),
                Some(None) => {
                    let start = line_start(o.text, child.span.start);
                    let rest = o.text.get(child.span.end..).unwrap_or_default();
                    let line = rest.split('\n').next().unwrap_or_default();
                    let whole = starts_line(o.text, child.span.start) && line.trim().is_empty() && line.len() < rest.len();
                    edits.push((if whole { start..child.span.end + line.len() + 1 } else { child.span.clone() }, String::new()));
                }
                _ => {}
            }
        }
        let self_closing = o.node.kind == NodeKind::Element && text.ends_with("/>") && content.is_empty();
        let mut into_empty = String::new();
        let kept = |j: usize| ordered.kept.get(j).is_some_and(Option::is_some);
        // What an entry comes after: the nearest child up to its anchor that stays.
        let stays = |anchor: Option<usize>| anchor.and_then(|j| (0..=j).rev().find(|&i| kept(i)));
        let anchors: Vec<Option<usize>> = std::iter::once(None).chain((0..content.len()).map(Some)).collect();
        for anchor in anchors {
            let here: Vec<&Inserted> = ordered.inserted.iter().filter(|i| stays(i.anchor) == anchor).collect();
            if here.is_empty() {
                continue;
            }
            // The child to write after, or (at the start) the first one that stays, to write before.
            let sibling = match anchor {
                Some(j) => content.get(j),
                None => (0..content.len()).find(|&j| kept(j)).and_then(|j| content.get(j)),
            };
            let layout = sibling.or_else(|| content.first());
            let own_line = layout.is_some_and(|c| starts_line(o.text, c.span.start));
            let indent = layout.map_or("", |c| indentation(o.text, c.span.start));
            let slices = here.iter().map(|entry| {
                if says_in_lines(&entry.node) {
                    reindent(&entry.text, "", "", self.eol)
                } else {
                    reindent(&entry.text, &entry.indent, indent, self.eol)
                }
            });
            match (anchor, sibling) {
                (Some(_), Some(c)) => {
                    let new: String = slices.map(|s| if own_line { format!("{}{indent}{s}", self.eol) } else { s }).collect();
                    edits.push((c.span.end..c.span.end, new));
                }
                (None, Some(c)) => {
                    let new: String = slices.map(|s| if own_line { format!("{s}{}{indent}", self.eol) } else { s }).collect();
                    edits.push((c.span.start..c.span.start, new));
                }
                // Every child goes: what comes is written where the end tag is.
                _ if !content.is_empty() => {
                    if let Some(close) = text.rfind("</").map(|c| span.start + c) {
                        let own_line = own_line && starts_line(o.text, close);
                        let at = if own_line { line_start(o.text, close) } else { close };
                        let new: String = slices.map(|s| if own_line { format!("{indent}{s}{}", self.eol) } else { s }).collect();
                        edits.push((at..at, new));
                    }
                }
                _ => into_empty.extend(slices),
            }
        }
        if !into_empty.is_empty() {
            if self_closing {
                let slash = span.end.saturating_sub(2);
                edits.push((slash..span.end, format!(">{into_empty}</{}>", o.node.name)));
            } else if let Some(close) = text.rfind("</") {
                edits.push((span.start + close..span.start + close, into_empty));
            }
        }
        if let Some(from) = from {
            // (Text among the content: it is taken as it is written, with our line breaks.)
            let new = reindent(from.slice(inner(from)), "", "", self.eol);
            if text.ends_with("/>") {
                edits.push((span.end.saturating_sub(2)..span.end, format!(">{new}</{}>", o.node.name)));
            } else {
                edits.push((inner(o), new));
            }
        }
        if !new_attributes.is_empty() {
            edits.push((attributes_end..attributes_end, new_attributes));
        }
        apply(text, span.start, edits)
    }

    /// An object or an array (a mapping or a sequence) with its entries changed.
    fn write_list(&self, o: Of<'_>, olds: &[&Node], plan: &Plan) -> String {
        let outer = o.range();
        let text = o.slice(outer.clone());
        let rewrite = |i: usize| plan.kept.get(i).and_then(Option::as_ref).and_then(|(new, _)| new.as_ref());
        let flow = o.flow();
        let object = o.node.kind == NodeKind::Object;
        // An entry from another document, as it is written at `indent` here.
        let written = |entry: &Inserted, indent: &str| {
            let mut body = reindent(&entry.text, &" ".repeat(entry.column), indent, self.eol);
            // An item of a sequence has its `- ` in a block sequence only.
            if !object && !flow && !body.starts_with('-') {
                body.insert_str(0, "- ");
            } else if !object && flow && body.starts_with("- ") {
                body.replace_range(..2, "");
            }
            body
        };
        if !plan.changes_the_list() {
            let edits = olds
                .iter()
                .enumerate()
                .filter_map(|(i, n)| {
                    let new = rewrite(i)?;
                    Some(match &new.entry {
                        Some(entry) => {
                            let range = o.entry(n);
                            let indent = " ".repeat(column(o.text, range.start));
                            (range, written(entry, &indent))
                        }
                        None => (o.with(n).range(), new.value.clone()),
                    })
                })
                .collect();
            return apply(text, outer.start, edits);
        }
        let (open, close) = if object { ("{", "}") } else { ("[", "]") };
        let separator = if flow { "," } else { "" };
        let entries: Vec<Range<usize>> = olds.iter().map(|n| o.entry(n)).collect();
        // Between two entries: what stays with the one before (before and after its comma) and what starts the one after.
        let split = |between: &str| -> (String, String, String) {
            let comma = if flow { find_comma(between) } else { None };
            let (before, rest) = match comma {
                Some(at) => (between.get(..at).unwrap_or_default(), between.get(at + 1..).unwrap_or_default()),
                None => ("", between),
            };
            match rest.find('\n') {
                Some(n) => {
                    let n = if rest.get(..n).is_some_and(|l| l.ends_with('\r')) { n - 1 } else { n };
                    (before.to_owned(), rest.get(..n).unwrap_or_default().to_owned(), rest.get(n..).unwrap_or_default().to_owned())
                }
                None => (before.to_owned(), String::new(), rest.to_owned()),
            }
        };
        let between: Vec<(String, String, String)> = entries
            .windows(2)
            .map(|w| split(o.text.get(w.first().map_or(0, |a| a.end)..w.get(1).map_or(0, |b| b.start)).unwrap_or_default()))
            .collect();
        let prefix = entries.first().map_or_else(|| open.to_owned(), |f| o.text.get(outer.start..f.start).unwrap_or_default().to_owned());
        let mut suffix = entries.last().map_or_else(|| close.to_owned(), |l| o.text.get(l.end..outer.end).unwrap_or_default().to_owned());
        // A comment after the last entry on its line stays with it.
        let mut last_tail = String::new();
        let line = suffix.split('\n').next().unwrap_or_default().trim_end_matches('\r');
        if line.contains('#') || line.contains("//") || line.contains("/*") {
            last_tail = line.to_owned();
            suffix = suffix.split_off(line.len());
        }
        let default_lead = match entries.first() {
            Some(first) if !flow => format!("{}{}", self.eol, " ".repeat(column(o.text, first.start))),
            Some(first) => match between.first() {
                Some((_, _, lead)) => lead.trim_end_matches(|c: char| !c.is_whitespace()).to_owned(),
                None if starts_line(o.text, first.start) => format!("{}{}", self.eol, indentation(o.text, first.start)),
                None => " ".to_owned(),
            },
            None => " ".to_owned(),
        };
        let default_lead = match default_lead.rfind('\n') {
            Some(n) if flow => format!("{}{}", self.eol, default_lead.get(n + 1..).unwrap_or_default()),
            _ => default_lead,
        };
        // (body, lead, what stays with it before and after its comma)
        let mut items: Vec<(String, String, String, String)> = Vec::new();
        let insert = |anchor: Option<usize>, items: &mut Vec<(String, String, String, String)>| {
            for entry in plan.inserted.iter().filter(|i| i.anchor == anchor) {
                let indent = entries.first().map_or_else(String::new, |f| " ".repeat(column(o.text, f.start)));
                let body = written(entry, &indent);
                items.push((body, String::new(), String::new(), String::new()));
            }
        };
        insert(None, &mut items);
        for (i, (n, entry)) in olds.iter().zip(&entries).enumerate() {
            if plan.kept.get(i).is_some_and(Option::is_some) {
                let value = o.with(n).range();
                let body = match rewrite(i) {
                    Some(Rewrite { entry: Some(other), .. }) => written(other, &" ".repeat(column(o.text, entry.start))),
                    Some(new) => format!("{}{}", o.text.get(entry.start..value.start).unwrap_or_default(), new.value),
                    None => o.text.get(entry.clone()).unwrap_or_default().to_owned(),
                };
                let lead = i.checked_sub(1).and_then(|p| between.get(p)).map_or_else(String::new, |b| b.2.clone());
                let (before, after) = match between.get(i) {
                    Some((before, after, _)) => (before.clone(), after.clone()),
                    None => (String::new(), last_tail.clone()),
                };
                items.push((body, lead, before, after));
            }
            insert(Some(i), &mut items);
        }
        if items.is_empty() {
            return format!("{open}{close}");
        }
        let mut out = prefix;
        let mut tail: Option<(String, String)> = None;
        for (body, lead, before, after) in items {
            match tail.take() {
                // The first: a comment that was above it stays above it.
                None => out.push_str(lead.trim_start()),
                Some((before, after)) => {
                    out.push_str(&before);
                    out.push_str(separator);
                    out.push_str(&after);
                    out.push_str(if lead.is_empty() { &default_lead } else { &lead });
                }
            }
            out.push_str(&body);
            tail = Some((before, after));
        }
        if let Some((before, after)) = tail {
            out.push_str(&before);
            out.push_str(&after);
        }
        out.push_str(&suffix);
        out
    }
}

/// Where the content of an element is: between its start tag and its end tag (empty for `<e/>`).
fn inner(x: Of<'_>) -> Range<usize> {
    let span = x.node.span.clone();
    // (The start tag ends at the first `>` after its last attribute: a `>` in a value is before that.)
    let attributes = x.node.children.iter().filter(|c| c.kind == NodeKind::Attribute).map(|c| c.span.end);
    let from = attributes.fold(x.node.name_span.end, usize::max);
    let start = x.text.get(from..span.end).and_then(|t| t.find('>')).map_or(span.end, |i| from + i + 1);
    let end = x.slice(span.clone()).rfind("</").map_or(start, |i| span.start + i);
    start..end.max(start)
}

/// The comma that separates two entries, not one inside a comment.
fn find_comma(between: &str) -> Option<usize> {
    let mut chars = between.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            ',' => return Some(i),
            '/' if chars.peek().is_some_and(|(_, n)| *n == '/') => {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek().is_some_and(|(_, n)| *n == '*') => {
                chars.next();
                let mut star = false;
                for (_, c) in chars.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            '#' => {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Leave out of an XML tree the white space that only lays it out: text of nothing but white space, with a line break.
fn without_layout(node: &mut Node) {
    if matches!(node.kind, NodeKind::Element | NodeKind::Document) {
        node.children.retain(|c| !(c.kind == NodeKind::Text && c.text.contains(['\n', '\r']) && c.text.trim().is_empty()));
    }
    for child in &mut node.children {
        without_layout(child);
    }
}

fn read(text: &str, family: Family, which: &str) -> Result<Node, DiffError> {
    let mut node = family.read(text).map_err(|e| DiffError { offset: e.offset, message: format!("{which}: {}", e.message) })?;
    if family == Family::Yaml && xmlcraft_yaml_syntax::parse(text, &xmlcraft_yaml_syntax::Options::default()).documents.len() > 1 {
        return Err(DiffError { offset: None, message: format!("{which}: a file of several YAML documents is merged by lines") });
    }
    without_layout(&mut node);
    node.seal(&TreeOptions::default());
    Ok(node)
}

/// What a text has that its tree does not: the XML declaration and DOCTYPE, or the comments of JSON and YAML.
fn outside_the_tree(text: &str, family: Family) -> String {
    match family {
        Family::Xml => {
            let parsed = xmlcraft_syntax::parse(text);
            parsed
                .syntax()
                .children()
                .filter(|n| matches!(n.kind(), xmlcraft_syntax::SyntaxKind::XmlDecl | xmlcraft_syntax::SyntaxKind::Doctype))
                .map(|n| n.text().to_string().replace("\r\n", "\n"))
                .collect()
        }
        Family::Json | Family::Yaml => {
            let marker = if family == Family::Yaml { "#" } else { "//" };
            text.lines()
                .filter_map(|l| l.find(marker).or_else(|| (family == Family::Json).then(|| l.find("/*")).flatten()).and_then(|at| l.get(at..)))
                .map(|c| format!("{}\n", c.trim_end()))
                .collect()
        }
    }
}

fn is_strict_json(text: &str) -> bool {
    let read = xmlcraft_json_syntax::parse(text, &JsonOptions { dialect: Dialect::Json, ..JsonOptions::default() });
    read.diagnostics.iter().all(|d| d.severity() != Severity::Error)
}

/// Merge what `theirs` changed against `base` into `ours`. `take` says what to do with the conflict of that number (from 0). A document
/// that cannot be read as a tree, or a result that does not read as the merge meant, is an error.
pub fn merge_trees(base: &str, ours: &str, theirs: &str, family: Family, take: &dyn Fn(usize) -> Take) -> Result<TreeMerge, DiffError> {
    let b = read(base, family, "the base")?;
    let o = read(ours, family, "ours")?;
    let t = read(theirs, family, "theirs")?;
    let eol = if ours.contains("\r\n") { "\r\n" } else { "\n" };
    let mut merger = Merger { eol, budget: TreeOptions::default().budget, take, conflicts: Vec::new(), count: 0, from_theirs: 0 };
    let (of_b, of_o, of_t) = (Of { node: &b, text: base }, Of { node: &o, text: ours }, Of { node: &t, text: theirs });
    let (new, mut expected) = merger.pair(Some(of_b), of_o, of_t, "");
    let text = match new {
        Some(new) => {
            let range = of_o.range();
            apply(ours, 0, vec![(range, new.into_text())])
        }
        None => ours.to_owned(),
    };
    expected.seal(&TreeOptions::default());
    let refused = || DiffError {
        offset: None,
        message: "these documents cannot be merged by tree without changing how they read; merge them by lines".to_owned(),
    };
    let actual = read(&text, family, "the merged text").map_err(|_| refused())?;
    if actual.hash != expected.hash || (family == Family::Json && is_strict_json(ours) && !is_strict_json(&text)) {
        return Err(refused());
    }
    let mut left_out = Vec::new();
    let (before, mine, after) = (outside_the_tree(base, family), outside_the_tree(ours, family), outside_the_tree(theirs, family));
    if after != before && after != mine {
        left_out.push(match family {
            Family::Xml => "theirs changed the XML declaration or the DOCTYPE: ours is kept".to_owned(),
            Family::Json | Family::Yaml => "theirs changed comments: ours are kept".to_owned(),
        });
    }
    Ok(TreeMerge { text, conflicts: merger.conflicts, conflict_count: merger.count, from_theirs: merger.from_theirs, left_out })
}
