//! What a pattern could take next, for the messages: the elements, attributes and values it expects.

use std::collections::HashSet;

use crate::name::NameClass;
use crate::simplify::Grammar;
use crate::store::{Node, PatId, Store};

/// No more names than this are listed in one message.
const MAX_LISTED: usize = 8;

/// What may come next in an element's content.
#[derive(Default)]
pub(crate) struct Next<'g> {
    pub elements: Vec<&'g NameClass>,
    /// The numbers of the element definitions, as `elements` lists their names.
    pub definitions: Vec<u32>,
    pub text: bool,
    /// The element may end here.
    pub end: bool,
    /// Descriptions of the values that may be written here.
    pub values: Vec<String>,
}

struct Walk<'g, 's> {
    grammar: &'g Grammar,
    store: &'s Store,
    seen: HashSet<PatId>,
}

impl<'g> Walk<'g, '_> {
    fn next(&mut self, p: PatId, out: &mut Next<'g>) {
        if !self.seen.insert(p) {
            return;
        }
        match self.store.node(p) {
            Node::Element(n) => {
                if let Some(element) = self.grammar.elements.get(n as usize) {
                    out.elements.push(&element.name);
                    out.definitions.push(n);
                }
            }
            Node::Choice(all) => all.iter().for_each(|p| self.next(*p, out)),
            Node::Group(a, b) => {
                self.next(a, out);
                if self.store.nullable(a) {
                    self.next(b, out);
                }
            }
            Node::Interleave(a, b) => {
                self.next(a, out);
                self.next(b, out);
            }
            Node::OneOrMore(inner) => self.next(inner, out),
            Node::After(a, _) => {
                self.next(a, out);
                out.end |= self.store.nullable(a);
            }
            Node::Text => out.text = true,
            Node::Value(n) => out.values.extend(self.grammar.values.get(n as usize).map(|v| format!("'{}'", short(&v.text)))),
            Node::Data(n, _) => out.values.extend(self.grammar.datatypes.get(n as usize).map(|d| d.label.clone())),
            Node::List(inner) => {
                let mut items = Next::default();
                let mut walk = Walk { grammar: self.grammar, store: self.store, seen: HashSet::new() };
                walk.next(inner, &mut items);
                out.values.push(if items.values.is_empty() { "a list".to_owned() } else { format!("a list of {}", listed(&items.values)) });
            }
            Node::Empty | Node::NotAllowed | Node::Attribute(..) => {}
        }
    }
}

pub(crate) fn next<'g>(grammar: &'g Grammar, store: &Store, p: PatId) -> Next<'g> {
    let mut out = Next::default();
    Walk { grammar, store, seen: HashSet::new() }.next(p, &mut out);
    out
}

/// The name classes (by number) of the attributes that `p` may still take.
pub(crate) fn allowed_attributes(store: &Store, p: PatId) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![p];
    let mut seen = HashSet::new();
    while let Some(p) = stack.pop() {
        if !seen.insert(p) {
            continue;
        }
        match store.node(p) {
            Node::Attribute(n, _) => out.push(n),
            Node::Choice(all) => stack.extend(all.iter().copied()),
            Node::Group(a, b) | Node::Interleave(a, b) => stack.extend([a, b]),
            Node::OneOrMore(inner) => stack.push(inner),
            Node::After(a, _) => stack.push(a),
            _ => {}
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The attributes `p` cannot do without: those every way of matching it takes. Recursion as deep as the pattern is (bounded).
pub(crate) fn required_attributes(store: &Store, p: PatId) -> Vec<u32> {
    let mut memo = std::collections::HashMap::new();
    required(store, p, &mut memo)
}

fn required(store: &Store, p: PatId, memo: &mut std::collections::HashMap<PatId, Vec<u32>>) -> Vec<u32> {
    if let Some(found) = memo.get(&p) {
        return found.clone();
    }
    let out = match store.node(p) {
        Node::Attribute(n, _) => vec![n],
        Node::Group(a, b) | Node::Interleave(a, b) => {
            let mut all = required(store, a, memo);
            all.extend(required(store, b, memo));
            all.sort_unstable();
            all.dedup();
            all
        }
        Node::OneOrMore(inner) => required(store, inner, memo),
        Node::After(a, _) => required(store, a, memo),
        Node::Choice(alternatives) => {
            let mut all: Option<Vec<u32>> = None;
            for p in alternatives.iter() {
                let these = required(store, *p, memo);
                all = Some(match all {
                    None => these,
                    Some(have) => have.into_iter().filter(|n| these.contains(n)).collect(),
                });
            }
            all.unwrap_or_default()
        }
        _ => Vec::new(),
    };
    memo.insert(p, out.clone());
    out
}

/// A value shortened for a message.
pub(crate) fn short(text: &str) -> String {
    const MAX: usize = 60;
    let mut out: String = text.chars().take(MAX).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.chars().nth(MAX).is_some() {
        out.push('…');
    }
    out
}

/// `a`, `a or b`, `a, b or c`; more than a few are cut off.
pub(crate) fn listed(items: &[String]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for item in items {
        if !unique.contains(&item.as_str()) {
            unique.push(item);
        }
        if unique.len() > MAX_LISTED {
            break;
        }
    }
    if unique.len() > MAX_LISTED {
        unique.truncate(MAX_LISTED);
        return format!("{} or another", unique.join(", "));
    }
    match unique.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    }
}

/// The names of a name class, as elements (`<a>`) or attributes (`'a'`). `namespace` is that of the name the message is about: a
/// name in another namespace says which.
pub(crate) fn names(class: &NameClass, element: bool, namespace: &str, out: &mut Vec<String>) {
    let show = |ns: &str, local: &str| {
        let name = if element { format!("<{local}>") } else { format!("'{local}'") };
        match ns {
            ns if ns == namespace => name,
            "" => format!("{name} (in no namespace)"),
            ns => format!("{name} (namespace {})", short(ns)),
        }
    };
    match class {
        NameClass::Name { ns, local } => out.push(show(ns, local)),
        NameClass::Choice(all) => all.iter().for_each(|c| names(c, element, namespace, out)),
        NameClass::NsName { ns, .. } => {
            let what = if element { "an element" } else { "an attribute" };
            out.push(format!("{what} of the namespace '{}'", short(ns)));
        }
        NameClass::AnyName { .. } => out.push(if element { "any element" } else { "any attribute" }.to_owned()),
    }
}

/// The names of several name classes.
pub(crate) fn all_names<'a>(classes: impl IntoIterator<Item = &'a NameClass>, element: bool, namespace: &str) -> Vec<String> {
    let mut out = Vec::new();
    for class in classes {
        names(class, element, namespace, &mut out);
        if out.len() > MAX_LISTED * 2 {
            break;
        }
    }
    out
}
