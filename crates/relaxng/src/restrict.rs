//! The restrictions of §7 on a simplified schema: the paths that are prohibited, the content types, and what attributes and
//! interleaves may share. And the ID types of the DTD compatibility specification.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::SchemaError;
use crate::ast::Loc;
use crate::datatype::IdType;
use crate::load::MAX_SCHEMA_ERRORS;
use crate::name::NameClass;
use crate::simplify::{Grammar, Name};
use crate::store::{Node, PatId, Store};

const IN_ATTRIBUTE: u8 = 1;
const IN_ONE_OR_MORE: u8 = 2;
/// Below a `group` or `interleave` that is below a `oneOrMore`.
const IN_REPEATED_GROUP: u8 = 4;
const IN_LIST: u8 = 8;
const IN_EXCEPT: u8 = 16;
const AT_START: u8 = 32;

struct Checker<'g, 'l> {
    grammar: &'g Grammar,
    locations: &'l [String],
    errors: Vec<SchemaError>,
    /// Where the rule being checked is, for the message.
    at: Loc,
    seen: HashSet<(PatId, u8)>,
    content_types: HashMap<PatId, Option<u8>>,
    attributes: HashMap<PatId, Rc<Vec<u32>>>,
    elements: HashMap<PatId, Rc<Vec<u32>>>,
    text: HashMap<PatId, bool>,
}

/// The elements that a document can reach, in the order they are met.
pub(crate) fn reachable(grammar: &Grammar) -> Vec<u32> {
    let mut found = Vec::new();
    let mut seen_elements = HashSet::new();
    let mut seen_patterns = HashSet::new();
    let mut stack = vec![grammar.start];
    let mut next = 0;
    loop {
        while let Some(p) = stack.pop() {
            if !seen_patterns.insert(p) {
                continue;
            }
            match grammar.store.node(p) {
                Node::Element(n) => {
                    if seen_elements.insert(n) {
                        found.push(n);
                    }
                }
                other => stack.extend(children(&other)),
            }
        }
        let Some(n) = found.get(next).copied() else { break };
        next += 1;
        if let Some(e) = grammar.elements.get(n as usize) {
            stack.push(e.content);
        }
    }
    found
}

/// The patterns a pattern is made of (an element's content is not one of them).
pub(crate) fn children(node: &Node) -> Vec<PatId> {
    match node {
        Node::Choice(all) => all.to_vec(),
        Node::Interleave(a, b) | Node::Group(a, b) | Node::After(a, b) => vec![*a, *b],
        Node::OneOrMore(p) | Node::List(p) | Node::Attribute(_, p) => vec![*p],
        Node::Data(_, except) => except.iter().copied().collect(),
        Node::Empty | Node::NotAllowed | Node::Text | Node::Value(_) | Node::Element(_) => Vec::new(),
    }
}

impl Checker<'_, '_> {
    fn store(&self) -> &Store {
        &self.grammar.store
    }

    fn fail(&mut self, message: impl Into<String>) {
        if self.errors.len() >= MAX_SCHEMA_ERRORS {
            return;
        }
        let location = self.locations.get(self.at.doc as usize).cloned().unwrap_or_default();
        let error = SchemaError { location, span: self.at.span(), message: message.into() };
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }

    /// §7.1, and the part of §7.3 that needs a `oneOrMore` above an attribute of many names.
    fn paths(&mut self, p: PatId, flags: u8) {
        if !self.seen.insert((p, flags)) {
            return;
        }
        let node = self.store().node(p);
        let forbid = |mask: u8| flags & mask != 0;
        match &node {
            Node::Attribute(names, content) => {
                if forbid(IN_ATTRIBUTE | IN_REPEATED_GROUP | IN_LIST | IN_EXCEPT | AT_START) {
                    let why = if forbid(IN_ATTRIBUTE) {
                        "an attribute cannot hold another attribute"
                    } else if forbid(IN_REPEATED_GROUP) {
                        "an attribute cannot be repeated together with other content ('oneOrMore' of a group or interleave with an attribute)"
                    } else if forbid(IN_LIST) {
                        "an attribute cannot be in a list"
                    } else if forbid(IN_EXCEPT) {
                        "an attribute cannot be in an 'except' of 'data'"
                    } else {
                        "the start of a schema cannot be an attribute"
                    };
                    self.fail(why);
                }
                if flags & IN_ONE_OR_MORE == 0 && self.grammar.names.get(*names as usize).is_some_and(NameClass::is_infinite) {
                    self.fail("an attribute with 'anyName' or 'nsName' has to be repeated ('zeroOrMore' or 'oneOrMore')");
                }
                self.paths(*content, flags | IN_ATTRIBUTE);
            }
            Node::Element(_) => {
                if forbid(IN_ATTRIBUTE | IN_LIST | IN_EXCEPT) {
                    let inside = if forbid(IN_ATTRIBUTE) {
                        "an attribute"
                    } else if forbid(IN_LIST) {
                        "a list"
                    } else {
                        "an 'except' of 'data'"
                    };
                    self.fail(format!("an element cannot be in {inside}"));
                }
            }
            Node::Text => {
                if forbid(IN_LIST | IN_EXCEPT | AT_START) {
                    self.fail("'text' is not allowed in a list, in an 'except' of 'data' or at the start of a schema");
                }
            }
            Node::Empty => {
                if forbid(IN_EXCEPT | AT_START) {
                    self.fail("'empty' (also from 'optional' or 'zeroOrMore') is not allowed at the start of a schema or in an 'except' of 'data'");
                }
            }
            Node::Value(_) => {
                if forbid(AT_START) {
                    self.fail("the start of a schema has to be elements, not a value");
                }
            }
            Node::Data(_, except) => {
                if forbid(AT_START) {
                    self.fail("the start of a schema has to be elements, not data");
                }
                if let Some(except) = except {
                    self.paths(*except, flags | IN_EXCEPT);
                }
            }
            Node::List(content) => {
                if forbid(IN_LIST | IN_EXCEPT | AT_START) {
                    self.fail("a list is not allowed in a list, in an 'except' of 'data' or at the start of a schema");
                }
                self.paths(*content, flags | IN_LIST);
            }
            Node::Interleave(a, b) | Node::Group(a, b) => {
                let interleave = matches!(node, Node::Interleave(..));
                if forbid(IN_EXCEPT | AT_START) || (interleave && forbid(IN_LIST)) {
                    let what = if interleave { "'interleave' is" } else { "a group is" };
                    self.fail(format!("{what} not allowed here (in a list, in an 'except' of 'data' or at the start of a schema)"));
                }
                let below = if flags & IN_ONE_OR_MORE != 0 { flags | IN_REPEATED_GROUP } else { flags };
                self.paths(*a, below);
                self.paths(*b, below);
            }
            Node::OneOrMore(content) => {
                if forbid(IN_EXCEPT | AT_START) {
                    self.fail("'oneOrMore' is not allowed at the start of a schema or in an 'except' of 'data'");
                }
                self.paths(*content, flags | IN_ONE_OR_MORE);
            }
            Node::Choice(all) => {
                for p in all.iter() {
                    self.paths(*p, flags);
                }
            }
            Node::NotAllowed | Node::After(..) => {}
        }
    }

    /// §7.2: 0 for empty, 1 for complex, 2 for simple; `None` when the pattern has no content type.
    fn content_type(&mut self, p: PatId) -> Option<u8> {
        if let Some(found) = self.content_types.get(&p) {
            return *found;
        }
        let groupable = |a: u8, b: u8| a == 0 || b == 0 || (a == 1 && b == 1);
        let found = match self.store().node(p) {
            Node::Empty | Node::NotAllowed => Some(0),
            Node::Text | Node::Element(_) => Some(1),
            Node::Value(_) | Node::List(_) => Some(2),
            Node::Data(_, except) => match except {
                Some(except) => self.content_type(except).map(|_| 2),
                None => Some(2),
            },
            Node::Attribute(_, content) => self.content_type(content).map(|_| 0),
            Node::Group(a, b) | Node::Interleave(a, b) => match (self.content_type(a), self.content_type(b)) {
                (Some(a), Some(b)) if groupable(a, b) => Some(a.max(b)),
                _ => None,
            },
            Node::OneOrMore(content) => self.content_type(content).filter(|c| groupable(*c, *c)),
            Node::Choice(all) => all.iter().try_fold(0, |max: u8, p| self.content_type(*p).map(|c| max.max(c))),
            Node::After(..) => None,
        };
        self.content_types.insert(p, found);
        found
    }

    /// The name classes (by number) of the attribute patterns that occur in `p` (§7.3).
    fn attributes_in(&mut self, p: PatId) -> Rc<Vec<u32>> {
        if let Some(found) = self.attributes.get(&p) {
            return found.clone();
        }
        let found = match self.store().node(p) {
            Node::Attribute(n, _) => Rc::new(vec![n]),
            node @ (Node::Choice(_) | Node::Interleave(..) | Node::Group(..) | Node::OneOrMore(_)) => {
                let mut all = Vec::new();
                for child in children(&node) {
                    all.extend_from_slice(&self.attributes_in(child));
                }
                all.sort_unstable();
                all.dedup();
                Rc::new(all)
            }
            _ => Rc::default(),
        };
        self.attributes.insert(p, found.clone());
        found
    }

    fn elements_in(&mut self, p: PatId) -> Rc<Vec<u32>> {
        if let Some(found) = self.elements.get(&p) {
            return found.clone();
        }
        let found = match self.store().node(p) {
            Node::Element(n) => Rc::new(vec![n]),
            node @ (Node::Choice(_) | Node::Interleave(..) | Node::Group(..) | Node::OneOrMore(_)) => {
                let mut all = Vec::new();
                for child in children(&node) {
                    all.extend_from_slice(&self.elements_in(child));
                }
                all.sort_unstable();
                all.dedup();
                Rc::new(all)
            }
            _ => Rc::default(),
        };
        self.elements.insert(p, found.clone());
        found
    }

    fn text_in(&mut self, p: PatId) -> bool {
        if let Some(found) = self.text.get(&p) {
            return *found;
        }
        let found = match self.store().node(p) {
            Node::Text => true,
            node @ (Node::Choice(_) | Node::Interleave(..) | Node::Group(..) | Node::OneOrMore(_)) => {
                children(&node).into_iter().any(|child| self.text_in(child))
            }
            _ => false,
        };
        self.text.insert(p, found);
        found
    }

    /// §7.3 for a `group` or `interleave`, and §7.4 for an `interleave`.
    fn shared(&mut self, a: PatId, b: PatId, interleave: bool) {
        let (left, right) = (self.attributes_in(a), self.attributes_in(b));
        let grammar = self.grammar;
        if let Some(name) = overlap(&attribute_names(grammar, &left), &attribute_names(grammar, &right)) {
            self.fail(format!("the attribute {name} can occur twice on one element"));
        }
        if !interleave {
            return;
        }
        let (left, right) = (self.elements_in(a), self.elements_in(b));
        if let Some(name) = overlap(&element_names(grammar, &left), &element_names(grammar, &right)) {
            self.fail(format!("the element {name} is on both sides of an 'interleave'"));
        }
        if self.text_in(a) && self.text_in(b) {
            self.fail("'text' is on both sides of an 'interleave' (or in two 'mixed' parts of one)");
        }
    }

    fn check_from(&mut self, root: PatId) {
        let mut stack = vec![root];
        let mut seen = HashSet::new();
        while let Some(p) = stack.pop() {
            if !seen.insert(p) {
                continue;
            }
            match self.store().node(p) {
                Node::Group(a, b) => self.shared(a, b, false),
                Node::Interleave(a, b) => self.shared(a, b, true),
                _ => {}
            }
            stack.extend(children(&self.store().node(p)));
        }
    }
}

fn attribute_names<'g>(grammar: &'g Grammar, numbers: &[u32]) -> Vec<&'g NameClass> {
    numbers.iter().filter_map(|n| grammar.names.get(*n as usize)).collect()
}

fn element_names<'g>(grammar: &'g Grammar, numbers: &[u32]) -> Vec<&'g NameClass> {
    numbers.iter().filter_map(|n| grammar.elements.get(*n as usize).map(|e| &e.name)).collect()
}

/// A name of both sets, described for a message.
fn overlap(a: &[&NameClass], b: &[&NameClass]) -> Option<String> {
    let mut singles = HashSet::new();
    let mut others = Vec::new();
    for class in b {
        match class.single() {
            Some(name) => {
                singles.insert(name);
            }
            None => others.push(*class),
        }
    }
    for class in a {
        match class.single() {
            Some(name) => {
                if singles.contains(&name) || others.iter().any(|o| o.contains(name.0, name.1)) {
                    return Some(format!("'{}'", name.1));
                }
            }
            None => {
                if let Some((_, local)) = singles.iter().find(|(ns, local)| class.contains(ns, local)) {
                    return Some(format!("'{local}'"));
                }
                if others.iter().any(|o| class.overlaps(o)) {
                    return Some("of any name".to_owned());
                }
            }
        }
    }
    None
}

/// Check the restrictions of §7 on every part of the schema that a document can reach.
pub(crate) fn check(grammar: &Grammar, locations: &[String]) -> Result<(), Vec<SchemaError>> {
    let top = grammar.elements.first().map_or_else(Loc::default, |e| Loc { doc: e.loc.doc, start: 0, end: 0 });
    let mut c = Checker {
        grammar,
        locations,
        errors: Vec::new(),
        at: top,
        seen: HashSet::new(),
        content_types: HashMap::new(),
        attributes: HashMap::new(),
        elements: HashMap::new(),
        text: HashMap::new(),
    };
    c.paths(grammar.start, AT_START);
    for number in reachable(grammar) {
        let Some(element) = grammar.elements.get(number as usize) else { continue };
        c.at = element.loc;
        c.paths(element.content, 0);
        if c.content_type(element.content).is_none() {
            c.fail("the content mixes a value (data, value or list) with elements, text or another value");
        }
        c.check_from(element.content);
    }
    if c.errors.is_empty() { Ok(()) } else { Err(c.errors) }
}

/// Fill in which attributes have an ID type: those whose element and attribute have single names, and whose every definition gives the
/// same type to the value directly (the compatibility condition of the DTD compatibility specification, §4).
pub(crate) fn finish_ids(grammar: &mut Grammar) {
    let mut found: HashMap<(Name, Name), Option<IdType>> = HashMap::new();
    for number in reachable(grammar) {
        let Some(element) = grammar.elements.get(number as usize) else { continue };
        let Some((ns, local)) = element.name.single() else { continue };
        let element_name: Name = (ns.to_owned(), local.to_owned());
        let mut stack = vec![element.content];
        let mut seen = HashSet::new();
        while let Some(p) = stack.pop() {
            if !seen.insert(p) {
                continue;
            }
            match grammar.store.node(p) {
                Node::Attribute(names, content) => {
                    let Some((ns, local)) = grammar.names.get(names as usize).and_then(NameClass::single) else { continue };
                    let id = match grammar.store.node(content) {
                        Node::Data(n, _) => grammar.datatypes.get(n as usize).and_then(|d| d.id_type()),
                        Node::Value(n) => grammar.values.get(n as usize).and_then(|v| v.datatype.id_type()),
                        _ => None,
                    };
                    let key = (element_name.clone(), (ns.to_owned(), local.to_owned()));
                    found
                        .entry(key)
                        .and_modify(|have| {
                            if *have != id {
                                *have = None
                            }
                        })
                        .or_insert(id);
                }
                node => stack.extend(children(&node)),
            }
        }
    }
    grammar.ids = found.into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
}
