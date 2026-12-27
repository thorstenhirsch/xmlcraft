//! What a schema allows at a place in a document: the elements that may come there, the attributes a start tag may have and the
//! values they and the text may be. It is what completion and the entry helpers offer.
//!
//! The answer is the validator's own: the document is walked as for validation up to the place, and the pattern left there says what
//! may follow. A mistake before the place is recovered from as validation recovers from it.

use std::collections::{HashMap, HashSet};

use xmlcraft_syntax::{SyntaxKind, SyntaxNode};

use crate::Schema;
use crate::datatype::{Context, IdType};
use crate::derive::Deriver;
use crate::expect;
use crate::simplify::{Grammar, Name};
use crate::store::{EMPTY, NOT_ALLOWED, Node, PatId};
use crate::validate::{Probe, ask};

/// The most elements, attributes and values of each kind in one answer.
pub const MAX_ALLOWED: usize = 1000;
/// The most element children after a place that a choice is checked against.
const MAX_FOLLOWING: usize = 200;

/// A place in a document.
#[derive(Clone, Copy, Debug)]
pub enum Spot<'a> {
    /// Where the root element is written.
    Root,
    /// In the start tag of this element.
    StartTag(&'a SyntaxNode),
    /// In the content of this element, at this byte offset of the document.
    Content(&'a SyntaxNode, usize),
}

/// An element that may come at a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedElement {
    /// The namespace; empty for none.
    pub namespace: String,
    pub local: String,
    /// The enclosing element cannot be complete without it.
    pub mandatory: bool,
    /// It holds nothing: neither elements nor text.
    pub empty: bool,
    /// Putting it here would leave what comes after the place with no room.
    pub blocked: bool,
    /// What comes after the place can follow it.
    pub leads_on: bool,
    /// The definition, for [`Schema::needs`].
    pub definition: usize,
}

/// An attribute that the start tag has or may have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedAttribute {
    /// The namespace; empty for none.
    pub namespace: String,
    pub local: String,
    pub required: bool,
    /// The start tag has it already.
    pub used: bool,
    /// The values it can be, where the schema lists them (or they are the IDs of the document).
    pub values: Vec<String>,
    /// The value is a list of such values.
    pub list: bool,
}

/// What a schema allows at a place. Elements and attributes of any name (a wildcard) are not listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    pub elements: Vec<AllowedElement>,
    pub attributes: Vec<AllowedAttribute>,
    /// The values the text of the element can be, where the schema lists them.
    pub values: Vec<String>,
    /// The shortest run of elements that would complete the content from the place (none when it is complete as far as it goes).
    pub to_finish: Vec<AllowedElement>,
}

/// What an element must have when it is written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// The attributes it cannot do without, as (namespace, local name, a value or nothing).
    pub attributes: Vec<(String, String, String)>,
    /// The elements it cannot do without, in the order they come.
    pub children: Vec<AllowedElement>,
    /// It holds neither elements nor text.
    pub empty: bool,
}

/// The attribute names a start tag has, as written.
fn written_attributes(element: &SyntaxNode) -> Vec<String> {
    let Some(start) = element.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return Vec::new() };
    start
        .children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|a| a.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name).map(|t| t.text().to_owned()))
        .collect()
}

/// The expanded name of the element `node` where `context` is in scope around it.
fn element_name(node: &SyntaxNode, context: &Context) -> Option<Name> {
    let start = node.children().find(|c| c.kind() == SyntaxKind::StartTag)?;
    let written = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?.text().to_owned();
    let mut context = context.clone();
    for attribute in start.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
        let Some(name) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { continue };
        let value = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue).map(|v| v.text().to_string()).unwrap_or_default();
        let value = xmlcraft_syntax::decode_references(value.get(1..value.len().saturating_sub(1)).unwrap_or_default());
        match name.text() {
            "xmlns" => context.default = value,
            other => {
                if let Some(prefix) = other.strip_prefix("xmlns:") {
                    context.prefixes.push((prefix.to_owned(), value));
                }
            }
        }
    }
    Some(expand(&written, true, &context))
}

fn expand(written: &str, default: bool, context: &Context) -> Name {
    use xmlcraft_datatypes::NamespaceContext;
    match written.split_once(':') {
        Some((prefix, local)) => match context.resolve(Some(prefix)) {
            Some(namespace) => (namespace, local.to_owned()),
            None => (String::new(), written.to_owned()),
        },
        None => (if default { context.default.clone() } else { String::new() }, written.to_owned()),
    }
}

/// The values a pattern lists for a text: its `value` patterns, `true` and `false` for a boolean, and the items of a list.
fn enumerated(grammar: &Grammar, deriver: &Deriver<'_>, pattern: PatId) -> (Vec<String>, bool) {
    let mut values: Vec<String> = Vec::new();
    let mut list = false;
    let mut seen = HashSet::new();
    let mut stack = vec![pattern];
    while let Some(p) = stack.pop() {
        if values.len() >= MAX_ALLOWED || !seen.insert(p) {
            continue;
        }
        let store = &deriver.store;
        match store.node(p) {
            Node::Value(n) => values.extend(grammar.values.get(n as usize).map(|v| v.text.clone())),
            Node::Data(n, _) if grammar.datatypes.get(n as usize).is_some_and(|d| d.is_boolean()) => {
                values.extend(["true".to_owned(), "false".to_owned()]);
            }
            // (The alternatives are read in their order, which a stack reverses.)
            Node::Choice(all) => stack.extend(all.iter().rev().copied()),
            Node::Group(a, b) => {
                if store.nullable(a) {
                    stack.push(b);
                }
                stack.push(a);
            }
            Node::Interleave(a, b) => stack.extend([b, a]),
            Node::OneOrMore(inner) | Node::After(inner, _) => stack.push(inner),
            Node::List(inner) => {
                list = true;
                stack.push(inner);
            }
            _ => {}
        }
    }
    let mut unique = HashSet::new();
    values.retain(|v| unique.insert(v.clone()));
    (values, list)
}

/// Whether content matching `pattern` holds neither elements nor text.
fn holds_nothing(deriver: &Deriver<'_>, pattern: PatId, seen: &mut HashSet<PatId>) -> bool {
    if !seen.insert(pattern) {
        return true;
    }
    match deriver.store.node(pattern) {
        Node::Empty | Node::NotAllowed | Node::Attribute(..) => true,
        Node::Choice(all) => all.iter().all(|p| holds_nothing(deriver, *p, seen)),
        Node::Group(a, b) | Node::Interleave(a, b) => holds_nothing(deriver, a, seen) && holds_nothing(deriver, b, seen),
        Node::OneOrMore(inner) => holds_nothing(deriver, inner, seen),
        _ => false,
    }
}

/// The names every way of matching `pattern` takes. Recursion as deep as the pattern is (bounded).
fn required_names(grammar: &Grammar, deriver: &Deriver<'_>, pattern: PatId, memo: &mut HashMap<PatId, HashSet<Name>>) -> HashSet<Name> {
    if let Some(found) = memo.get(&pattern) {
        return found.clone();
    }
    let out = match deriver.store.node(pattern) {
        Node::Element(n) => grammar
            .elements
            .get(n as usize)
            .and_then(|e| e.name.single())
            .map(|(ns, local)| HashSet::from([(ns.to_owned(), local.to_owned())]))
            .unwrap_or_default(),
        Node::Group(a, b) | Node::Interleave(a, b) => {
            let mut all = required_names(grammar, deriver, a, memo);
            all.extend(required_names(grammar, deriver, b, memo));
            all
        }
        Node::OneOrMore(inner) | Node::After(inner, _) => required_names(grammar, deriver, inner, memo),
        Node::Choice(alternatives) => {
            let mut all: Option<HashSet<Name>> = None;
            for p in alternatives.iter() {
                let these = required_names(grammar, deriver, *p, memo);
                all = Some(match all {
                    None => these,
                    Some(have) => have.intersection(&these).cloned().collect(),
                });
            }
            all.unwrap_or_default()
        }
        _ => HashSet::new(),
    };
    memo.insert(pattern, out.clone());
    out
}

/// The definitions of the shortest way to satisfy `pattern`, in their order.
fn shortest(deriver: &Deriver<'_>, pattern: PatId, memo: &mut HashMap<PatId, Vec<u32>>) -> Vec<u32> {
    if deriver.store.nullable(pattern) {
        return Vec::new();
    }
    if let Some(found) = memo.get(&pattern) {
        return found.clone();
    }
    let out = match deriver.store.node(pattern) {
        Node::Element(n) => vec![n],
        Node::Group(a, b) | Node::Interleave(a, b) => {
            let mut all = shortest(deriver, a, memo);
            all.extend(shortest(deriver, b, memo));
            all.truncate(MAX_ALLOWED);
            all
        }
        Node::OneOrMore(inner) | Node::After(inner, _) => shortest(deriver, inner, memo),
        Node::Choice(alternatives) => alternatives.iter().map(|p| shortest(deriver, *p, memo)).min_by_key(Vec::len).unwrap_or_default(),
        _ => Vec::new(),
    };
    memo.insert(pattern, out.clone());
    out
}

fn element_of(grammar: &Grammar, deriver: &Deriver<'_>, definition: u32) -> Option<AllowedElement> {
    let element = grammar.elements.get(definition as usize)?;
    let (namespace, local) = element.name.single()?;
    Some(AllowedElement {
        namespace: namespace.to_owned(),
        local: local.to_owned(),
        mandatory: false,
        empty: holds_nothing(deriver, element.content, &mut HashSet::new()),
        blocked: false,
        leads_on: false,
        definition: definition as usize,
    })
}

/// The pattern after the element `name` was taken whole.
fn past(deriver: &mut Deriver<'_>, pattern: PatId, name: &Name) -> PatId {
    let number = deriver.name_number(name);
    let open = deriver.start_tag_open(pattern, name, number);
    deriver.assume_ended(open)
}

fn reads(deriver: &mut Deriver<'_>, mut pattern: PatId, following: &[Name]) -> bool {
    following.iter().all(|name| {
        pattern = past(deriver, pattern, name);
        pattern != NOT_ALLOWED
    })
}

/// The elements that `pattern` may take next, each name once.
fn elements(grammar: &Grammar, deriver: &mut Deriver<'_>, pattern: PatId, following: &[Name]) -> Vec<AllowedElement> {
    let next = expect::next(grammar, &deriver.store, pattern);
    let required = required_names(grammar, deriver, pattern, &mut HashMap::new());
    let room_needed = !following.is_empty() && reads(deriver, pattern, following);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for definition in next.definitions {
        if out.len() >= MAX_ALLOWED {
            break;
        }
        let Some(mut element) = element_of(grammar, deriver, definition) else { continue };
        let name = (element.namespace.clone(), element.local.clone());
        if !seen.insert(name.clone()) {
            continue;
        }
        if !following.is_empty() {
            let after = past(deriver, pattern, &name);
            element.leads_on = after != NOT_ALLOWED && reads(deriver, after, following);
            element.blocked = room_needed && !element.leads_on;
        }
        element.mandatory = !element.blocked && required.contains(&name);
        out.push(element);
    }
    out
}

impl Schema {
    /// What the schema allows at `spot` of the document whose syntax tree is `root`. `None` when the place cannot be judged: its
    /// element (or one around it) is not one the schema has.
    pub fn at(&self, root: &SyntaxNode, spot: Spot<'_>) -> Option<Allowed> {
        let grammar = &self.grammar;
        let (target, offset) = match spot {
            Spot::Root => {
                let mut deriver = Deriver::new(grammar);
                return Some(Allowed { elements: elements(grammar, &mut deriver, grammar.start, &[]), ..Allowed::default() });
            }
            Spot::StartTag(element) => (element, None),
            Spot::Content(element, offset) => (element, Some(offset)),
        };
        // (Only an ID reference needs what comes after the place.)
        let all_ids = offset.is_none() && grammar.ids.values().any(|kind| matches!(kind, IdType::IdRef | IdType::IdRefs));
        let probe = Probe { target: target.clone(), offset, all_ids, found: None, ids: Vec::new() };
        let (mut deriver, probe) = ask(grammar, root, probe);
        let probe = probe?;
        let found = probe.found?;
        if deriver.gave_up() {
            return None;
        }
        let mut out = Allowed::default();
        if let Some(offset) = offset {
            let following: Vec<Name> = target
                .children()
                .filter(|c| c.kind() == SyntaxKind::Element && usize::from(c.text_range().start()) >= offset)
                .take(MAX_FOLLOWING)
                .filter_map(|c| element_name(&c, &found.context))
                .collect();
            out.elements = elements(grammar, &mut deriver, found.pattern, &following);
            out.to_finish =
                shortest(&deriver, found.pattern, &mut HashMap::new()).into_iter().filter_map(|n| element_of(grammar, &deriver, n)).collect();
            if !target.children().any(|c| c.kind() == SyntaxKind::Element) {
                out.values = enumerated(grammar, &deriver, found.pattern).0;
            }
            return Some(out);
        }
        let name = element_name(target, &found.context)?;
        let used: HashSet<Name> = written_attributes(target)
            .iter()
            .filter(|written| *written != "xmlns" && !written.starts_with("xmlns:"))
            .map(|written| expand(written, false, &found.context))
            .collect();
        let allowed: HashSet<u32> = expect::allowed_attributes(&deriver.store, found.after_attributes).into_iter().collect();
        let allowed: HashSet<Name> =
            allowed.iter().filter_map(|n| grammar.names.get(*n as usize)?.single().map(|(ns, local)| (ns.to_owned(), local.to_owned()))).collect();
        let required: HashSet<u32> = expect::required_attributes(&deriver.store, found.pattern).into_iter().collect();
        let mut seen = HashSet::new();
        for number in expect::allowed_attributes(&deriver.store, found.pattern) {
            if out.attributes.len() >= MAX_ALLOWED {
                break;
            }
            let Some((ns, local)) = grammar.names.get(number as usize).and_then(|c| c.single()) else { continue };
            let attribute = (ns.to_owned(), local.to_owned());
            if !seen.insert(attribute.clone()) || !(used.contains(&attribute) || allowed.contains(&attribute)) {
                continue;
            }
            let name_number = deriver.name_number(&attribute);
            let contents = deriver.attribute_contents(found.pattern, &attribute, name_number);
            let mut values: Vec<String> = Vec::new();
            let mut list = false;
            for content in contents.iter() {
                let (more, is_list) = enumerated(grammar, &deriver, *content);
                values.extend(more);
                list |= is_list;
            }
            if let Some(kind @ (IdType::IdRef | IdType::IdRefs)) = grammar.ids.get(&(name.clone(), attribute.clone())) {
                values = probe.ids.iter().take(MAX_ALLOWED).cloned().collect();
                list = *kind == IdType::IdRefs;
            }
            let mut once = HashSet::new();
            values.retain(|v| once.insert(v.clone()));
            out.attributes.push(AllowedAttribute {
                required: required.contains(&number),
                used: used.contains(&attribute),
                namespace: attribute.0,
                local: attribute.1,
                values,
                list,
            });
        }
        Some(out)
    }

    /// What an element of the definition [`AllowedElement::definition`] must have when it is written.
    pub fn needs(&self, definition: usize) -> Needs {
        let grammar = &self.grammar;
        let Some(element) = grammar.elements.get(definition) else { return Needs::default() };
        let mut deriver = Deriver::new(grammar);
        let content = element.content;
        let attributes = expect::required_attributes(&deriver.store, content)
            .into_iter()
            .filter_map(|number| {
                let (ns, local) = grammar.names.get(number as usize)?.single()?;
                let attribute = (ns.to_owned(), local.to_owned());
                let name_number = deriver.name_number(&attribute);
                let contents = deriver.attribute_contents(content, &attribute, name_number);
                let value = contents.iter().find_map(|c| enumerated(grammar, &deriver, *c).0.into_iter().next()).unwrap_or_default();
                Some((attribute.0, attribute.1, value))
            })
            .take(MAX_ALLOWED)
            .collect();
        let children = shortest(&deriver, content, &mut HashMap::new()).into_iter().filter_map(|n| element_of(grammar, &deriver, n)).collect();
        let empty = content == EMPTY || holds_nothing(&deriver, content, &mut HashSet::new());
        Needs { attributes, children, empty }
    }
}
