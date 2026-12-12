//! XSD 1.1 `xs:override` (Structures 1.1 §4.2.5 and the transformation of §F.2): a child of an override replaces the definition of the
//! same kind and name in every document of the override's target set: the document it points to and, through their includes and
//! overrides (not their imports or redefinitions), the documents those reach. An override reached through another override gives way to
//! it, so the outermost wins. A child that replaces nothing is not a component. The replacement is built where it is written (its
//! document's namespaces and positions; the defaults of that document rather than those of the overridden one).

use std::collections::{HashMap, VecDeque};

use super::*;

/// What a definition is: the name of its element (a simple and a complex type do not replace each other) and its name.
pub(super) type ComponentKey = (&'static str, QName);

/// For each document, the replacements the overrides that reach it make: the key of a definition and the place of the replacement.
pub(super) type Replacements = Vec<HashMap<ComponentKey, Place>>;

impl<'a> Builder<'a> {
    /// The key of the top-level definition `item` of document `doc`, if it is one with a name.
    pub(super) fn component_key(&self, doc: usize, item: &Item) -> Option<ComponentKey> {
        let (kind, name) = match item {
            Item::SimpleType(d) => ("simpleType", d.name.as_deref()?),
            Item::ComplexType(d) => ("complexType", d.name.as_deref()?),
            Item::Group(d) => ("group", d.name.as_deref()?),
            Item::AttributeGroup(d) => ("attributeGroup", d.name.as_deref()?),
            Item::Element(d) => ("element", d.name.as_deref()?),
            Item::Attribute(d) => ("attribute", d.name.as_deref()?),
            Item::Notation(d) => ("notation", d.name.as_deref()?),
            Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) => return None,
        };
        Some((kind, self.named(doc, name)))
    }

    /// The replacements for every document. A work list from the root: a document whose replacements grew passes them on, so each
    /// document is looked at no more often than its replacements grow (bounded by the children of all overrides).
    pub(super) fn override_replacements(&self) -> Replacements {
        let docs = &self.docs.list;
        let mut out: Replacements = vec![HashMap::new(); docs.len()];
        if docs.iter().all(|d| d.overrides.is_empty()) {
            return out;
        }
        let mut queue: VecDeque<usize> = (0..docs.len()).collect();
        let mut queued: Vec<bool> = vec![true; docs.len()];
        while let Some(doc) = queue.pop_front() {
            if let Some(flag) = queued.get_mut(doc) {
                *flag = false;
            }
            let Some(loaded) = docs.get(doc) else { continue };
            let inherited = out.get(doc).cloned().unwrap_or_default();
            let mut passes: Vec<(usize, HashMap<ComponentKey, Place>)> = Vec::new();
            for &(item_index, target) in &loaded.overrides {
                let Some(Item::Override(o)) = loaded.document.items.get(item_index) else { continue };
                // What reaches this document first, then the override's own children (§F.2 clause 4).
                let mut given = inherited.clone();
                for (inner, child) in o.items.iter().enumerate() {
                    if let Some(key) = self.component_key(doc, child) {
                        given.entry(key).or_insert((doc, item_index, Some(inner)));
                    }
                }
                passes.push((target, given));
            }
            // An include of an overridden document is overridden the same way (clause 3); a redefinition or an import is not.
            if !inherited.is_empty() {
                for &target in &loaded.includes {
                    let other = loaded.redefines.iter().chain(&loaded.overrides).any(|&(_, t)| t == target);
                    if !other {
                        passes.push((target, inherited.clone()));
                    }
                }
            }
            for (target, given) in passes {
                let Some(map) = out.get_mut(target) else { continue };
                let mut grew = false;
                for (key, place) in given {
                    if let std::collections::hash_map::Entry::Vacant(free) = map.entry(key) {
                        free.insert(place);
                        grew = true;
                    }
                }
                if grew
                    && let Some(flag) = queued.get_mut(target)
                    && !*flag
                {
                    *flag = true;
                    queue.push_back(target);
                }
            }
        }
        out
    }

    /// The definition that stands for `item` (at `place` in `doc`): its replacement, with the document it is written in, or itself.
    pub(super) fn standing(&self, replacements: &Replacements, doc: usize, place: Place, item: &'a Item) -> (usize, Place, &'a Item) {
        let replacement = replacements
            .get(doc)
            .filter(|map| !map.is_empty())
            .and_then(|map| map.get(&self.component_key(doc, item)?))
            .and_then(|&at| Some((at.0, at, self.item(at)?)));
        replacement.unwrap_or((doc, place, item))
    }
}

/// The span of a top-level definition.
pub(super) fn span_of(item: &Item) -> Option<Range<usize>> {
    Some(match item {
        Item::SimpleType(d) => d.span.clone(),
        Item::ComplexType(d) => d.span.clone(),
        Item::Group(d) => d.span.clone(),
        Item::AttributeGroup(d) => d.span.clone(),
        Item::Element(d) => d.span.clone(),
        Item::Attribute(d) => d.span.clone(),
        Item::Notation(d) => d.span.clone(),
        Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) => return None,
    })
}

impl<'a> Builder<'a> {
    /// The document whose defaults (`elementFormDefault`, `blockDefault`, `defaultOpenContent`, `defaultAttributes`, …) apply to what is
    /// written at `at` in `doc`: the overridden document for what an override put in its place (the replacement is copied into it,
    /// §F.2), else `doc` itself.
    pub(super) fn context_doc(&self, doc: usize, at: usize) -> usize {
        self.override_contexts.iter().find(|(source, span, _)| *source == doc && span.contains(&at)).map_or(doc, |(_, _, context)| *context)
    }

    /// The schema document whose defaults apply to what is written at `at` in `doc`.
    pub(super) fn defaults(&self, doc: usize, at: usize) -> Option<&'a SchemaDocument> {
        self.document(self.context_doc(doc, at)).map(|d| &d.document)
    }
}

impl Builder<'_> {
    /// Two children of one override that define the same component are two definitions of it.
    pub(super) fn check_override(&mut self, doc: usize, o: &Redefine) {
        let mut seen = std::collections::HashSet::new();
        for child in &o.items {
            let Some(key) = self.component_key(doc, child) else { continue };
            if !seen.insert(key.clone())
                && let Some(span) = name_span_of(child)
            {
                self.report(doc, Code::XsdDuplicateComponent, span, &[key.0, &key.1.to_string()]);
            }
        }
    }
}

fn name_span_of(item: &Item) -> Option<Range<usize>> {
    Some(match item {
        Item::SimpleType(d) => d.name_span.clone(),
        Item::ComplexType(d) => d.name_span.clone(),
        Item::Group(d) => d.name_span.clone(),
        Item::AttributeGroup(d) => d.name_span.clone(),
        Item::Element(d) => d.name_span.clone(),
        Item::Attribute(d) => d.name_span.clone(),
        Item::Notation(d) => d.name_span.clone(),
        Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) => return None,
    })
}
