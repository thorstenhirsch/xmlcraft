//! Simplification (§4.11 to §4.21): grammars are merged and their definitions combined, references are resolved and the definitions
//! that are no element expanded, and the result is a set of element definitions with patterns over them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::SchemaError;
use crate::ast::{Combine, Item, Loc, Pat, PatKind};
use crate::datatype::{Datatype, IdType, Literal};
use crate::load::{MAX_NESTING, MAX_SCHEMA_ERRORS};
use crate::name::NameClass;
use crate::store::{EMPTY, NOT_ALLOWED, PatId, Store, TEXT};

/// References are expanded one inside the other no more than this.
const MAX_EXPANSION: usize = 800;

#[derive(Debug)]
pub(crate) struct ElementDef {
    pub name: NameClass,
    pub content: PatId,
    pub loc: Loc,
}

#[derive(Debug)]
pub(crate) struct ValueDef {
    pub datatype: Arc<Datatype>,
    pub literal: Literal,
    /// As written, for messages.
    pub text: String,
}

/// The `name` of an element or attribute, as (namespace, local name).
pub(crate) type Name = (String, String);

/// A simplified schema.
pub(crate) struct Grammar {
    pub store: Store,
    pub start: PatId,
    pub elements: Vec<ElementDef>,
    pub datatypes: Vec<Arc<Datatype>>,
    pub values: Vec<ValueDef>,
    /// The name classes of the attribute patterns.
    pub names: Vec<NameClass>,
    /// The ID type of an attribute, by the name of its element and its own (the DTD compatibility specification, §4).
    pub ids: HashMap<(Name, Name), IdType>,
}

/// One definition of a grammar, combined.
struct Def<'a> {
    name: String,
    combine: Option<Combine>,
    /// Whether there is a `define` of the name without a `combine`: there can be one.
    plain: bool,
    /// Each `define`'s patterns (more than one are a group).
    parts: Vec<(&'a [Pat], Loc)>,
}

/// The start of a grammar: each `start`'s pattern.
struct Start<'a> {
    combine: Option<Combine>,
    parts: Vec<(&'a Pat, Loc)>,
}

struct Scope<'a> {
    parent: Option<usize>,
    names: HashMap<String, usize>,
    start: Start<'a>,
}

struct Builder<'a, 'l> {
    locations: &'l [String],
    errors: Vec<SchemaError>,
    scopes: Vec<Scope<'a>>,
    defs: Vec<Def<'a>>,
    /// The scope of each nested grammar, by the address of its pattern.
    nested: HashMap<*const Pat, usize>,
    store: Store,
    elements: Vec<ElementDef>,
    /// The number of an element definition, by the id of its pattern.
    element_numbers: HashMap<u32, u32>,
    /// The contents still to be read: (element number, its patterns, its scope).
    queue: Vec<(u32, &'a [Pat], usize)>,
    datatypes: Vec<Arc<Datatype>>,
    values: Vec<ValueDef>,
    names: Vec<NameClass>,
    name_numbers: HashMap<NameClass, u32>,
    /// The pattern of an expanded definition.
    expanded: HashMap<usize, PatId>,
    expanding: HashSet<usize>,
    depth: usize,
}

impl<'a> Builder<'a, '_> {
    fn error(&mut self, at: Loc, message: impl Into<String>) {
        if self.errors.len() >= MAX_SCHEMA_ERRORS {
            return;
        }
        let location = self.locations.get(at.doc as usize).cloned().unwrap_or_default();
        self.errors.push(SchemaError { location, span: at.span(), message: message.into() });
    }

    /// The scope of the grammar `items` (with `at` where it is), and of the grammars in it.
    fn grammar(&mut self, items: &'a [Item], parent: Option<usize>, at: Loc, depth: usize) -> usize {
        let number = self.scopes.len();
        self.scopes.push(Scope { parent, names: HashMap::new(), start: Start { combine: None, parts: Vec::new() } });
        let mut starts: Vec<(Option<Combine>, &'a Pat, Loc)> = Vec::new();
        let mut defines: Vec<(&'a str, Option<Combine>, &'a [Pat], Loc)> = Vec::new();
        collect(items, &mut starts, &mut defines);
        for (name, combine, patterns, loc) in &defines {
            let def = match self.scopes.get(number).and_then(|s| s.names.get(*name).copied()) {
                Some(def) => def,
                None => {
                    let def = self.defs.len();
                    self.defs.push(Def { name: (*name).to_owned(), combine: None, plain: false, parts: Vec::new() });
                    if let Some(scope) = self.scopes.get_mut(number) {
                        scope.names.insert((*name).to_owned(), def);
                    }
                    def
                }
            };
            self.combine_part(def, *combine, patterns, *loc);
        }
        let mut start = Start { combine: None, parts: Vec::new() };
        let mut without = 0usize;
        for (combine, pattern, loc) in starts {
            match combine {
                None => {
                    without += 1;
                    if without > 1 {
                        self.error(loc, "there is more than one 'start' without a 'combine'");
                    }
                }
                Some(c) => {
                    if start.combine.is_some_and(|other| other != c) {
                        self.error(loc, "'start' is combined both with 'choice' and with 'interleave'");
                    }
                    start.combine = Some(c);
                }
            }
            start.parts.push((pattern, loc));
        }
        if start.parts.is_empty() {
            self.error(at, "the grammar has no 'start'");
        }
        if let Some(scope) = self.scopes.get_mut(number) {
            scope.start = start;
        }
        // Every reference has to lead somewhere, also in what cannot be reached, and every grammar has a start.
        let parts: Vec<&'a Pat> = self.scopes.get(number).map(|s| s.start.parts.iter().map(|(p, _)| *p).collect::<Vec<_>>()).unwrap_or_default();
        for pattern in parts {
            self.look(pattern, number, depth + 1);
        }
        for (_, _, patterns, _) in defines {
            for pattern in patterns {
                self.look(pattern, number, depth + 1);
            }
        }
        number
    }

    fn combine_part(&mut self, def: usize, combine: Option<Combine>, patterns: &'a [Pat], loc: Loc) {
        let Some(found) = self.defs.get(def) else { return };
        let name = found.name.clone();
        if combine.is_none() && found.plain {
            self.error(loc, format!("'{name}' is defined more than once without 'combine'"));
        } else if combine.is_some() && found.combine.is_some() && found.combine != combine {
            self.error(loc, format!("'{name}' is combined both with 'choice' and with 'interleave'"));
        }
        if let Some(found) = self.defs.get_mut(def) {
            match combine {
                Some(_) => found.combine = combine,
                None => found.plain = true,
            }
            found.parts.push((patterns, loc));
        }
    }

    /// Check the references of `pattern` and read the grammars in it.
    fn look(&mut self, pattern: &'a Pat, scope: usize, depth: usize) {
        if depth > MAX_NESTING * 2 {
            self.error(pattern.loc, "the schema is nested too deeply");
            return;
        }
        match &pattern.kind {
            PatKind::Element { content, .. } => content.iter().for_each(|p| self.look(p, scope, depth + 1)),
            PatKind::Attribute { content, .. } => content.iter().for_each(|p| self.look(p, scope, depth + 1)),
            PatKind::Group(all)
            | PatKind::Interleave(all)
            | PatKind::Choice(all)
            | PatKind::Optional(all)
            | PatKind::ZeroOrMore(all)
            | PatKind::OneOrMore(all)
            | PatKind::List(all)
            | PatKind::Mixed(all) => all.iter().for_each(|p| self.look(p, scope, depth + 1)),
            PatKind::Data { except, .. } => except.iter().for_each(|p| self.look(p, scope, depth + 1)),
            PatKind::Grammar(items) => {
                let number = self.grammar(items, Some(scope), pattern.loc, depth);
                self.nested.insert(std::ptr::from_ref(pattern), number);
            }
            PatKind::Ref(name) => {
                if !self.scopes.get(scope).is_some_and(|s| s.names.contains_key(name)) {
                    self.error(pattern.loc, format!("there is no definition of '{name}'"));
                }
            }
            PatKind::ParentRef(name) => {
                let parent = self.scopes.get(scope).and_then(|s| s.parent);
                match parent {
                    None => self.error(pattern.loc, "'parentRef' is used in a grammar that is in no other grammar"),
                    Some(parent) => {
                        if !self.scopes.get(parent).is_some_and(|s| s.names.contains_key(name)) {
                            self.error(pattern.loc, format!("the parent grammar has no definition of '{name}'"));
                        }
                    }
                }
            }
            PatKind::Empty | PatKind::Text | PatKind::NotAllowed | PatKind::Value { .. } => {}
        }
    }

    /// The patterns of `all`, as a group of them.
    fn group_of(&mut self, all: &'a [Pat], scope: usize) -> PatId {
        let parts: Vec<PatId> = all.iter().map(|p| self.convert(p, scope)).collect();
        self.store.balanced(&parts, false)
    }

    fn convert(&mut self, pattern: &'a Pat, scope: usize) -> PatId {
        if self.depth >= MAX_EXPANSION || self.store.full {
            if !self.store.full {
                self.error(pattern.loc, "the schema's references are nested too deeply");
                self.store.full = true;
            }
            return NOT_ALLOWED;
        }
        self.depth += 1;
        let out = self.convert_inner(pattern, scope);
        self.depth -= 1;
        out
    }

    fn convert_inner(&mut self, pattern: &'a Pat, scope: usize) -> PatId {
        match &pattern.kind {
            PatKind::Element { id, name, content } => {
                let number = match self.element_numbers.get(id) {
                    Some(number) => *number,
                    None => {
                        let number = u32::try_from(self.elements.len()).unwrap_or(u32::MAX);
                        self.elements.push(ElementDef { name: name.clone(), content: NOT_ALLOWED, loc: pattern.loc });
                        self.element_numbers.insert(*id, number);
                        self.queue.push((number, content, scope));
                        number
                    }
                };
                self.store.element(number)
            }
            PatKind::Attribute { name, content } => {
                let content = content.as_deref().map_or(TEXT, |p| self.convert(p, scope));
                let number = self.name_number(name);
                self.store.attribute(number, content)
            }
            PatKind::Group(all) => self.group_of(all, scope),
            PatKind::Interleave(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.convert(p, scope)).collect();
                self.store.balanced(&parts, true)
            }
            PatKind::Choice(all) => {
                let parts: Vec<PatId> = all.iter().map(|p| self.convert(p, scope)).collect();
                self.store.choice_of(parts)
            }
            PatKind::Optional(all) => {
                let inner = self.group_of(all, scope);
                self.store.optional(inner)
            }
            PatKind::ZeroOrMore(all) => {
                let inner = self.group_of(all, scope);
                let many = self.store.one_or_more(inner);
                self.store.optional(many)
            }
            PatKind::OneOrMore(all) => {
                let inner = self.group_of(all, scope);
                self.store.one_or_more(inner)
            }
            PatKind::List(all) => {
                let inner = self.group_of(all, scope);
                self.store.list(inner)
            }
            PatKind::Mixed(all) => {
                let inner = self.group_of(all, scope);
                self.store.interleave(inner, TEXT)
            }
            PatKind::Ref(name) => match self.scopes.get(scope).and_then(|s| s.names.get(name).copied()) {
                Some(def) => self.expand(def, scope, pattern.loc),
                None => NOT_ALLOWED,
            },
            PatKind::ParentRef(name) => {
                let parent = self.scopes.get(scope).and_then(|s| s.parent);
                match parent.and_then(|p| Some((p, self.scopes.get(p)?.names.get(name).copied()?))) {
                    Some((parent, def)) => self.expand(def, parent, pattern.loc),
                    None => NOT_ALLOWED,
                }
            }
            PatKind::Empty => EMPTY,
            PatKind::Text => TEXT,
            PatKind::NotAllowed => NOT_ALLOWED,
            PatKind::Value { datatype, literal, context } => match datatype.literal(literal, context) {
                Ok(value) => {
                    let number = u32::try_from(self.values.len()).unwrap_or(u32::MAX);
                    self.values.push(ValueDef { datatype: datatype.clone(), literal: value, text: literal.clone() });
                    self.store.value(number)
                }
                Err(why) => {
                    self.error(pattern.loc, why);
                    NOT_ALLOWED
                }
            },
            PatKind::Data { datatype, except } => {
                let except = except.as_deref().map(|p| self.convert(p, scope));
                let number = u32::try_from(self.datatypes.len()).unwrap_or(u32::MAX);
                self.datatypes.push(datatype.clone());
                self.store.data(number, except)
            }
            PatKind::Grammar(_) => match self.nested.get(&std::ptr::from_ref(pattern)).copied() {
                Some(inner) => self.start_of(inner),
                None => NOT_ALLOWED,
            },
        }
    }

    fn name_number(&mut self, name: &NameClass) -> u32 {
        if let Some(number) = self.name_numbers.get(name) {
            return *number;
        }
        let number = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
        self.names.push(name.clone());
        self.name_numbers.insert(name.clone(), number);
        number
    }

    fn start_of(&mut self, scope: usize) -> PatId {
        let Some(start) = self.scopes.get(scope).map(|s| (s.start.combine, s.start.parts.clone())) else { return NOT_ALLOWED };
        let parts: Vec<PatId> = start.1.iter().map(|(p, _)| self.convert(p, scope)).collect();
        match start.0 {
            Some(Combine::Interleave) => self.store.balanced(&parts, true),
            _ => self.store.choice_of(parts),
        }
    }

    /// The pattern a reference to the definition `def` of `scope` stands for.
    fn expand(&mut self, def: usize, scope: usize, at: Loc) -> PatId {
        if let Some(done) = self.expanded.get(&def) {
            return *done;
        }
        let Some((name, combine, parts)) = self.defs.get(def).map(|d| (d.name.clone(), d.combine, d.parts.clone())) else { return NOT_ALLOWED };
        if !self.expanding.insert(def) {
            self.error(at, format!("'{name}' refers to itself without an element in between"));
            return NOT_ALLOWED;
        }
        let parts: Vec<PatId> = parts.iter().map(|(patterns, _)| self.group_of(patterns, scope)).collect();
        let out = match combine {
            Some(Combine::Interleave) => self.store.balanced(&parts, true),
            _ => self.store.choice_of(parts),
        };
        self.expanding.remove(&def);
        self.expanded.insert(def, out);
        out
    }
}

/// The `start`s and `define`s of the items, through their `div`s.
fn collect<'a>(items: &'a [Item], starts: &mut Vec<(Option<Combine>, &'a Pat, Loc)>, defines: &mut Vec<(&'a str, Option<Combine>, &'a [Pat], Loc)>) {
    for item in items {
        match item {
            Item::Start { combine, pattern, loc } => starts.push((*combine, pattern, *loc)),
            Item::Define { name, combine, patterns, loc } => defines.push((name, *combine, patterns, *loc)),
            Item::Div(inner) => collect(inner, starts, defines),
        }
    }
}

/// Simplify the schema whose top is `top`; `locations` are those of its documents.
pub(crate) fn simplify(top: &Pat, locations: &[String]) -> Result<Grammar, Vec<SchemaError>> {
    let mut b = Builder {
        locations,
        errors: Vec::new(),
        scopes: Vec::new(),
        defs: Vec::new(),
        nested: HashMap::new(),
        store: Store::new(),
        elements: Vec::new(),
        element_numbers: HashMap::new(),
        queue: Vec::new(),
        datatypes: Vec::new(),
        values: Vec::new(),
        names: Vec::new(),
        name_numbers: HashMap::new(),
        expanded: HashMap::new(),
        expanding: HashSet::new(),
        depth: 0,
    };
    // A pattern on its own is the start of a grammar of its own (§4.18).
    let root = match &top.kind {
        PatKind::Grammar(items) => b.grammar(items, None, top.loc, 0),
        _ => {
            b.scopes.push(Scope { parent: None, names: HashMap::new(), start: Start { combine: None, parts: vec![(top, top.loc)] } });
            b.look(top, 0, 0);
            0
        }
    };
    if !b.errors.is_empty() {
        return Err(b.errors);
    }
    let start = b.start_of(root);
    while let Some((number, content, scope)) = b.queue.pop() {
        let pattern = b.group_of(content, scope);
        if let Some(element) = b.elements.get_mut(number as usize) {
            element.content = pattern;
        }
    }
    if b.store.full && b.errors.is_empty() {
        b.error(top.loc, "the schema is too complex: its patterns are too many or too deeply nested");
    }
    if !b.errors.is_empty() {
        return Err(b.errors);
    }
    Ok(Grammar { store: b.store, start, elements: b.elements, datatypes: b.datatypes, values: b.values, names: b.names, ids: HashMap::new() })
}
