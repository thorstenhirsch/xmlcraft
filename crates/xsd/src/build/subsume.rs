//! "Content type restricts" of XML Schema 1.1 (Structures §3.4.6.4): a type derived by restriction takes no run of elements its base
//! does not take, and takes each element in a way the base's way subsumes (§3.4.6.5). It asks what the content models do, not how
//! their particles are written, so it replaces Particle Valid (Restriction) of XSD 1.0 (`restriction.rs`) and is run on the compiled
//! models.
//!
//! The two models are read side by side over every name that can tell them apart: the names they mention and one made-up name in each
//! namespace they mention (and one in a namespace they do not). The read is bounded as the 1.0 check is, and what it did not get to
//! is taken to be valid.

use std::collections::{BTreeSet, HashSet, VecDeque};

use xmlcraft_grammar::Name;

use super::restriction::{Checker, Fail, MAX_STEPS, not};
use crate::compile::{ContentModel, Symbol, same_type_tables};
use crate::model::{DerivationMethod, ProcessContents, QName};
use crate::schema::{ContentType, ElementId, NamespaceSet, Schema, TypeId, TypeKind, Wildcard};

/// A namespace no schema is about, for the names nothing mentions.
const ELSEWHERE: &str = "urn:xmlcraft:some-other-namespace";
/// A local name no element has.
const UNNAMED: &str = "\u{1}";
/// How many pairs of places in the two models one comparison keeps, which bounds its memory (a large count has as many places as
/// it counts).
const MAX_STATES: usize = 20_000;
/// How many global elements are told apart for a wildcard that leaves out the declared ones.
const MAX_DECLARED: usize = 2_000;

/// How an element is taken: by a declaration, or by a wildcard that only says how to look at it (the ·default binding·).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    Declared(ElementId),
    Keyword(ProcessContents),
}

fn name_of(name: &QName) -> Name {
    Name { namespace: name.namespace.clone(), local: name.local.clone() }
}

fn shown(name: &Name) -> String {
    if name.local == UNNAMED {
        return match name.namespace.as_deref() {
            None => "an element of no namespace".to_owned(),
            Some(ELSEWHERE) => "an element of another namespace".to_owned(),
            Some(namespace) => format!("an element of the namespace '{namespace}'"),
        };
    }
    match &name.namespace {
        Some(namespace) => format!("the element '{{{namespace}}}{}'", name.local),
        None => format!("the element '{}'", name.local),
    }
}

impl Checker<'_> {
    fn binding(&self, symbol: &Symbol, name: &Name) -> Binding {
        match symbol {
            Symbol::Element(id) => Binding::Declared(*id),
            Symbol::Wildcard(w) => {
                let declared = self.schema.element_by_name(&QName { namespace: name.namespace.clone(), local: name.local.clone() });
                match declared {
                    Some(id) if w.process_contents != ProcessContents::Skip => Binding::Declared(id),
                    _ => Binding::Keyword(w.process_contents),
                }
            }
        }
    }

    /// Default binding subsumption: may the base take as `g` what the restriction takes as `s`?
    fn binding_subsumes(&self, g: Binding, s: Binding) -> Result<(), String> {
        match (g, s) {
            (Binding::Keyword(ProcessContents::Skip), _) => Ok(()),
            (Binding::Keyword(ProcessContents::Lax), Binding::Keyword(ProcessContents::Skip)) => {
                Err("is not looked at, where the base validates it when it can".to_owned())
            }
            (Binding::Keyword(ProcessContents::Lax), _) => Ok(()),
            // A declaration of its own is as strict as asking for one.
            (Binding::Keyword(ProcessContents::Strict), Binding::Keyword(ProcessContents::Strict) | Binding::Declared(_)) => Ok(()),
            (Binding::Keyword(ProcessContents::Strict), Binding::Keyword(_)) => {
                Err("is validated less strictly than by the base's wildcard".to_owned())
            }
            (Binding::Declared(_), Binding::Keyword(_)) => Err("is let in by a wildcard, where the base declares it".to_owned()),
            (Binding::Declared(g), Binding::Declared(s)) => self.declaration_subsumes(g, s),
        }
    }

    fn declaration_subsumes(&self, g: ElementId, s: ElementId) -> Result<(), String> {
        if g == s {
            return Ok(());
        }
        let (Some(base), Some(own)) = (self.schema.element(g), self.schema.element(s)) else { return Ok(()) };
        if own.nillable && !base.nillable {
            return Err("is nillable, where the base's is not".to_owned());
        }
        if let Some(fixed) = base.value_constraint.as_ref().filter(|v| v.fixed)
            && !own.value_constraint.as_ref().is_some_and(|v| v.fixed && v.value.equals(&fixed.value))
        {
            return Err(format!("does not have the fixed value '{}' of the base", fixed.lexical));
        }
        if base.identity_constraints.iter().any(|c| !own.identity_constraints.contains(c)) {
            return Err("has not all the identity constraints of the base's".to_owned());
        }
        let (b, o) = (base.block, own.block);
        if (b.extension && !o.extension) || (b.restriction && !o.restriction) || (b.substitution && !o.substitution) {
            return Err("blocks less than the base's".to_owned());
        }
        if !self.type_restricts(own.type_id, base.type_id) {
            return Err("has a type that is not derived by restriction from the type of the base's".to_owned());
        }
        if !same_type_tables(base.type_table.as_ref(), own.type_table.as_ref()) {
            return Err("does not choose its type the way the base's does".to_owned());
        }
        Ok(())
    }

    /// Every name the two models can tell apart.
    fn letters(&self, models: [&ContentModel; 2]) -> Vec<Name> {
        let mut names: BTreeSet<Name> = BTreeSet::new();
        let mut namespaces: BTreeSet<Option<String>> = BTreeSet::from([None, Some(ELSEWHERE.to_owned())]);
        let mut all_declared = false;
        for symbol in models.iter().flat_map(|m| m.symbols()) {
            match symbol {
                Symbol::Element(id) => {
                    if let Some(element) = self.schema.element(*id) {
                        namespaces.insert(element.name.namespace.clone());
                        names.insert(name_of(&element.name));
                    }
                }
                Symbol::Wildcard(Wildcard { constraint, not_names, not_defined, .. }) => {
                    if let NamespaceSet::Not(list) | NamespaceSet::List(list) = constraint {
                        namespaces.extend(list.iter().cloned());
                    }
                    for name in not_names {
                        namespaces.insert(name.namespace.clone());
                        names.insert(name_of(name));
                    }
                    all_declared |= *not_defined;
                }
            }
        }
        if all_declared {
            // Which names are taken first does not matter to the bound, but the report should not change from run to run.
            let mut declared: Vec<Name> = self.schema.global_elements.keys().map(name_of).collect();
            declared.sort();
            names.extend(declared.into_iter().take(MAX_DECLARED));
        }
        names.extend(namespaces.into_iter().map(|namespace| Name { namespace, local: UNNAMED.to_owned() }));
        names.into_iter().collect()
    }

    /// Does the content of the type `derived` restrict that of `base`? Both have compiled content models, or nothing is said.
    pub(super) fn content_model_restricts(&mut self, derived: TypeId, base: TypeId) -> Result<(), Fail> {
        let schema = self.schema;
        let (Some(r), Some(b)) = (schema.content_model(derived), schema.content_model(base)) else { return Ok(()) };
        let letters = self.letters([r, b]);
        let start = (r.start(), b.start());
        let mut seen = HashSet::from([start.clone()]);
        let mut queue = VecDeque::from([start]);
        while let Some((rs, bs)) = queue.pop_front() {
            // A count that was given up lets in more than the model says, which proves nothing.
            if !rs.is_exact() || !bs.is_exact() {
                return Err(Fail::Limit);
            }
            if r.is_accepting(&rs) && !b.is_accepting(&bs) {
                return Err(not("its content can end where that of the base cannot".to_owned()));
            }
            let next = r.expected(&rs);
            for name in &letters {
                self.steps = self.steps.saturating_add(1);
                if self.steps > MAX_STEPS {
                    return Err(Fail::Limit);
                }
                // Only what could come here is read.
                let may_come = next.iter().any(|n| match n.symbol {
                    Symbol::Element(id) => schema.element(*id).is_some_and(|e| e.name.local == name.local && e.name.namespace == name.namespace),
                    Symbol::Wildcard(_) => true,
                });
                if !may_come {
                    continue;
                }
                let Some((r_next, r_symbol)) = r.step(&rs, name) else { continue };
                let Some((b_next, b_symbol)) = b.step(&bs, name) else {
                    return Err(not(format!("{} may come where the base does not allow it", shown(name))));
                };
                if let Err(why) = self.binding_subsumes(self.binding(b_symbol, name), self.binding(r_symbol, name)) {
                    return Err(not(format!("{} {why}", shown(name))));
                }
                let pair = (r_next, b_next);
                if !seen.contains(&pair) {
                    if seen.len() >= MAX_STATES {
                        return Err(Fail::Limit);
                    }
                    seen.insert(pair.clone());
                    queue.push_back(pair);
                }
            }
        }
        Ok(())
    }
}

/// The complex types of `schema` derived by restriction whose content is not a restriction of their base's: each with why. `skip`
/// says a base is not to be compared with (it could not be built).
pub(super) fn check(schema: &Schema, skip: impl Fn(TypeId) -> bool) -> Vec<(TypeId, String)> {
    let mut checker = Checker::new(schema);
    let mut problems = Vec::new();
    let has_elements = |id: TypeId| match schema.types.get(id.0).map(|t| &t.kind) {
        Some(TypeKind::Complex(c)) => matches!(c.content, ContentType::ElementOnly(_) | ContentType::Mixed(_)),
        _ => false,
    };
    for index in schema.builtin_count..schema.types.len() {
        let derived = TypeId(index);
        let Some((base, DerivationMethod::Restriction)) = schema.types.get(index).and_then(|t| t.base.zip(t.derivation)) else { continue };
        // Anything restricts the ur-type.
        if base == TypeId(0) || !has_elements(derived) || !has_elements(base) || skip(base) {
            continue;
        }
        if let Err(Fail::Not(why)) = checker.content_model_restricts(derived, base) {
            problems.push((derived, why));
        }
    }
    problems
}
