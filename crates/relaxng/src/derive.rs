//! James Clark's derivative algorithm for RELAX NG validation: what is left of a pattern after each thing a document holds.

use std::collections::HashMap;

use xmlcraft_datatypes::NamespaceContext;

use crate::datatype::tokens;
use crate::simplify::{Grammar, Name};
use crate::store::{EMPTY, NOT_ALLOWED, Node, PatId, Store, TEXT};

/// The work one validation may do; past it the document is not checked further.
pub(crate) const MAX_WORK: u64 = 100_000_000;
const MAX_MEMO: usize = 500_000;

/// What wraps the continuation of an `After` pattern.
#[derive(Clone, Copy)]
enum Wrap {
    ThenGroup(PatId),
    InterleaveWith(PatId),
    ThenAfter(PatId),
}

pub(crate) struct Deriver<'g> {
    pub grammar: &'g Grammar,
    pub store: Store,
    open: HashMap<(PatId, u32), PatId>,
    close: HashMap<PatId, PatId>,
    end: HashMap<PatId, PatId>,
    text: HashMap<PatId, PatId>,
    optional: HashMap<PatId, PatId>,
    /// The patterns of the values of the attributes of a name that a pattern takes, by (pattern, name).
    contents: HashMap<(PatId, u32), std::rc::Rc<[PatId]>>,
    /// The derivative for an attribute, by (pattern, name, which of the value patterns the value matches).
    attributes: HashMap<(PatId, u32, u64), PatId>,
    names: HashMap<Name, u32>,
    work: u64,
    pub exhausted: bool,
}

fn remember<K: std::hash::Hash + Eq>(memo: &mut HashMap<K, PatId>, key: K, value: PatId) -> PatId {
    if memo.len() >= MAX_MEMO {
        memo.clear();
    }
    memo.insert(key, value);
    value
}

impl<'g> Deriver<'g> {
    pub(crate) fn new(grammar: &'g Grammar) -> Self {
        Self {
            grammar,
            store: grammar.store.clone(),
            open: HashMap::new(),
            close: HashMap::new(),
            end: HashMap::new(),
            text: HashMap::new(),
            optional: HashMap::new(),
            contents: HashMap::new(),
            attributes: HashMap::new(),
            names: HashMap::new(),
            work: 0,
            exhausted: false,
        }
    }

    /// Whether the work or the patterns ran out: the results are then not to be trusted.
    pub(crate) fn gave_up(&self) -> bool {
        self.exhausted || self.store.full
    }

    fn step(&mut self) -> bool {
        self.work += 1;
        if self.work > MAX_WORK {
            self.exhausted = true;
        }
        !self.gave_up()
    }

    pub(crate) fn name_number(&mut self, name: &Name) -> u32 {
        if let Some(n) = self.names.get(name) {
            return *n;
        }
        let n = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
        self.names.insert(name.clone(), n);
        n
    }

    /// The start of an element named `name`.
    pub(crate) fn start_tag_open(&mut self, p: PatId, name: &Name, number: u32) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        if let Some(found) = self.open.get(&(p, number)) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::Element(n) => match self.grammar.elements.get(n as usize) {
                Some(e) if e.name.contains(&name.0, &name.1) => self.store.after(e.content, EMPTY),
                _ => NOT_ALLOWED,
            },
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.start_tag_open(*p, name, number)).collect();
                self.store.choice_of(parts)
            }
            Node::Interleave(a, b) => {
                let left = self.start_tag_open(a, name, number);
                let left = self.apply_after(left, Wrap::InterleaveWith(b));
                let right = self.start_tag_open(b, name, number);
                let right = self.apply_after(right, Wrap::InterleaveWith(a));
                self.store.choice(left, right)
            }
            Node::OneOrMore(inner) => {
                let again = self.store.optional(p);
                let first = self.start_tag_open(inner, name, number);
                self.apply_after(first, Wrap::ThenGroup(again))
            }
            Node::Group(a, b) => {
                let first = self.start_tag_open(a, name, number);
                let first = self.apply_after(first, Wrap::ThenGroup(b));
                if self.store.nullable(a) {
                    let second = self.start_tag_open(b, name, number);
                    self.store.choice(first, second)
                } else {
                    first
                }
            }
            Node::After(a, b) => {
                let first = self.start_tag_open(a, name, number);
                self.apply_after(first, Wrap::ThenAfter(b))
            }
            _ => NOT_ALLOWED,
        };
        if self.gave_up() {
            return NOT_ALLOWED;
        }
        remember(&mut self.open, (p, number), out)
    }

    fn apply_after(&mut self, p: PatId, wrap: Wrap) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        match self.store.node(p) {
            Node::After(a, b) => {
                let rest = match wrap {
                    Wrap::ThenGroup(q) => self.store.group(b, q),
                    Wrap::InterleaveWith(q) => self.store.interleave(b, q),
                    Wrap::ThenAfter(q) => self.store.after(b, q),
                };
                self.store.after(a, rest)
            }
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.apply_after(*p, wrap)).collect();
                self.store.choice_of(parts)
            }
            _ => NOT_ALLOWED,
        }
    }

    /// The patterns of the values of the attributes named `name` that `p` may take.
    pub(crate) fn attribute_contents(&mut self, p: PatId, name: &Name, number: u32) -> std::rc::Rc<[PatId]> {
        if let Some(found) = self.contents.get(&(p, number)) {
            return found.clone();
        }
        let mut out = Vec::new();
        let mut stack = vec![p];
        let mut seen = std::collections::HashSet::new();
        while let Some(p) = stack.pop() {
            if !self.step() || !seen.insert(p) {
                continue;
            }
            match self.store.node(p) {
                Node::Attribute(n, content) => {
                    if self.grammar.names.get(n as usize).is_some_and(|c| c.contains(&name.0, &name.1)) {
                        out.push(content);
                    }
                }
                Node::Choice(all) => stack.extend(all.iter().copied()),
                Node::Group(a, b) | Node::Interleave(a, b) => stack.extend([a, b]),
                Node::OneOrMore(inner) => stack.push(inner),
                Node::After(a, _) => stack.push(a),
                _ => {}
            }
        }
        out.sort_unstable();
        out.dedup();
        let out: std::rc::Rc<[PatId]> = out.into();
        if self.contents.len() >= MAX_MEMO {
            self.contents.clear();
        }
        self.contents.insert((p, number), out.clone());
        out
    }

    /// An attribute named `name` with the value `value` (`None`: not known, so any value pattern takes it). With `any_value`, the
    /// value is not looked at: used to go on after a value that is wrong.
    pub(crate) fn attribute(&mut self, p: PatId, name: &Name, value: Option<&str>, context: &dyn NamespaceContext, any_value: bool) -> PatId {
        let number = self.name_number(name);
        let contents = self.attribute_contents(p, name, number);
        if contents.is_empty() {
            return NOT_ALLOWED;
        }
        let matching: Vec<PatId> = contents.iter().copied().filter(|c| any_value || self.value_matches(*c, value, context)).collect();
        // Which of the value patterns matched is all that the value decides, so the same choice of them is the same derivative.
        let key = (contents.len() <= 64).then(|| {
            let bits = contents.iter().enumerate().fold(0u64, |bits, (i, c)| if matching.contains(c) { bits | (1 << i) } else { bits });
            (p, number, bits)
        });
        if let Some(found) = key.and_then(|k| self.attributes.get(&k)) {
            return *found;
        }
        let mut memo = HashMap::new();
        let out = self.after_attribute(p, name, &matching, &mut memo);
        match key {
            Some(key) if !self.gave_up() => remember(&mut self.attributes, key, out),
            _ => out,
        }
    }

    fn after_attribute(&mut self, p: PatId, name: &Name, matching: &[PatId], memo: &mut HashMap<PatId, PatId>) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        if let Some(found) = memo.get(&p) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::After(a, b) => {
                let a = self.after_attribute(a, name, matching, memo);
                self.store.after(a, b)
            }
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.after_attribute(*p, name, matching, memo)).collect();
                self.store.choice_of(parts)
            }
            Node::Group(a, b) => {
                let left = self.after_attribute(a, name, matching, memo);
                let left = self.store.group(left, b);
                let right = self.after_attribute(b, name, matching, memo);
                let right = self.store.group(a, right);
                self.store.choice(left, right)
            }
            Node::Interleave(a, b) => {
                let left = self.after_attribute(a, name, matching, memo);
                let left = self.store.interleave(left, b);
                let right = self.after_attribute(b, name, matching, memo);
                let right = self.store.interleave(a, right);
                self.store.choice(left, right)
            }
            Node::OneOrMore(inner) => {
                let first = self.after_attribute(inner, name, matching, memo);
                let again = self.store.optional(p);
                self.store.group(first, again)
            }
            Node::Attribute(names, content) => {
                let named = self.grammar.names.get(names as usize).is_some_and(|n| n.contains(&name.0, &name.1));
                if named && matching.contains(&content) { EMPTY } else { NOT_ALLOWED }
            }
            _ => NOT_ALLOWED,
        };
        memo.insert(p, out);
        out
    }

    /// Whether the value of an attribute matches the pattern of its value.
    pub(crate) fn value_matches(&mut self, p: PatId, value: Option<&str>, context: &dyn NamespaceContext) -> bool {
        if self.store.nullable(p) && value.is_none_or(is_blank) {
            return true;
        }
        let after = self.text(p, value, context);
        self.store.nullable(after)
    }

    /// The end of a start tag: what was still required of attributes is not allowed any more. With `ignore`, the missing attributes
    /// are taken as given.
    pub(crate) fn start_tag_close(&mut self, p: PatId, ignore: bool) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        if !ignore && let Some(found) = self.close.get(&p) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::After(a, b) => {
                let a = self.start_tag_close(a, ignore);
                self.store.after(a, b)
            }
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.start_tag_close(*p, ignore)).collect();
                self.store.choice_of(parts)
            }
            Node::Group(a, b) => {
                let (a, b) = (self.start_tag_close(a, ignore), self.start_tag_close(b, ignore));
                self.store.group(a, b)
            }
            Node::Interleave(a, b) => {
                let (a, b) = (self.start_tag_close(a, ignore), self.start_tag_close(b, ignore));
                self.store.interleave(a, b)
            }
            Node::OneOrMore(inner) => {
                let inner = self.start_tag_close(inner, ignore);
                self.store.one_or_more(inner)
            }
            Node::Attribute(..) => {
                if ignore {
                    EMPTY
                } else {
                    NOT_ALLOWED
                }
            }
            _ => p,
        };
        if ignore || self.gave_up() {
            return out;
        }
        remember(&mut self.close, p, out)
    }

    /// The text `text` (`None`: text that is not known, which any pattern that takes text takes).
    pub(crate) fn text(&mut self, p: PatId, text: Option<&str>, context: &dyn NamespaceContext) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        // A pattern with no `data`, `value` or `list` to match does not depend on what the text is.
        let independent = !self.store.reads_text(p);
        if independent && let Some(found) = self.text.get(&p) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.text(*p, text, context)).collect();
                self.store.choice_of(parts)
            }
            Node::Interleave(a, b) => {
                let left = self.text(a, text, context);
                let left = self.store.interleave(left, b);
                let right = self.text(b, text, context);
                let right = self.store.interleave(a, right);
                self.store.choice(left, right)
            }
            Node::Group(a, b) => {
                let first = self.text(a, text, context);
                let first = self.store.group(first, b);
                if self.store.nullable(a) {
                    let second = self.text(b, text, context);
                    self.store.choice(first, second)
                } else {
                    first
                }
            }
            Node::After(a, b) => {
                let a = self.text(a, text, context);
                self.store.after(a, b)
            }
            Node::OneOrMore(inner) => {
                let first = self.text(inner, text, context);
                let again = self.store.optional(p);
                self.store.group(first, again)
            }
            Node::Text => TEXT,
            Node::Value(number) => {
                let matches = match (self.grammar.values.get(number as usize), text) {
                    (Some(v), Some(text)) => v.datatype.equals(&v.literal, text, context),
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                if matches { EMPTY } else { NOT_ALLOWED }
            }
            Node::Data(number, except) => {
                let allowed = match (self.grammar.datatypes.get(number as usize), text) {
                    (Some(d), Some(text)) => d.allows(text, context).is_ok(),
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                let excluded = match except {
                    Some(except) if allowed && text.is_some() => {
                        let after = self.text(except, text, context);
                        self.store.nullable(after)
                    }
                    _ => false,
                };
                if allowed && !excluded { EMPTY } else { NOT_ALLOWED }
            }
            Node::List(inner) => {
                let ok = match text {
                    Some(text) => {
                        let mut at = inner;
                        for token in tokens(text) {
                            at = self.text(at, Some(token), context);
                            if at == NOT_ALLOWED {
                                break;
                            }
                        }
                        self.store.nullable(at)
                    }
                    None => true,
                };
                if ok { EMPTY } else { NOT_ALLOWED }
            }
            _ => NOT_ALLOWED,
        };
        if independent && !self.gave_up() {
            return remember(&mut self.text, p, out);
        }
        out
    }

    /// The end tag of the element: what follows it, if nothing more was required inside.
    pub(crate) fn end_tag(&mut self, p: PatId) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        if let Some(found) = self.end.get(&p) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.end_tag(*p)).collect();
                self.store.choice_of(parts)
            }
            Node::After(a, b) => {
                if self.store.nullable(a) {
                    b
                } else {
                    NOT_ALLOWED
                }
            }
            _ => NOT_ALLOWED,
        };
        if self.gave_up() {
            return NOT_ALLOWED;
        }
        remember(&mut self.end, p, out)
    }

    /// `p` with everything that comes before something made optional: what a document that left something out could still be.
    pub(crate) fn optional_form(&mut self, p: PatId) -> PatId {
        if !self.step() {
            return NOT_ALLOWED;
        }
        if let Some(found) = self.optional.get(&p) {
            return *found;
        }
        let out = match self.store.node(p) {
            Node::Group(a, b) => {
                let a = self.optional_form(a);
                let a = self.store.optional(a);
                let b = self.optional_form(b);
                self.store.group(a, b)
            }
            Node::Interleave(a, b) => {
                let (a, b) = (self.optional_form(a), self.optional_form(b));
                self.store.interleave(a, b)
            }
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.optional_form(*p)).collect();
                self.store.choice_of(parts)
            }
            Node::OneOrMore(inner) => {
                let inner = self.optional_form(inner);
                self.store.one_or_more(inner)
            }
            Node::After(a, b) => {
                let a = self.optional_form(a);
                self.store.after(a, b)
            }
            _ => p,
        };
        if self.gave_up() {
            return NOT_ALLOWED;
        }
        remember(&mut self.optional, p, out)
    }

    /// The content of the element is taken as complete: the alternatives of what follows it (to go on after a problem).
    pub(crate) fn assume_ended(&mut self, p: PatId) -> PatId {
        match self.store.node(p) {
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.assume_ended(*p)).collect();
                self.store.choice_of(parts)
            }
            Node::After(_, b) => b,
            _ => NOT_ALLOWED,
        }
    }

    /// The content of the element is taken to have matched: `After(x, y)` becomes `After(empty, y)` (to go on after a wrong value).
    pub(crate) fn assume_matched(&mut self, p: PatId) -> PatId {
        match self.store.node(p) {
            Node::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.assume_matched(*p)).collect();
                self.store.choice_of(parts)
            }
            Node::After(_, b) => self.store.after(EMPTY, b),
            _ => p,
        }
    }
}

pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(xmlcraft_syntax::is_xml_space)
}
