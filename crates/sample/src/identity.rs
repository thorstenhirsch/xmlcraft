//! Identity constraints respected in a generated document: the fields of `unique` and `key` are given distinct values, the fields of
//! `keyref` values of the key it refers to (XML Schema Part 1, §3.11). The document is made first and then changed here: a value is
//! replaced by another of its type, and what cannot be made right is left out when the content model lets it be.

use std::collections::{HashMap, HashSet};
use std::mem::{Discriminant, discriminant};

use xmlcraft_datatypes::{NoNamespaces, SimpleType, Value};
use xmlcraft_xsd::model::{IdentityKind, QName};
use xmlcraft_xsd::schema::{ConstraintId, ContentType, Schema, TypeKind};
use xmlcraft_xsd::xpath::{Path, PathAlternative};

use crate::tree::{AttrValue, Node};
use crate::value::Values;

/// The most looks at a node while paths are matched: a document and its constraints can be large together.
const MAX_WORK: usize = 5_000_000;
/// The most values tried for one field.
const MAX_TRIES: usize = 256;

/// A value as it is compared: its primitive type and its canonical form.
type Key = (Discriminant<Value>, String);

/// Where a field's value is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Text,
    Attribute(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Slot {
    node: usize,
    part: Part,
}

/// A constraint of one element: the context node and the constraint.
type Instance = (usize, ConstraintId);

/// A node of the document, numbered in document order.
struct Info<'t> {
    node: &'t Node,
    parent: Option<usize>,
    /// The number after the last node below this one.
    end: usize,
}

/// What the document is changed by, gathered while it is only read.
#[derive(Default)]
struct Changes {
    values: HashMap<Slot, String>,
    /// Attributes a key needs that were left out, by node.
    added: HashMap<usize, Vec<(QName, String)>>,
    removed_nodes: HashSet<usize>,
    removed_attributes: HashSet<Slot>,
}

struct Pass<'a, 't> {
    schema: &'a Schema,
    nodes: Vec<Info<'t>>,
    changes: Changes,
    values: &'a mut Values,
    /// The values the fields of `unique` and `key` have.
    used: HashSet<Key>,
    /// The values taken in each constraint of each context, and how often.
    taken: HashMap<Instance, HashMap<Vec<Key>, usize>>,
    /// The rows of each `unique` or `key` of each context, and the rows each slot is a field of.
    rows: HashMap<Instance, Vec<(usize, Vec<Slot>)>>,
    rows_of: HashMap<Slot, Vec<(Instance, usize)>>,
    /// The number of the last new value tried for each field of a constraint: the next row goes on from it.
    tried: HashMap<(ConstraintId, usize), usize>,
    work: usize,
    turn: usize,
    problems: Vec<String>,
}

/// Change the values of `root` so that the identity constraints of the elements in it hold; say in `warnings` what could not be.
pub(crate) fn apply(schema: &Schema, root: &mut Node, values: &mut Values, warnings: &mut Vec<String>) {
    if schema.constraints.is_empty() {
        return;
    }
    let (changes, problems) = {
        let mut pass = Pass {
            schema,
            nodes: Vec::new(),
            changes: Changes::default(),
            values,
            used: HashSet::new(),
            taken: HashMap::new(),
            rows: HashMap::new(),
            rows_of: HashMap::new(),
            tried: HashMap::new(),
            work: 0,
            turn: 0,
            problems: Vec::new(),
        };
        pass.number(root, None);
        pass.run();
        (pass.changes, pass.problems)
    };
    let mut next = 0;
    rewrite(root, &mut next, &changes);
    warnings.extend(problems);
}

/// Make the changes; `next` is the number of `node`, as [`Pass::number`] gave them.
fn rewrite(node: &mut Node, next: &mut usize, changes: &Changes) {
    let number = *next;
    *next += 1;
    if let Some(text) = changes.values.get(&Slot { node: number, part: Part::Text }) {
        node.text = Some(text.clone());
    }
    for (i, (_, value)) in node.attributes.iter_mut().enumerate() {
        if let Some(text) = changes.values.get(&Slot { node: number, part: Part::Attribute(i) }) {
            *value = AttrValue::Text(text.clone());
        }
    }
    // Attributes go after the values were set by their places; the added ones have the places after the others.
    let had = node.attributes.len();
    if let Some(added) = changes.added.get(&number) {
        for (i, (name, value)) in added.iter().enumerate() {
            let slot = Slot { node: number, part: Part::Attribute(had + i) };
            node.attributes.push((name.clone(), AttrValue::Text(changes.values.get(&slot).unwrap_or(value).clone())));
        }
    }
    let mut at = 0;
    node.attributes.retain(|_| {
        let keep = !changes.removed_attributes.contains(&Slot { node: number, part: Part::Attribute(at) });
        at += 1;
        keep
    });
    let mut kept = Vec::with_capacity(node.children.len());
    for mut child in std::mem::take(&mut node.children) {
        let removed = changes.removed_nodes.contains(next);
        rewrite(&mut child, next, changes);
        if !removed {
            kept.push(child);
        }
    }
    node.children = kept;
}

impl<'a, 't> Pass<'a, 't> {
    fn number(&mut self, node: &'t Node, parent: Option<usize>) {
        let number = self.nodes.len();
        self.nodes.push(Info { node, parent, end: number + 1 });
        for child in &node.children {
            self.number(child, Some(number));
        }
        let end = self.nodes.len();
        if let Some(info) = self.nodes.get_mut(number) {
            info.end = end;
        }
    }

    fn run(&mut self) {
        let schema = self.schema;
        let mut instances: Vec<Instance> = Vec::new();
        for (number, info) in self.nodes.iter().enumerate() {
            let Some(decl) = info.node.declared.and_then(|(element, _)| schema.element(element)) else { continue };
            instances.extend(decl.identity_constraints.iter().map(|&c| (number, c)));
        }
        let kind = |c: ConstraintId| schema.constraints.get(c.0).map(|c| c.kind);
        // The keys first: a reference takes the values they end with.
        for &instance in instances.iter().filter(|(_, c)| kind(*c) != Some(IdentityKind::Keyref)) {
            self.distinct(instance);
        }
        for &instance in instances.iter().filter(|(_, c)| kind(*c) == Some(IdentityKind::Keyref)) {
            self.refer(instance);
        }
        if self.work > MAX_WORK {
            self.problem("The document is too large for all its identity constraints to be looked at.".to_owned());
        }
    }

    fn problem(&mut self, message: String) {
        if self.problems.len() < 8 && !self.problems.contains(&message) {
            self.problems.push(message);
        }
    }

    fn removed(&self, mut number: usize) -> bool {
        loop {
            if self.changes.removed_nodes.contains(&number) {
                return true;
            }
            match self.nodes.get(number).and_then(|n| n.parent) {
                Some(parent) => number = parent,
                None => return false,
            }
        }
    }

    /// Leave the node out, when the content model it is in lets it be.
    fn remove(&mut self, number: usize) -> bool {
        let removable = self.nodes.get(number).is_some_and(|n| n.parent.is_some() && n.node.removable);
        if removable {
            self.changes.removed_nodes.insert(number);
        }
        removable
    }

    /// The nodes below (and at) `context` that `path` leads to, with the alternative that does.
    fn reached<'p>(&mut self, context: usize, path: &'p Path) -> Vec<(usize, &'p PathAlternative)> {
        let mut found = Vec::new();
        let end = self.nodes.get(context).map_or(context, |n| n.end);
        let mut chain: Vec<&QName> = Vec::new();
        for number in context..end {
            self.work = self.work.saturating_add(path.alternatives.len());
            if self.work > MAX_WORK {
                break;
            }
            if self.removed(number) {
                continue;
            }
            chain.clear();
            let mut at = number;
            while at != context {
                let Some(info) = self.nodes.get(at) else { break };
                chain.push(&info.node.name);
                let Some(parent) = info.parent else { break };
                at = parent;
            }
            chain.reverse();
            found.extend(path.alternatives.iter().filter(|a| a.matches_elements(&chain)).map(|a| (number, a)));
        }
        found
    }

    /// The attributes a node has now: their places and names.
    fn attributes(&self, number: usize) -> Vec<(usize, &QName)> {
        let own = self.nodes.get(number).map(|n| n.node.attributes.as_slice()).unwrap_or_default();
        let added = self.changes.added.get(&number).map(Vec::as_slice).unwrap_or_default();
        own.iter()
            .map(|(name, _)| name)
            .chain(added.iter().map(|(name, _)| name))
            .enumerate()
            .filter(|(i, _)| !self.changes.removed_attributes.contains(&Slot { node: number, part: Part::Attribute(*i) }))
            .collect()
    }

    /// The places a field of the row at `row` selects.
    fn slots(&mut self, row: usize, field: &Path) -> Vec<Slot> {
        let mut slots = Vec::new();
        for (number, alternative) in self.reached(row, field) {
            match &alternative.attribute {
                None => slots.push(Slot { node: number, part: Part::Text }),
                Some(test) => slots.extend(
                    self.attributes(number)
                        .into_iter()
                        .filter(|(_, name)| test.matches(name))
                        .map(|(i, _)| Slot { node: number, part: Part::Attribute(i) }),
                ),
            }
        }
        slots.sort_by_key(|s| (s.node, matches!(s.part, Part::Attribute(_)), if let Part::Attribute(i) = s.part { i } else { 0 }));
        slots.dedup();
        slots
    }

    fn attribute_name(&self, slot: Slot) -> Option<QName> {
        let Part::Attribute(i) = slot.part else { return None };
        let info = self.nodes.get(slot.node)?;
        match info.node.attributes.get(i) {
            Some((name, _)) => Some(name.clone()),
            None => self.changes.added.get(&slot.node)?.get(i.checked_sub(info.node.attributes.len())?).map(|(n, _)| n.clone()),
        }
    }

    /// The type of what is written at `slot`, whether its value is fixed, and whether it may be left out.
    fn type_of(&self, slot: Slot) -> Option<(&'a SimpleType, bool, bool)> {
        let schema = self.schema;
        let (element, type_id) = self.nodes.get(slot.node)?.node.declared?;
        let kind = &schema.type_entry(type_id)?.kind;
        match slot.part {
            Part::Text => {
                let fixed = schema.element(element)?.value_constraint.as_ref().is_some_and(|c| c.fixed);
                match kind {
                    TypeKind::Simple(simple) => Some((simple, fixed, false)),
                    TypeKind::Complex(complex) => match &complex.content {
                        ContentType::Simple(simple) => Some((simple, fixed, false)),
                        _ => None,
                    },
                }
            }
            Part::Attribute(_) => {
                let name = self.attribute_name(slot)?;
                let TypeKind::Complex(complex) = kind else { return None };
                let (usage, attribute) =
                    complex.attributes.iter().find_map(|u| schema.attribute(u.attribute).filter(|a| a.name == name).map(|a| (u, a)))?;
                let constraint = usage.value_constraint.as_ref().or(attribute.value_constraint.as_ref());
                Some((&attribute.type_, constraint.is_some_and(|c| c.fixed), !usage.required))
            }
        }
    }

    /// What is written at `slot` now.
    fn lexical(&self, slot: Slot) -> Option<String> {
        if let Some(value) = self.changes.values.get(&slot) {
            return Some(value.clone());
        }
        let info = self.nodes.get(slot.node)?;
        match slot.part {
            Part::Text => Some(info.node.text.clone().unwrap_or_default()),
            Part::Attribute(i) => match info.node.attributes.get(i) {
                Some((_, AttrValue::Text(text))) => Some(text.clone()),
                Some((_, AttrValue::Name(_))) => None,
                None => self.changes.added.get(&slot.node)?.get(i.checked_sub(info.node.attributes.len())?).map(|(_, v)| v.clone()),
            },
        }
    }

    /// The values of the fields of a row, when each has one.
    fn tuple(&self, slots: &[Slot]) -> Option<Vec<Key>> {
        slots.iter().map(|&s| key(self.type_of(s)?.0, &self.lexical(s)?)).collect()
    }

    /// Give a key the attribute its field asks for and the row does not have, when the type of the element declares it.
    fn add_attribute(&mut self, row: usize, field: &Path) -> Option<Slot> {
        let schema = self.schema;
        for alternative in &field.alternatives {
            let Some(test) = &alternative.attribute else { continue };
            // The element the attribute is put on: what the steps of this alternative lead to.
            let elements = Path { alternatives: vec![PathAlternative { attribute: None, ..alternative.clone() }] };
            let Some(&(number, _)) = self.reached(row, &elements).first() else { continue };
            let Some((_, type_id)) = self.nodes.get(number).and_then(|n| n.node.declared) else { continue };
            let Some(TypeKind::Complex(complex)) = schema.type_entry(type_id).map(|t| &t.kind) else { continue };
            let Some((usage, attribute)) =
                complex.attributes.iter().find_map(|u| schema.attribute(u.attribute).filter(|a| test.matches(&a.name)).map(|a| (u, a)))
            else {
                continue;
            };
            let constraint = usage.value_constraint.as_ref().or(attribute.value_constraint.as_ref());
            let value = match constraint {
                Some(c) => c.lexical.clone(),
                None => self.values.make(&attribute.type_, &attribute.name.local)?,
            };
            let own = self.nodes.get(number).map_or(0, |n| n.node.attributes.len());
            let added = self.changes.added.entry(number).or_default();
            added.push((attribute.name.clone(), value));
            return Some(Slot { node: number, part: Part::Attribute(own + added.len() - 1) });
        }
        None
    }

    /// A field selects one node: more are left out where they may be.
    fn single(&mut self, mut slots: Vec<Slot>) -> Vec<Slot> {
        while slots.len() > 1 {
            let Some(&last) = slots.last() else { break };
            let gone = match last.part {
                Part::Text => self.remove(last.node),
                Part::Attribute(_) => self.type_of(last).is_some_and(|(_, _, optional)| optional) && self.changes.removed_attributes.insert(last),
            };
            if !gone {
                break;
            }
            slots.pop();
        }
        slots
    }

    /// The `unique` or `key` of one context: each row's values unlike those of the rows before it.
    fn distinct(&mut self, instance: Instance) {
        let schema = self.schema;
        let (context, id) = instance;
        let Some(constraint) = schema.constraints.get(id.0) else { return };
        let Some(paths) = &constraint.paths else { return };
        if self.removed(context) {
            return;
        }
        let name = &constraint.name.local;
        let mut selected: Vec<usize> = self.reached(context, &paths.selector).into_iter().map(|(n, _)| n).collect();
        selected.dedup();
        for row in selected {
            if self.removed(row) {
                continue;
            }
            let mut slots = Vec::with_capacity(paths.fields.len());
            for field in &paths.fields {
                let found = self.slots(row, field);
                let found = self.single(found);
                match found.as_slice() {
                    [one] => slots.push(*one),
                    [] if constraint.kind == IdentityKind::Key => slots.extend(self.add_attribute(row, field)),
                    [] => {}
                    _ => self.problem(format!("A field of '{name}' selects more than one node.")),
                }
            }
            if slots.len() < paths.fields.len() {
                if constraint.kind == IdentityKind::Key && !self.remove(row) {
                    self.problem(format!("The key '{name}' has a field that is missing."));
                }
                continue;
            }
            let Some(mut tuple) = self.tuple(&slots) else { continue };
            if self.taken.get(&instance).is_some_and(|t| t.contains_key(&tuple)) {
                match self.another(instance, &slots) {
                    Some(changed) => tuple = changed,
                    None if self.remove(row) => continue,
                    None => self.problem(format!("The values of '{name}' could not all be made different.")),
                }
            }
            self.used.extend(tuple.iter().cloned());
            *self.taken.entry(instance).or_default().entry(tuple).or_insert(0) += 1;
            let rows = self.rows.entry(instance).or_default();
            for &slot in &slots {
                self.rows_of.entry(slot).or_default().push((instance, rows.len()));
            }
            rows.push((row, slots));
        }
    }

    /// Change one field of a row so that no row of this context has its values, the last field that may change first; the values of
    /// the row then. A value no key has anywhere is preferred (a reference from above tells them apart); when the type has no more of
    /// those, one that only this context does not have will do.
    fn another(&mut self, instance: Instance, slots: &[Slot]) -> Option<Vec<Key>> {
        for unused in [true, false] {
            for (field, &slot) in slots.iter().enumerate().rev() {
                // A slot that is part of a constraint looked at before keeps its value: changing it could break that one.
                if self.rows_of.contains_key(&slot) {
                    continue;
                }
                let Some((ty, false, _)) = self.type_of(slot) else { continue };
                let hint = match self.attribute_name(slot) {
                    Some(name) => name.local,
                    None => self.nodes.get(slot.node).map(|n| n.node.name.local.clone()).unwrap_or_default(),
                };
                let from = if unused { self.tried.get(&(instance.1, field)).copied().unwrap_or(0) } else { 0 };
                let before = self.changes.values.get(&slot).cloned();
                for n in from.saturating_add(1)..=from.saturating_add(MAX_TRIES) {
                    self.work = self.work.saturating_add(1);
                    if self.work > MAX_WORK {
                        break;
                    }
                    let Some(candidates) = self.values.distinct(ty, &hint, n) else { break };
                    for candidate in candidates {
                        if !key(ty, &candidate).is_some_and(|k| !unused || !self.used.contains(&k)) {
                            continue;
                        }
                        self.changes.values.insert(slot, candidate);
                        if let Some(tuple) = self.tuple(slots)
                            && !self.taken.get(&instance).is_some_and(|t| t.contains_key(&tuple))
                        {
                            if unused {
                                self.tried.insert((instance.1, field), n);
                            }
                            return Some(tuple);
                        }
                    }
                }
                match before {
                    Some(value) => self.changes.values.insert(slot, value),
                    None => self.changes.values.remove(&slot),
                };
            }
        }
        None
    }

    /// The `keyref` of one context: each row's values those of a row of the key it refers to, in this context or below it.
    fn refer(&mut self, instance: Instance) {
        let schema = self.schema;
        let (context, id) = instance;
        let Some(constraint) = schema.constraints.get(id.0) else { return };
        let (Some(paths), Some(refer)) = (&constraint.paths, constraint.refer) else { return };
        if self.removed(context) {
            return;
        }
        let name = &constraint.name.local;
        // The key's rows: their values and as they are written.
        let end = self.nodes.get(context).map_or(context, |n| n.end);
        let mut table: Vec<(Vec<Key>, Vec<String>)> = Vec::new();
        let mut known: HashSet<Vec<Key>> = HashSet::new();
        for at in context..end {
            for (row, slots) in self.rows.get(&(at, refer)).into_iter().flatten() {
                if self.removed(*row) {
                    continue;
                }
                let written: Option<Vec<String>> = slots.iter().map(|&s| self.lexical(s)).collect();
                if let (Some(tuple), Some(written)) = (self.tuple(slots), written)
                    && known.insert(tuple.clone())
                {
                    table.push((tuple, written));
                }
            }
        }
        let mut selected: Vec<usize> = self.reached(context, &paths.selector).into_iter().map(|(n, _)| n).collect();
        selected.dedup();
        for row in selected {
            if self.removed(row) {
                continue;
            }
            let mut slots = Vec::with_capacity(paths.fields.len());
            for field in &paths.fields {
                let found = self.slots(row, field);
                match self.single(found).as_slice() {
                    [one] => slots.push(*one),
                    [] => {}
                    _ => self.problem(format!("A field of '{name}' selects more than one node.")),
                }
            }
            // A row with a field missing refers to nothing.
            if slots.len() < paths.fields.len() {
                continue;
            }
            if self.tuple(&slots).is_some_and(|t| known.contains(&t)) {
                continue;
            }
            if self.point(&slots, &table) {
                continue;
            }
            // Leave the reference out: an attribute that may be, or the whole row.
            let optional = slots.iter().copied().find(|&s| matches!(s.part, Part::Attribute(_)) && self.type_of(s).is_some_and(|t| t.2));
            match optional {
                Some(slot) => {
                    self.changes.removed_attributes.insert(slot);
                }
                None if self.remove(row) => {}
                None => self.problem(format!("'{name}' refers to a key, and the document has none it can name.")),
            }
        }
    }

    /// Write the values of one of the keys of `table` into the fields of a reference. False when none fits them.
    fn point(&mut self, slots: &[Slot], table: &[(Vec<Key>, Vec<String>)]) -> bool {
        for offset in 0..table.len().min(MAX_TRIES) {
            let Some((wanted, written)) = table.get(self.turn.wrapping_add(offset) % table.len()) else { continue };
            let fits = slots.iter().zip(wanted).zip(written).all(|((&slot, wanted), written)| {
                self.type_of(slot).is_some_and(|(ty, fixed, _)| key(ty, written).as_ref() == Some(wanted) && !fixed)
            });
            if !fits || !self.stays_distinct(slots, written) {
                continue;
            }
            for (&slot, value) in slots.iter().zip(written) {
                self.changes.values.insert(slot, value.clone());
            }
            self.turn = self.turn.wrapping_add(1);
            return true;
        }
        false
    }

    /// Writing `written` into `slots` keeps every `unique` and `key` those slots are part of; if so, their values are noted as changed.
    fn stays_distinct(&mut self, slots: &[Slot], written: &[String]) -> bool {
        let mut touched: Vec<(Instance, usize)> = slots.iter().filter_map(|s| self.rows_of.get(s)).flatten().copied().collect();
        touched.sort_by_key(|((context, id), row)| (*context, id.0, *row));
        touched.dedup();
        let mut moves: Vec<(Instance, Vec<Key>, Vec<Key>)> = Vec::new();
        for (instance, index) in touched {
            let Some((_, row)) = self.rows.get(&instance).and_then(|r| r.get(index)) else { continue };
            let Some(old) = self.tuple(row) else { return false };
            let new: Option<Vec<Key>> = row
                .iter()
                .map(|&field| match slots.iter().position(|&s| s == field) {
                    Some(i) => key(self.type_of(field)?.0, written.get(i)?),
                    None => key(self.type_of(field)?.0, &self.lexical(field)?),
                })
                .collect();
            let Some(new) = new else { return false };
            if new != old && self.taken.get(&instance).is_some_and(|t| t.get(&new).is_some_and(|&n| n > 0)) {
                return false;
            }
            moves.push((instance, old, new));
        }
        for (instance, old, new) in moves {
            let taken = self.taken.entry(instance).or_default();
            if let Some(count) = taken.get_mut(&old) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    taken.remove(&old);
                }
            }
            *taken.entry(new).or_insert(0) += 1;
        }
        true
    }
}

/// The value `text` is of `ty`, as it is compared.
fn key(ty: &SimpleType, text: &str) -> Option<Key> {
    let value = ty.validate(text, &NoNamespaces).ok()?;
    Some((discriminant(&value), value.canonical()))
}
