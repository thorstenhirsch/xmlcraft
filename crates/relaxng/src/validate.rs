//! Validating a parsed document: the syntax tree is walked, the derivative of the schema's pattern is taken for each thing in it, and
//! where nothing is left the problem is said (with what would have been allowed) and the walk goes on.

use std::collections::HashSet;
use std::ops::Range;

use rowan::NodeOrToken;
use rowan::api::SyntaxElementChildren;
use xmlcraft_datatypes::{NamespaceContext, collapse};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, XmlLanguage};

use crate::datatype::{Context, IdType, tokens};
use crate::derive::{Deriver, is_blank};
use crate::entities::{Entities, normalize_line_ends};
use crate::expect::{self, listed, short};
use crate::simplify::{Grammar, Name};
use crate::store::{NOT_ALLOWED, Node, PatId};
use crate::{Problem, ProblemKind};

/// No more problems than this are listed for one document.
pub const MAX_PROBLEMS: usize = 1000;
/// No more IDs than this are offered.
const MAX_IDS: usize = 5000;
/// The text of one element is not checked when longer than this (it is not held in memory again).
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

/// Text collected between two elements: comments and the like do not split it.
#[derive(Default)]
struct Pending {
    text: String,
    range: Option<Range<usize>>,
    /// Some of it is not known (a reference to an entity whose text is not here).
    unknown: bool,
}

impl Pending {
    fn add(&mut self, text: &str, range: Range<usize>) {
        if self.text.len().saturating_add(text.len()) > MAX_TEXT_BYTES {
            self.unknown = true;
        } else {
            self.text.push_str(text);
        }
        self.cover(range);
    }

    fn cover(&mut self, range: Range<usize>) {
        match &mut self.range {
            Some(all) => all.end = range.end,
            None => self.range = Some(range),
        }
    }
}

struct Level {
    children: SyntaxElementChildren<XmlLanguage>,
    name: Name,
    /// The name as written.
    shown: String,
    /// Where what is missing from the element is said to be.
    close: Range<usize>,
    /// The namespace declarations the element made, and the default namespace before it.
    declared: usize,
    default: String,
    had_element: bool,
    pending: Pending,
    /// The content of this element is asked about.
    probed: bool,
}

/// A question asked of the walk (see [`crate::at`]): what the schema allows at a place.
pub(crate) struct Probe {
    /// The element whose start tag or content is asked about.
    pub target: SyntaxNode,
    /// `None` for its start tag, else the offset in its content.
    pub offset: Option<usize>,
    /// The walk goes on to the end of the document after it has found the place, so that every ID is known.
    pub all_ids: bool,
    pub found: Option<Found>,
    /// The IDs of the document, in its order.
    pub ids: Vec<String>,
}

/// What the walk was like at the place.
pub(crate) struct Found {
    /// The pattern at the place: for a start tag, before any of its attributes.
    pub pattern: PatId,
    /// For a start tag, the pattern after the attributes it has.
    pub after_attributes: PatId,
    /// The namespace declarations in scope.
    pub context: Context,
}

struct Walker<'g> {
    d: Deriver<'g>,
    probe: Option<Probe>,
    pattern: PatId,
    entities: Entities,
    context: Context,
    problems: Vec<Problem>,
    ids: HashSet<String>,
    references: Vec<(String, Range<usize>)>,
    stopped: bool,
}

/// An attribute as the document has it.
struct Attribute {
    name: Name,
    shown: String,
    /// `None` when not known (it refers to an entity whose text is not here).
    value: Option<String>,
    range: Range<usize>,
}

impl<'g> Walker<'g> {
    fn report(&mut self, kind: ProblemKind, span: Range<usize>, message: String) {
        // (A question about a place is not about what is wrong elsewhere, and no number of problems stops it.)
        if self.probe.is_some() {
            return;
        }
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(Problem { span, message, kind });
        }
        if self.problems.len() >= MAX_PROBLEMS {
            self.stopped = true;
        }
    }

    fn give_up_if_needed(&mut self, at: &Range<usize>) {
        if !self.stopped && self.d.gave_up() {
            self.report(ProblemKind::Other, at.clone(), "the document is too complex to check against this schema: checking stopped here".to_owned());
            self.stopped = true;
        }
    }

    /// The expanded name of an element (`default`) or attribute as written. An undeclared prefix is left as part of the name; that is
    /// reported as a mistake of the namespaces elsewhere.
    fn expand(&self, written: &str, default: bool) -> Name {
        match written.split_once(':') {
            Some((prefix, local)) => match self.context.resolve(Some(prefix)) {
                Some(ns) => (ns, local.to_owned()),
                None => (String::new(), written.to_owned()),
            },
            None => (if default { self.context.default.clone() } else { String::new() }, written.to_owned()),
        }
    }

    /// Read the start tag of the element `node`: its namespace declarations come into scope.
    fn start_tag(&mut self, node: &SyntaxNode) -> Option<(Level, Vec<Attribute>, Range<usize>)> {
        let start = node.children().find(|c| c.kind() == SyntaxKind::StartTag)?;
        let token = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
        let name_range = usize::from(token.text_range().start())..usize::from(token.text_range().end());
        let default = self.context.default.clone();
        let mut declared = 0;
        let mut written = Vec::new();
        for attribute in start.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
            let Some(name) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else { continue };
            let Some(value) = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue) else { continue };
            let raw = value.text().to_string();
            let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or_default();
            let value = self.entities.attribute_value(inner);
            match name.text() {
                "xmlns" => self.context.default = value.unwrap_or_default(),
                other => match other.strip_prefix("xmlns:") {
                    Some(prefix) => {
                        self.context.prefixes.push((prefix.to_owned(), value.unwrap_or_default()));
                        declared += 1;
                    }
                    None => written.push((other.to_owned(), value, range_of(&attribute))),
                },
            }
        }
        let attributes =
            written.into_iter().map(|(shown, value, range)| Attribute { name: self.expand(&shown, false), shown, value, range }).collect();
        let shown = token.text().to_owned();
        let name = self.expand(&shown, true);
        let close = node.children().find(|c| c.kind() == SyntaxKind::EndTag).map_or_else(|| name_range.clone(), |end| range_of(&end));
        let probed = self.probe.as_ref().is_some_and(|p| p.offset.is_some() && p.target == *node);
        let level = Level {
            children: node.children_with_tokens(),
            name,
            shown,
            close,
            declared,
            default,
            had_element: false,
            pending: Pending::default(),
            probed,
        };
        Some((level, attributes, name_range))
    }

    fn leave_scope(&mut self, level: Level) {
        let keep = self.context.prefixes.len().saturating_sub(level.declared);
        self.context.prefixes.truncate(keep);
        self.context.default = level.default;
    }

    /// Take the start of the element `node` (whose parent is `parent`, `None` for the root). Gives the level to read its content with,
    /// unless it is left unchecked.
    fn open(&mut self, node: &SyntaxNode, parent: Option<&str>) -> Option<Level> {
        let (level, attributes, name_range) = self.start_tag(node)?;
        let number = self.d.name_number(&level.name);
        let before = self.pattern;
        let mut after = self.d.start_tag_open(before, &level.name, number);
        if after == NOT_ALLOWED && !self.d.gave_up() {
            after = self.unexpected_element(before, &level, number, parent, name_range.clone());
        }
        self.give_up_if_needed(&name_range);
        if after == NOT_ALLOWED {
            self.leave_scope(level);
            return None;
        }
        self.pattern = after;
        for attribute in &attributes {
            self.attribute(&level, attribute);
            if self.stopped {
                break;
            }
        }
        if let Some(probe) = self.probe.as_mut()
            && probe.offset.is_none()
            && probe.target == *node
        {
            probe.found = Some(Found { pattern: after, after_attributes: self.pattern, context: self.context.clone() });
        }
        self.close_start_tag(&level, name_range.clone());
        self.give_up_if_needed(&name_range);
        Some(level)
    }

    /// An element that cannot come here: say what could, and find how to go on: as if what was missing were optional, as the element
    /// the schema defines by that name, or not at all.
    fn unexpected_element(&mut self, before: PatId, level: &Level, number: u32, parent: Option<&str>, span: Range<usize>) -> PatId {
        let grammar = self.d.grammar;
        let next = expect::next(grammar, &self.d.store, before);
        let shown = &level.shown;
        let expected = listed(&expect::all_names(next.elements.iter().copied(), true, &level.name.0));
        let optional = self.d.optional_form(before);
        let skipped = self.d.start_tag_open(optional, &level.name, number);
        let message = match parent {
            None if expected.is_empty() => format!("the root element <{shown}> is not allowed: the schema allows no document"),
            None => format!("the root element <{shown}> is not allowed; expected {expected}"),
            Some(parent) if skipped != NOT_ALLOWED && !expected.is_empty() => {
                format!("<{shown}> is not allowed here yet: <{parent}> expects {expected} first")
            }
            Some(parent) => {
                if !expected.is_empty() {
                    let or_end = if next.end { format!(", or <{parent}> to end") } else { String::new() };
                    format!("<{shown}> is not allowed here; expected {expected}{or_end}")
                } else if !next.values.is_empty() {
                    format!("<{shown}> is not allowed here: <{parent}> takes {}", listed(&next.values))
                } else if next.text {
                    format!("<{shown}> is not allowed here: <{parent}> takes text only")
                } else {
                    format!("<{shown}> is not allowed here: <{parent}> takes no more elements")
                }
            }
        };
        self.report(ProblemKind::Element, span, message);
        if skipped != NOT_ALLOWED {
            return skipped;
        }
        // The element the schema defines by that name, checked where it stands: what follows is as if it were not there.
        let mut alternatives = Vec::new();
        let matching: Vec<PatId> = grammar.elements.iter().filter(|e| e.name.contains(&level.name.0, &level.name.1)).map(|e| e.content).collect();
        for content in matching.into_iter().take(64) {
            alternatives.push(self.d.store.after(content, before));
        }
        self.d.store.choice_of(alternatives)
    }

    fn attribute(&mut self, level: &Level, attribute: &Attribute) {
        let before = self.pattern;
        let value = attribute.value.as_deref();
        self.note_ids(level, attribute);
        let after = self.d.attribute(before, &attribute.name, value, &self.context, false);
        if after != NOT_ALLOWED {
            self.pattern = after;
            return;
        }
        if self.d.gave_up() {
            return;
        }
        let ignoring = self.d.attribute(before, &attribute.name, value, &self.context, true);
        let grammar = self.d.grammar;
        let allowed = expect::allowed_attributes(&self.d.store, before);
        let (element, name) = (&level.shown, &attribute.shown);
        if ignoring != NOT_ALLOWED {
            // The attribute is taken, its value is not.
            let text = value.unwrap_or_default();
            let mut expected = Vec::new();
            let mut reason = None;
            let number = self.d.name_number(&attribute.name);
            for content in self.d.attribute_contents(before, &attribute.name, number).iter().copied() {
                let next = expect::next(grammar, &self.d.store, content);
                expected.extend(next.values);
                reason = reason.or_else(|| self.why(content, text));
            }
            let expected = listed(&expected);
            let why = reason.map(|r| format!(" ({r})")).unwrap_or_default();
            let message = if expected.is_empty() {
                format!("the value '{}' of the attribute '{name}' is not allowed{why}", short(text))
            } else {
                format!("the value '{}' of the attribute '{name}' is not valid; expected {expected}{why}", short(text))
            };
            self.report(ProblemKind::AttributeValue, attribute.range.clone(), message);
            self.pattern = ignoring;
            return;
        }
        let names: Vec<_> = allowed.iter().filter_map(|n| grammar.names.get(*n as usize)).collect();
        let listed_names = listed(&expect::all_names(names, false, &attribute.name.0));
        let message = if listed_names.is_empty() {
            format!("the attribute '{name}' is not allowed on <{element}>: it takes no more attributes")
        } else {
            format!("the attribute '{name}' is not allowed on <{element}>; allowed: {listed_names}")
        };
        self.report(ProblemKind::Attribute, attribute.range.clone(), message);
    }

    /// Why `text` is not a value of the one datatype `p` expects; nothing when there is not exactly one.
    fn why(&self, p: PatId, text: &str) -> Option<String> {
        let mut found = Vec::new();
        let mut stack = vec![p];
        let mut seen = HashSet::new();
        while let Some(p) = stack.pop() {
            if !seen.insert(p) {
                continue;
            }
            match self.d.store.node(p) {
                Node::Data(n, _) => found.push(n),
                Node::Value(_) | Node::List(_) => return None,
                Node::Choice(all) => stack.extend(all.iter().copied()),
                Node::Group(a, b) | Node::Interleave(a, b) => stack.extend([a, b]),
                Node::OneOrMore(inner) => stack.push(inner),
                Node::After(a, _) => stack.push(a),
                _ => {}
            }
        }
        let [only] = found.as_slice() else { return None };
        let datatype = self.d.grammar.datatypes.get(*only as usize)?;
        datatype.allows(text, &self.context).err()
    }

    /// The content of the probed element has reached the place: what the walk is like here is kept.
    fn found(&mut self, level: &Level) {
        let pattern = self.pattern;
        // Text before the place counts (in mixed content and lists), but is not taken: there may be more of it after.
        let pattern = match &level.pending {
            p if level.had_element && !p.unknown && !is_blank(&p.text) => match self.d.text(pattern, Some(&p.text), &self.context) {
                NOT_ALLOWED => pattern,
                after => after,
            },
            _ => pattern,
        };
        let context = self.context.clone();
        if let Some(probe) = self.probe.as_mut()
            && probe.found.is_none()
        {
            probe.found = Some(Found { pattern, after_attributes: pattern, context });
        }
    }

    /// Whether the walk has found all it was asked for.
    fn answered(&self) -> bool {
        self.probe.as_ref().is_some_and(|p| p.found.is_some() && !p.all_ids)
    }

    fn note_ids(&mut self, level: &Level, attribute: &Attribute) {
        if self.d.grammar.ids.is_empty() {
            return;
        }
        let Some(kind) = self.d.grammar.ids.get(&(level.name.clone(), attribute.name.clone())).copied() else { return };
        let Some(value) = attribute.value.as_deref() else { return };
        match kind {
            IdType::Id => {
                let id = collapse(value);
                if !id.is_empty() && !self.ids.insert(id.clone()) {
                    self.report(ProblemKind::Other, attribute.range.clone(), format!("the ID '{}' is used on more than one element", short(&id)));
                } else if let Some(probe) = self.probe.as_mut()
                    && !id.is_empty()
                    && probe.ids.len() < MAX_IDS
                {
                    probe.ids.push(id);
                }
            }
            IdType::IdRef | IdType::IdRefs => {
                for token in tokens(value) {
                    self.references.push((token.to_owned(), attribute.range.clone()));
                }
            }
        }
    }

    fn close_start_tag(&mut self, level: &Level, span: Range<usize>) {
        let before = self.pattern;
        let after = self.d.start_tag_close(before, false);
        if after != NOT_ALLOWED {
            self.pattern = after;
            return;
        }
        if self.d.gave_up() {
            return;
        }
        let grammar = self.d.grammar;
        let element = &level.shown;
        let name_of = |numbers: Vec<u32>| {
            let classes: Vec<_> = numbers.iter().filter_map(|n| grammar.names.get(*n as usize)).collect();
            expect::all_names(classes, false, "")
        };
        let required = name_of(expect::required_attributes(&self.d.store, before));
        let message = if required.is_empty() {
            let any = listed(&name_of(expect::allowed_attributes(&self.d.store, before)));
            format!("<{element}> lacks a required attribute: {any}")
        } else if let [one] = required.as_slice() {
            format!("<{element}> lacks the required attribute {one}")
        } else {
            format!("<{element}> lacks the required attributes {}", required.join(", "))
        };
        self.report(ProblemKind::MissingAttribute, span, message);
        self.pattern = self.d.start_tag_close(before, true);
    }

    /// Text in an element that has element children too: white space is not looked at.
    fn text_between(&mut self, level: &mut Level) {
        let pending = std::mem::take(&mut level.pending);
        let Some(range) = pending.range.clone() else { return };
        if !pending.unknown && is_blank(&pending.text) {
            return;
        }
        self.text(level, &pending, range);
    }

    fn text(&mut self, level: &Level, pending: &Pending, range: Range<usize>) {
        let before = self.pattern;
        let text = (!pending.unknown).then_some(pending.text.as_str());
        let after = self.d.text(before, text, &self.context);
        if after != NOT_ALLOWED {
            self.pattern = after;
            return;
        }
        self.bad_text(level, before, &pending.text, range);
    }

    fn bad_text(&mut self, level: &Level, before: PatId, text: &str, range: Range<usize>) {
        if self.d.gave_up() {
            return;
        }
        let next = expect::next(self.d.grammar, &self.d.store, before);
        let element = &level.shown;
        let shown = short(text.trim_matches([' ', '\t', '\r', '\n']));
        if next.values.is_empty() && !self.d.store.reads_text(before) {
            let expected = listed(&expect::all_names(next.elements.iter().copied(), true, &level.name.0));
            let message = if expected.is_empty() {
                format!("text is not allowed in <{element}>")
            } else {
                format!("text is not allowed in <{element}> here; expected {expected}")
            };
            self.report(ProblemKind::Other, range, message);
            return;
        }
        let why = self.why(before, text).map(|r| format!(" ({r})")).unwrap_or_default();
        let expected = listed(&next.values);
        let message = if expected.is_empty() {
            format!("the text '{shown}' is not allowed in <{element}>{why}")
        } else {
            format!("the text '{shown}' is not valid in <{element}>; expected {expected}{why}")
        };
        self.report(ProblemKind::Text, range, message);
        self.pattern = self.d.assume_matched(before);
    }

    fn end_element(&mut self, mut level: Level) {
        let close = level.close.clone();
        if level.had_element {
            self.text_between(&mut level);
        } else {
            // Content that is text only, or nothing: a value of the empty string, or white space, can be content or nothing (§6.2.7).
            let pending = std::mem::take(&mut level.pending);
            let text = (!pending.unknown).then_some(pending.text.as_str());
            let before = self.pattern;
            let after = self.d.text(before, text, &self.context);
            if !pending.unknown && is_blank(&pending.text) {
                self.pattern = self.d.store.choice(before, after);
            } else if after != NOT_ALLOWED {
                self.pattern = after;
            } else {
                let range = pending.range.clone().unwrap_or_else(|| close.clone());
                self.bad_text(&level, before, &pending.text, range);
            }
        }
        if !self.stopped {
            let before = self.pattern;
            let after = self.d.end_tag(before);
            if after != NOT_ALLOWED {
                self.pattern = after;
            } else if !self.d.gave_up() {
                let next = expect::next(self.d.grammar, &self.d.store, before);
                let element = &level.shown;
                let expected = listed(&expect::all_names(next.elements.iter().copied(), true, &level.name.0));
                let message = if !expected.is_empty() {
                    format!("<{element}> is not complete; expected {expected}")
                } else if !next.values.is_empty() {
                    format!("<{element}> is empty; expected {}", listed(&next.values))
                } else {
                    format!("<{element}> is not complete")
                };
                let kind = if expected.is_empty() && !next.values.is_empty() { ProblemKind::Text } else { ProblemKind::Incomplete };
                self.report(kind, close.clone(), message);
                self.pattern = self.d.assume_ended(before);
            }
        }
        self.give_up_if_needed(&close);
        self.leave_scope(level);
    }

    fn finish_references(&mut self) {
        for (id, range) in std::mem::take(&mut self.references) {
            if !self.ids.contains(&id) {
                self.report(ProblemKind::AttributeValue, range, format!("no element has the ID '{}' that this refers to", short(&id)));
            }
        }
    }

    fn walk(&mut self, root: &SyntaxNode) {
        let Some(first) = root.children().find(|c| c.kind() == SyntaxKind::Element) else { return };
        let mut stack: Vec<Level> = self.open(&first, None).into_iter().collect();
        while !self.stopped && !self.answered() {
            let Some(level) = stack.last_mut() else { break };
            let Some(item) = level.children.next() else {
                if let Some(level) = stack.pop() {
                    if level.probed {
                        self.found(&level);
                    }
                    self.end_element(level);
                }
                continue;
            };
            // What ends behind the place asked about (the end tag, or what is being typed there) is not taken before the answer.
            if level.probed
                && let Some(offset) = self.probe.as_ref().and_then(|p| p.offset)
            {
                let end = match &item {
                    NodeOrToken::Node(n) => usize::from(n.text_range().end()),
                    NodeOrToken::Token(t) => usize::from(t.text_range().end()),
                };
                let tag = matches!(&item, NodeOrToken::Node(n) if n.kind() == SyntaxKind::StartTag);
                if end > offset && !tag {
                    level.probed = false;
                    self.found(level);
                    if self.answered() {
                        break;
                    }
                }
            }
            match item {
                NodeOrToken::Token(token) => {
                    let range = usize::from(token.text_range().start())..usize::from(token.text_range().end());
                    match token.kind() {
                        SyntaxKind::Text => level.pending.add(&normalize_line_ends(token.text()), range),
                        SyntaxKind::CharRef | SyntaxKind::EntityRef => match self.entities.text_of(token.text()) {
                            Some(text) => level.pending.add(&text, range),
                            None => {
                                level.pending.unknown = true;
                                level.pending.cover(range);
                            }
                        },
                        _ => {}
                    }
                }
                NodeOrToken::Node(node) => match node.kind() {
                    SyntaxKind::Element => {
                        level.had_element = true;
                        let parent = level.shown.clone();
                        self.text_between(level);
                        if let Some(child) = self.open(&node, Some(&parent)) {
                            stack.push(child);
                        }
                    }
                    SyntaxKind::CData => {
                        let text = node.text().to_string();
                        let inner = text.strip_prefix("<![CDATA[").map(|t| t.strip_suffix("]]>").unwrap_or(t)).unwrap_or(&text);
                        level.pending.add(&normalize_line_ends(inner), range_of(&node));
                    }
                    _ => {}
                },
            }
        }
        if !self.stopped {
            self.finish_references();
        }
    }
}

fn walker<'g>(grammar: &'g Grammar, root: &SyntaxNode, probe: Option<Probe>) -> Walker<'g> {
    Walker {
        d: Deriver::new(grammar),
        probe,
        pattern: grammar.start,
        entities: Entities::of(root),
        context: Context::default(),
        problems: Vec::new(),
        ids: HashSet::new(),
        references: Vec::new(),
        stopped: false,
    }
}

/// Walk the document until the question of `probe` is answered. The deriver comes back with the patterns the answer speaks of.
pub(crate) fn ask<'g>(grammar: &'g Grammar, root: &SyntaxNode, probe: Probe) -> (Deriver<'g>, Option<Probe>) {
    let mut walker = walker(grammar, root, Some(probe));
    walker.walk(root);
    (walker.d, walker.probe)
}

/// The problems of the document whose tree is `root`, in the order of the document.
pub(crate) fn validate(grammar: &Grammar, root: &SyntaxNode) -> Vec<Problem> {
    let mut walker = walker(grammar, root, None);
    walker.walk(root);
    let mut problems = walker.problems;
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    problems
}
