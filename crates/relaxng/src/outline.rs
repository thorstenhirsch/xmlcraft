//! A schema in its simple form (§5), written out, so that two schemas can be compared: the same patterns give the same text,
//! whatever syntax they were written in and whatever their definitions were called.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::simplify::Grammar;
use crate::store::{Node, PatId};

/// Writing stops here: a pattern that is shared is written each time it is used.
const MAX_TEXT: usize = 4 * 1024 * 1024;

struct Writer<'g> {
    grammar: &'g Grammar,
    /// Element definitions, numbered in the order they are reached.
    numbers: HashMap<u32, usize>,
    queue: Vec<u32>,
    out: String,
}

impl Writer<'_> {
    fn pattern(&mut self, p: PatId) {
        if self.out.len() > MAX_TEXT {
            return;
        }
        match self.grammar.store.node(p) {
            Node::Empty => self.out.push_str("empty"),
            Node::NotAllowed => self.out.push_str("notAllowed"),
            Node::Text => self.out.push_str("text"),
            Node::Choice(all) => {
                self.out.push_str("choice(");
                for q in all.iter() {
                    self.pattern(*q);
                    self.out.push(' ');
                }
                self.out.push(')');
            }
            Node::Interleave(a, b) => self.two("interleave", a, b),
            Node::Group(a, b) => self.two("group", a, b),
            Node::After(a, b) => self.two("after", a, b),
            Node::OneOrMore(q) => self.one("oneOrMore", q),
            Node::List(q) => self.one("list", q),
            Node::Data(datatype, except) => {
                let label = self.grammar.datatypes.get(datatype as usize).map_or("", |d| d.label.as_str());
                let _ = write!(self.out, "data({label}");
                if let Some(q) = except {
                    self.out.push_str(" - ");
                    self.pattern(q);
                }
                self.out.push(')');
            }
            Node::Value(value) => {
                if let Some(v) = self.grammar.values.get(value as usize) {
                    let _ = write!(self.out, "value({} {:?})", v.datatype.label, v.text);
                }
            }
            Node::Attribute(names, q) => {
                let _ = write!(self.out, "attribute({:?} ", self.grammar.names.get(names as usize));
                self.pattern(q);
                self.out.push(')');
            }
            Node::Element(element) => {
                let next = self.numbers.len() + 1;
                let number = *self.numbers.entry(element).or_insert_with(|| {
                    self.queue.push(element);
                    next
                });
                let _ = write!(self.out, "#{number}");
            }
        }
    }

    fn one(&mut self, name: &str, p: PatId) {
        self.out.push_str(name);
        self.out.push('(');
        self.pattern(p);
        self.out.push(')');
    }

    fn two(&mut self, name: &str, a: PatId, b: PatId) {
        self.out.push_str(name);
        self.out.push('(');
        self.pattern(a);
        self.out.push(' ');
        self.pattern(b);
        self.out.push(')');
    }
}

pub(crate) fn simple_form(grammar: &Grammar) -> String {
    let mut writer = Writer { grammar, numbers: HashMap::new(), queue: Vec::new(), out: String::from("start = ") };
    writer.pattern(grammar.start);
    let mut at = 0;
    while let Some(element) = writer.queue.get(at).copied() {
        at += 1;
        if writer.out.len() > MAX_TEXT {
            writer.out.push_str(" …");
            break;
        }
        let Some(definition) = grammar.elements.get(element as usize) else { continue };
        let _ = write!(writer.out, "\n#{at} = element {:?} ", definition.name);
        writer.pattern(definition.content);
    }
    writer.out
}
