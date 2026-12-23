//! The patterns: each is made once (hash consing), and the constructors apply what `notAllowed` and `empty` do (§4.20 and §4.21), so
//! that equal patterns are one pattern and the derivatives stay small.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub(crate) type PatId = u32;

pub(crate) const EMPTY: PatId = 0;
pub(crate) const NOT_ALLOWED: PatId = 1;
pub(crate) const TEXT: PatId = 2;

/// Patterns are no more deeply nested than this, which bounds the recursion of everything that walks them.
pub(crate) const MAX_PATTERN_DEPTH: u32 = 1000;
/// A schema, and the validation of one document against it, make no more patterns than this.
pub(crate) const MAX_PATTERNS: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Node {
    Empty,
    NotAllowed,
    Text,
    /// At least two, sorted, none of them a choice or `notAllowed`.
    Choice(Arc<[PatId]>),
    Interleave(PatId, PatId),
    Group(PatId, PatId),
    OneOrMore(PatId),
    List(PatId),
    /// The datatype's number, and the pattern it must not match.
    Data(u32, Option<PatId>),
    /// The number of a `value` pattern.
    Value(u32),
    /// The number of the name class, and the pattern of the value.
    Attribute(u32, PatId),
    /// The number of an element definition.
    Element(u32),
    /// What is left of an element's content, and what comes after its end tag.
    After(PatId, PatId),
}

#[derive(Clone, Copy, Debug)]
struct Info {
    nullable: bool,
    depth: u32,
    /// Whether a `data`, `value` or `list` pattern is where text is matched, so that the derivative depends on the text.
    reads_text: bool,
}

#[derive(Clone)]
pub(crate) struct Store {
    nodes: Vec<Node>,
    info: Vec<Info>,
    index: HashMap<Node, PatId>,
    /// A bound was passed: what has been made since is not to be trusted.
    pub full: bool,
}

impl Store {
    pub(crate) fn new() -> Self {
        let mut store = Self { nodes: Vec::new(), info: Vec::new(), index: HashMap::new(), full: false };
        for node in [Node::Empty, Node::NotAllowed, Node::Text] {
            store.intern(node);
        }
        store
    }

    pub(crate) fn node(&self, id: PatId) -> Node {
        self.nodes.get(id as usize).cloned().unwrap_or(Node::NotAllowed)
    }

    pub(crate) fn nullable(&self, id: PatId) -> bool {
        self.info.get(id as usize).is_some_and(|i| i.nullable)
    }

    pub(crate) fn reads_text(&self, id: PatId) -> bool {
        self.info.get(id as usize).is_some_and(|i| i.reads_text)
    }

    fn intern(&mut self, node: Node) -> PatId {
        if let Some(id) = self.index.get(&node) {
            return *id;
        }
        let info = |id: &PatId| self.info.get(*id as usize).copied().unwrap_or(Info { nullable: false, depth: 0, reads_text: false });
        let (nullable, depth, reads_text) = match &node {
            Node::Empty | Node::Text => (true, 0, false),
            Node::NotAllowed => (false, 0, false),
            Node::Choice(all) => all.iter().map(info).fold((false, 0, false), |(n, d, r), i| (n || i.nullable, d.max(i.depth), r || i.reads_text)),
            Node::Interleave(a, b) | Node::Group(a, b) => {
                let (a, b) = (info(a), info(b));
                (a.nullable && b.nullable, a.depth.max(b.depth), a.reads_text || b.reads_text)
            }
            Node::OneOrMore(p) => {
                let p = info(p);
                (p.nullable, p.depth, p.reads_text)
            }
            Node::After(p, q) => {
                let (p, q) = (info(p), info(q));
                (false, p.depth.max(q.depth), p.reads_text)
            }
            Node::List(p) => (false, info(p).depth, true),
            Node::Data(_, except) => (false, except.map_or(0, |p| info(&p).depth), true),
            Node::Value(_) => (false, 0, true),
            Node::Attribute(_, p) => (false, info(p).depth, false),
            Node::Element(_) => (false, 0, false),
        };
        let depth = depth.saturating_add(1);
        if depth > MAX_PATTERN_DEPTH || self.nodes.len() >= MAX_PATTERNS {
            self.full = true;
            return NOT_ALLOWED;
        }
        let Ok(id) = PatId::try_from(self.nodes.len()) else {
            self.full = true;
            return NOT_ALLOWED;
        };
        self.nodes.push(node.clone());
        self.info.push(Info { nullable, depth, reads_text });
        self.index.insert(node, id);
        id
    }

    pub(crate) fn choice(&mut self, a: PatId, b: PatId) -> PatId {
        if a == b || b == NOT_ALLOWED {
            return a;
        }
        if a == NOT_ALLOWED {
            return b;
        }
        self.choice_of([a, b])
    }

    pub(crate) fn choice_of(&mut self, alternatives: impl IntoIterator<Item = PatId>) -> PatId {
        let mut all: Vec<PatId> = Vec::new();
        for p in alternatives {
            match self.nodes.get(p as usize) {
                Some(Node::NotAllowed) | None => {}
                Some(Node::Choice(inner)) => all.extend_from_slice(inner),
                Some(_) => all.push(p),
            }
        }
        all.sort_unstable();
        all.dedup();
        self.join_same_content(&mut all);
        match all.as_slice() {
            [] => NOT_ALLOWED,
            [one] => *one,
            _ => self.intern(Node::Choice(all.into())),
        }
    }

    /// Joins the alternatives that have the same content left to match: `After(p, q) | After(p, r)` is `After(p, q | r)`. Without
    /// this, a recursive schema such as a binary tree doubles the alternatives with every level of the document.
    fn join_same_content(&mut self, alternatives: &mut Vec<PatId>) {
        let mut followers: BTreeMap<PatId, Vec<PatId>> = BTreeMap::new();
        let mut rest = Vec::new();
        for p in alternatives.iter() {
            match self.nodes.get(*p as usize) {
                Some(Node::After(content, follow)) => followers.entry(*content).or_default().push(*follow),
                _ => rest.push(*p),
            }
        }
        if followers.values().all(|follow| follow.len() < 2) {
            return;
        }
        for (content, follow) in followers {
            // Each joined choice is nested less deeply than the alternatives, which bounds this recursion.
            let follow = self.choice_of(follow);
            let joined = self.after(content, follow);
            if joined != NOT_ALLOWED {
                rest.push(joined);
            }
        }
        rest.sort_unstable();
        rest.dedup();
        *alternatives = rest;
    }

    pub(crate) fn group(&mut self, a: PatId, b: PatId) -> PatId {
        match (a, b) {
            (NOT_ALLOWED, _) | (_, NOT_ALLOWED) => NOT_ALLOWED,
            (EMPTY, other) | (other, EMPTY) => other,
            _ => self.intern(Node::Group(a, b)),
        }
    }

    pub(crate) fn interleave(&mut self, a: PatId, b: PatId) -> PatId {
        match (a, b) {
            (NOT_ALLOWED, _) | (_, NOT_ALLOWED) => NOT_ALLOWED,
            (EMPTY, other) | (other, EMPTY) => other,
            // It does not matter which comes first, so they are written in one order.
            _ => self.intern(Node::Interleave(a.min(b), a.max(b))),
        }
    }

    pub(crate) fn one_or_more(&mut self, p: PatId) -> PatId {
        match self.nodes.get(p as usize) {
            Some(Node::NotAllowed | Node::Empty | Node::OneOrMore(_)) | None => p,
            Some(_) => self.intern(Node::OneOrMore(p)),
        }
    }

    pub(crate) fn optional(&mut self, p: PatId) -> PatId {
        self.choice(p, EMPTY)
    }

    pub(crate) fn list(&mut self, p: PatId) -> PatId {
        if p == NOT_ALLOWED { p } else { self.intern(Node::List(p)) }
    }

    pub(crate) fn data(&mut self, datatype: u32, except: Option<PatId>) -> PatId {
        self.intern(Node::Data(datatype, except.filter(|p| *p != NOT_ALLOWED)))
    }

    pub(crate) fn value(&mut self, number: u32) -> PatId {
        self.intern(Node::Value(number))
    }

    pub(crate) fn attribute(&mut self, names: u32, p: PatId) -> PatId {
        if p == NOT_ALLOWED { p } else { self.intern(Node::Attribute(names, p)) }
    }

    pub(crate) fn element(&mut self, number: u32) -> PatId {
        self.intern(Node::Element(number))
    }

    pub(crate) fn after(&mut self, a: PatId, b: PatId) -> PatId {
        if a == NOT_ALLOWED || b == NOT_ALLOWED { NOT_ALLOWED } else { self.intern(Node::After(a, b)) }
    }

    /// The patterns of a `group` or `interleave` of many, as a balanced tree, so that it is only as deep as it must be.
    pub(crate) fn balanced(&mut self, parts: &[PatId], interleave: bool) -> PatId {
        match parts {
            [] => EMPTY,
            [one] => *one,
            _ => {
                let (left, right) = parts.split_at(parts.len() / 2);
                let (left, right) = (self.balanced(left, interleave), self.balanced(right, interleave));
                if interleave { self.interleave(left, right) } else { self.group(left, right) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_apply_empty_and_not_allowed() {
        let mut s = Store::new();
        let a = s.element(0);
        let b = s.element(1);
        assert_eq!(s.group(a, EMPTY), a);
        assert_eq!(s.group(a, NOT_ALLOWED), NOT_ALLOWED);
        assert_eq!(s.choice(a, NOT_ALLOWED), a);
        assert_eq!(s.choice(a, a), a);
        let ab = s.choice(a, b);
        assert_eq!(s.choice(b, a), ab);
        assert_eq!(s.choice(ab, a), ab);
        assert_eq!(s.interleave(a, b), s.interleave(b, a));
        assert_eq!(s.one_or_more(EMPTY), EMPTY);
        assert!(!s.nullable(ab));
        let maybe = s.optional(a);
        assert!(s.nullable(maybe));
    }

    #[test]
    fn a_very_deep_pattern_is_refused_rather_than_made() {
        let mut s = Store::new();
        let mut p = s.element(0);
        for n in 1..=MAX_PATTERN_DEPTH + 1 {
            let e = s.element(n);
            p = s.group(p, e);
        }
        assert!(s.full);
    }
}
