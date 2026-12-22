//! Derivation Valid (Restriction, Complex) (XML Schema 1.0 Structures §3.4.6, derivation-ok-restriction 2–5) and Particle Valid
//! (Restriction) (§3.9.6): a complex type derived by restriction must allow no more than its base. Its attributes must be those of the
//! base or ones the base's wildcard lets in, with types derived from the base's, required where the base requires them and fixed where
//! the base fixes them; its wildcard must be a subset of the base's; and its content must be a restriction of the base's content, which
//! for element content means that its particle is a restriction of the base's particle by the table of §3.9.6 (NameAndTypeOK,
//! NSCompat, NSSubset, NSRecurseCheckCardinality, Recurse, RecurseLax, RecurseUnordered, MapAndSum, RecurseAsIfGroup), after the
//! pointless groups are taken out and the heads of substitution groups are read as a choice of the group (§3.9.6 clause 2).
//!
//! The same rules check that a redefining group or attribute group that does not refer to itself is a restriction of the original
//! (src-redefine 6.2 and 7.2), and that the type of a member of a substitution group comes from the head's type in ways the head's
//! `final` allows (e-props-correct 4).
//!
//! The check is bounded: particles nested deeper than [`MAX_NESTING`] or more than [`MAX_STEPS`] comparisons in one schema end it, and
//! what was not compared then is taken to be valid.

use std::collections::HashMap;

use super::*;
use crate::schema::{self as s_decl, NamespaceSet};
use xmlcraft_datatypes::XsdVersion;

/// How deep the particles compared may be nested.
const MAX_NESTING: usize = 256;
/// How many particles one schema may normalize and compare.
pub(super) const MAX_STEPS: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupKind {
    Sequence,
    Choice,
    All,
}

/// A particle as the restriction rules see it: groups that are pointless taken out, and the head of a substitution group with members
/// written as a choice of the group.
#[derive(Clone, Debug)]
struct P {
    min: u32,
    max: Option<u32>,
    term: T,
}

#[derive(Clone, Debug)]
enum T {
    Element(ElementId),
    Wildcard(SWildcard),
    Group(GroupKind, Vec<P>),
}

/// Why a comparison ended without a verdict of valid.
#[derive(Debug)]
pub(super) enum Fail {
    /// Not a restriction, and why.
    Not(String),
    /// The bounds of the check were reached.
    Limit,
}

pub(super) fn not(why: String) -> Fail {
    Fail::Not(why)
}

fn range(min: u64, max: Option<u64>) -> String {
    match max {
        Some(max) if max == min => format!("exactly {min}"),
        Some(max) => format!("{min} to {max}"),
        None => format!("{min} or more"),
    }
}

/// Occurrence Range OK: is `(min, max)` within `(base_min, base_max)`?
fn range_ok(min: u64, max: Option<u64>, base_min: u64, base_max: Option<u64>) -> bool {
    min >= base_min
        && match (max, base_max) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(m), Some(b)) => m <= b,
        }
}

fn wide(max: Option<u32>) -> Option<u64> {
    max.map(u64::from)
}

/// How strictly a wildcard has what it lets in validated (strict over lax over skip).
pub(super) fn strength(p: ProcessContents) -> u8 {
    match p {
        ProcessContents::Strict => 2,
        ProcessContents::Lax => 1,
        ProcessContents::Skip => 0,
    }
}

/// Does every namespace `sub` allows, `sup` allow too?
fn namespace_subset(sub: &NamespaceSet, sup: &NamespaceSet) -> bool {
    match (sub, sup) {
        (_, NamespaceSet::Any) => true,
        (NamespaceSet::Any, _) => false,
        (NamespaceSet::Not(a), NamespaceSet::Not(b)) => b.iter().all(|n| a.contains(n)),
        (NamespaceSet::Not(_), NamespaceSet::List(_)) => false,
        (NamespaceSet::List(list), sup) => list.iter().all(|n| sup.allows(n.as_deref())),
    }
}

/// Wildcard Subset (XSD 1.1 §3.10.6.2): `sub` allows no namespace `sup` does not, and leaves out every name `sup` leaves out (a name of
/// `sup`'s `notQName` is not allowed by `sub`; `##defined` and `##definedSibling` of `sup` are in `sub` too). XSD 1.0 wildcards leave
/// out no names, so for them this is the subset of the namespaces.
pub(super) fn wildcard_subset(sub: &s_decl::Wildcard, sup: &s_decl::Wildcard) -> bool {
    namespace_subset(&sub.constraint, &sup.constraint)
        && sup.not_names.iter().all(|n| !sub.allows_name(n))
        && (!sup.not_defined || sub.not_defined)
        && (!sup.not_sibling || sub.not_sibling)
}

/// The rules of restriction over the components of a schema.
pub(super) struct Checker<'s> {
    pub(super) schema: &'s Schema,
    /// The direct members of each substitution group.
    members: HashMap<ElementId, Vec<ElementId>>,
    pub(super) steps: usize,
}

impl<'s> Checker<'s> {
    pub(super) fn new(schema: &'s Schema) -> Self {
        let mut members: HashMap<ElementId, Vec<ElementId>> = HashMap::new();
        for (index, element) in schema.elements.iter().enumerate() {
            if let Some(head) = element.substitution_group {
                members.entry(head).or_default().push(ElementId(index));
            }
        }
        Self { schema, members, steps: 0 }
    }

    fn element_name(&self, id: ElementId) -> String {
        self.schema.element(id).map_or_else(String::new, |e| e.name.to_string())
    }

    /// The head and every element in its substitution group, at any depth.
    fn group_of(&self, head: ElementId) -> Vec<ElementId> {
        let mut out = vec![head];
        let mut seen = HashSet::from([head]);
        let mut queue = vec![head];
        while let Some(at) = queue.pop() {
            for &member in self.members.get(&at).map(Vec::as_slice).unwrap_or_default() {
                if seen.insert(member) {
                    out.push(member);
                    queue.push(member);
                }
            }
        }
        out
    }

    /// The particle `p` with the pointless groups taken out (§3.9.6 clause 2.2): an empty group, a group of one particle that occurs
    /// once, and a sequence in a sequence or a choice in a choice that occurs once (its particles take its place).
    fn normal(&mut self, p: &SParticle, depth: usize) -> Result<P, Fail> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_STEPS || depth > MAX_NESTING {
            return Err(Fail::Limit);
        }
        let (kind, children) = match &p.term {
            STerm::Element(id) => {
                let group = self.group_of(*id);
                if group.len() > 1 {
                    let choice = group.into_iter().map(|e| P { min: 1, max: Some(1), term: T::Element(e) }).collect();
                    return Ok(P { min: p.min, max: p.max, term: T::Group(GroupKind::Choice, choice) });
                }
                return Ok(P { min: p.min, max: p.max, term: T::Element(*id) });
            }
            STerm::Wildcard(w) => return Ok(P { min: p.min, max: p.max, term: T::Wildcard(w.clone()) }),
            STerm::Sequence(c) => (GroupKind::Sequence, c),
            STerm::Choice(c) => (GroupKind::Choice, c),
            STerm::All(c) => (GroupKind::All, c),
        };
        let mut out = Vec::with_capacity(children.len());
        for child in children {
            let n = self.normal(child, depth.saturating_add(1))?;
            // A particle that may occur no times is no particle (§3.9.2).
            if n.max == Some(0) {
                continue;
            }
            match n.term {
                T::Group(_, ref inner) if inner.is_empty() => {}
                T::Group(k, inner) if k == kind && k != GroupKind::All && n.min == 1 && n.max == Some(1) => out.extend(inner),
                _ => out.push(n),
            }
        }
        if out.len() == 1
            && p.min == 1
            && p.max == Some(1)
            && let Some(only) = out.pop()
        {
            return Ok(only);
        }
        Ok(P { min: p.min, max: p.max, term: T::Group(kind, out) })
    }

    fn emptiable(p: &P) -> bool {
        p.min == 0
            || match &p.term {
                T::Element(_) | T::Wildcard(_) => false,
                T::Group(GroupKind::Choice, c) => c.is_empty() || c.iter().any(Self::emptiable),
                T::Group(_, c) => c.iter().all(Self::emptiable),
            }
    }

    /// The effective total range of a particle (§3.8.6): the fewest and the most elements and wildcard items it can take.
    fn total_range(p: &P) -> (u64, Option<u64>) {
        let (min, max) = (u64::from(p.min), wide(p.max));
        match &p.term {
            T::Element(_) | T::Wildcard(_) => (min, max),
            T::Group(kind, children) => {
                let ranges: Vec<(u64, Option<u64>)> = children.iter().map(Self::total_range).collect();
                let (low, high) = match kind {
                    GroupKind::Choice => {
                        (ranges.iter().map(|r| r.0).min().unwrap_or(0), ranges.iter().try_fold(0u64, |acc, r| r.1.map(|m| acc.max(m))))
                    }
                    _ => (
                        ranges.iter().fold(0u64, |acc, r| acc.saturating_add(r.0)),
                        ranges.iter().try_fold(0u64, |acc, r| r.1.map(|m| acc.saturating_add(m))),
                    ),
                };
                let total_max = match (high, max) {
                    (None, _) => None,
                    (Some(0), _) => Some(0),
                    (Some(_), None) => None,
                    (Some(h), Some(m)) => Some(h.saturating_mul(m)),
                };
                (low.saturating_mul(min), total_max)
            }
        }
    }

    /// Is the particle `r` a valid restriction of the particle `b` (Particle Valid (Restriction))?
    fn restricts(&mut self, r: &P, b: &P, depth: usize) -> Result<(), Fail> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_STEPS || depth > MAX_NESTING {
            return Err(Fail::Limit);
        }
        let deeper = depth.saturating_add(1);
        match (&r.term, &b.term) {
            (T::Element(re), T::Element(be)) => self.name_and_type(r, *re, b, *be),
            (T::Element(re), T::Wildcard(w)) => {
                if !self.schema.element(*re).is_some_and(|e| w.allows_name(&e.name)) {
                    return Err(not(format!(
                        "the element '{}' is not in a namespace the wildcard of the base allows, or has a name it leaves out",
                        self.element_name(*re)
                    )));
                }
                self.occurs(r, b, &format!("the element '{}'", self.element_name(*re)))
            }
            (T::Element(_), T::Group(kind, _)) => {
                // RecurseAsIfGroup: the element is read as a group of the base's kind that occurs once and has only it.
                let group = P { min: 1, max: Some(1), term: T::Group(*kind, vec![r.clone()]) };
                self.restricts(&group, b, deeper)
            }
            (T::Wildcard(rw), T::Wildcard(bw)) => {
                self.occurs(r, b, "the wildcard")?;
                if !wildcard_subset(rw, bw) {
                    return Err(not("the wildcard allows namespaces or names the wildcard of the base does not".to_owned()));
                }
                if strength(rw.process_contents) < strength(bw.process_contents) {
                    return Err(not("the wildcard validates less strictly than the wildcard of the base".to_owned()));
                }
                Ok(())
            }
            (T::Group(_, children), T::Wildcard(_)) => {
                // NSRecurseCheckCardinality: each particle of the group is let in by the wildcard (how often is the group's total
                // range's business, checked next), and the group takes as many items as the wildcard may.
                let any_number = P { min: 0, max: None, term: b.term.clone() };
                for child in children {
                    self.restricts(child, &any_number, deeper)?;
                }
                let (min, max) = Self::total_range(r);
                if range_ok(min, max, u64::from(b.min), wide(b.max)) {
                    Ok(())
                } else {
                    Err(not(format!(
                        "the group takes {} items where the wildcard of the base takes {}",
                        range(min, max),
                        range(u64::from(b.min), wide(b.max))
                    )))
                }
            }
            (T::Group(rk, rc), T::Group(bk, bc)) => match (rk, bk) {
                (GroupKind::All, GroupKind::All) | (GroupKind::Sequence, GroupKind::Sequence) => {
                    self.occurs(r, b, "the group")?;
                    self.recurse(rc, bc, deeper)
                }
                (GroupKind::Choice, GroupKind::Choice) => {
                    self.occurs(r, b, "the choice")?;
                    self.recurse_lax(rc, bc, deeper)
                }
                (GroupKind::Sequence, GroupKind::All) => {
                    self.occurs(r, b, "the sequence")?;
                    self.recurse_unordered(rc, bc, deeper)
                }
                (GroupKind::Sequence, GroupKind::Choice) => self.map_and_sum(r, rc, b, bc, deeper),
                _ => Err(not(format!("{} cannot restrict {}", Self::kind_name(*rk), Self::kind_name(*bk)))),
            },
            (T::Wildcard(_), _) => Err(not("a wildcard can only restrict a wildcard".to_owned())),
            (T::Group(kind, _), T::Element(be)) => {
                Err(not(format!("{} cannot restrict the element '{}'", Self::kind_name(*kind), self.element_name(*be))))
            }
        }
    }

    fn kind_name(kind: GroupKind) -> &'static str {
        match kind {
            GroupKind::Sequence => "a sequence",
            GroupKind::Choice => "a choice",
            GroupKind::All => "an all group",
        }
    }

    /// Occurrence Range OK for `r` against `b`.
    fn occurs(&self, r: &P, b: &P, what: &str) -> Result<(), Fail> {
        if range_ok(u64::from(r.min), wide(r.max), u64::from(b.min), wide(b.max)) {
            Ok(())
        } else {
            Err(not(format!(
                "{what} occurs {} times where the base allows {}",
                range(u64::from(r.min), wide(r.max)),
                range(u64::from(b.min), wide(b.max))
            )))
        }
    }

    /// Recurse: the particles map in order onto the base's, and the base's particles that nothing maps to can be left out.
    fn recurse(&mut self, rc: &[P], bc: &[P], depth: usize) -> Result<(), Fail> {
        let mut at = 0usize;
        for r in rc {
            let mut first_reason = None;
            loop {
                let Some(b) = bc.get(at) else {
                    return Err(first_reason.unwrap_or_else(|| not("a particle has nothing in the base to restrict".to_owned())));
                };
                at = at.saturating_add(1);
                match self.restricts(r, b, depth) {
                    Ok(()) => break,
                    Err(Fail::Limit) => return Err(Fail::Limit),
                    Err(Fail::Not(why)) if Self::emptiable(b) => {
                        first_reason.get_or_insert(Fail::Not(why));
                    }
                    Err(fail) => return Err(fail),
                }
            }
        }
        if bc.get(at..).unwrap_or_default().iter().all(Self::emptiable) {
            Ok(())
        } else {
            Err(not("a particle of the base that cannot be left out is missing".to_owned()))
        }
    }

    /// RecurseLax: the particles of a choice map in order onto those of the base's choice.
    fn recurse_lax(&mut self, rc: &[P], bc: &[P], depth: usize) -> Result<(), Fail> {
        let mut at = 0usize;
        for r in rc {
            let mut first_reason = None;
            loop {
                let Some(b) = bc.get(at) else {
                    return Err(
                        first_reason.unwrap_or_else(|| not("a particle of the choice has nothing in the base's choice to restrict".to_owned()))
                    );
                };
                at = at.saturating_add(1);
                match self.restricts(r, b, depth) {
                    Ok(()) => break,
                    Err(Fail::Limit) => return Err(Fail::Limit),
                    Err(fail) => {
                        first_reason.get_or_insert(fail);
                    }
                }
            }
        }
        Ok(())
    }

    /// RecurseUnordered: a sequence restricts an all group when each of its particles restricts a different particle of the group and
    /// the group's other particles can be left out.
    fn recurse_unordered(&mut self, rc: &[P], bc: &[P], depth: usize) -> Result<(), Fail> {
        let mut taken = vec![false; bc.len()];
        for r in rc {
            let mut found = false;
            let mut first_reason = None;
            for (index, b) in bc.iter().enumerate() {
                if taken.get(index).copied().unwrap_or(true) {
                    continue;
                }
                match self.restricts(r, b, depth) {
                    Ok(()) => {
                        if let Some(slot) = taken.get_mut(index) {
                            *slot = true;
                        }
                        found = true;
                        break;
                    }
                    Err(Fail::Limit) => return Err(Fail::Limit),
                    Err(fail) => {
                        first_reason.get_or_insert(fail);
                    }
                }
            }
            if !found {
                return Err(first_reason.unwrap_or_else(|| not("a particle has nothing in the base's all group to restrict".to_owned())));
            }
        }
        if bc.iter().zip(&taken).all(|(b, taken)| *taken || Self::emptiable(b)) {
            Ok(())
        } else {
            Err(not("a particle of the base's all group that cannot be left out is missing".to_owned()))
        }
    }

    /// MapAndSum: a sequence restricts a choice when each of its particles restricts one of the choice's, and the sequence, as many
    /// times as it has particles, occurs as often as the choice may.
    fn map_and_sum(&mut self, r: &P, rc: &[P], b: &P, bc: &[P], depth: usize) -> Result<(), Fail> {
        for child in rc {
            let mut found = false;
            let mut first_reason = None;
            for option in bc {
                match self.restricts(child, option, depth) {
                    Ok(()) => {
                        found = true;
                        break;
                    }
                    Err(Fail::Limit) => return Err(Fail::Limit),
                    Err(fail) => {
                        first_reason.get_or_insert(fail);
                    }
                }
            }
            if !found {
                return Err(first_reason.unwrap_or_else(|| not("a particle of the sequence restricts nothing in the base's choice".to_owned())));
            }
        }
        let count = u64::try_from(rc.len()).unwrap_or(u64::MAX);
        let min = u64::from(r.min).saturating_mul(count);
        let max = wide(r.max).map(|m| m.saturating_mul(count));
        if range_ok(min, max, u64::from(b.min), wide(b.max)) {
            Ok(())
        } else {
            Err(not(format!(
                "the sequence takes {} particles of the choice where the base allows {}",
                range(min, max),
                range(u64::from(b.min), wide(b.max))
            )))
        }
    }

    /// NameAndTypeOK: an element restricts an element of the same name whose declaration it narrows.
    fn name_and_type(&self, r: &P, re: ElementId, b: &P, be: ElementId) -> Result<(), Fail> {
        let (Some(rd), Some(bd)) = (self.schema.element(re), self.schema.element(be)) else { return Ok(()) };
        let shown = format!("the element '{}'", rd.name);
        if rd.name != bd.name {
            return Err(not(format!("{shown} is not the element '{}' of the base", bd.name)));
        }
        self.occurs(r, b, &shown)?;
        if re == be {
            return Ok(());
        }
        if rd.nillable && !bd.nillable {
            return Err(not(format!("{shown} is nillable where the base's is not")));
        }
        if let Some(fixed) = bd.value_constraint.as_ref().filter(|v| v.fixed) {
            let same = rd.value_constraint.as_ref().is_some_and(|v| v.fixed && v.value.equals(&fixed.value));
            if !same {
                return Err(not(format!("{shown} does not have the fixed value '{}' of the base", fixed.lexical)));
            }
        }
        if rd.identity_constraints.iter().any(|c| !bd.identity_constraints.contains(c)) {
            return Err(not(format!("{shown} has identity constraints the base's does not")));
        }
        let (rb, bb) = (rd.block, bd.block);
        if (bb.extension && !rb.extension) || (bb.restriction && !rb.restriction) || (bb.substitution && !rb.substitution) {
            return Err(not(format!("{shown} blocks less than the base's")));
        }
        if !self.type_restricts(rd.type_id, bd.type_id) {
            return Err(not(format!("the type of {shown} is not derived by restriction from the type of the base's")));
        }
        Ok(())
    }

    /// Type Derivation OK given {extension, list, union}: `d` is `b`, or comes from it by restrictions only (or is a member of the union
    /// `b`).
    pub(super) fn type_restricts(&self, d: TypeId, b: TypeId) -> bool {
        self.type_derives(d, b, DerivationSet { extension: true, ..DerivationSet::default() })
    }

    /// Type Derivation OK (Complex and Simple): does `d` come from `b` by derivations none of which is in `excluded`?
    pub(super) fn type_derives(&self, d: TypeId, b: TypeId, excluded: DerivationSet) -> bool {
        let mut at = d;
        for _ in 0..=self.schema.types.len() {
            if at == b {
                return true;
            }
            let Some(entry) = self.schema.types.get(at.0) else { return false };
            let stopped = match entry.derivation {
                Some(DerivationMethod::Extension) => excluded.extension,
                Some(DerivationMethod::Restriction) => excluded.restriction,
                None => false,
            };
            if stopped {
                return false;
            }
            match entry.base {
                Some(base) if base != at => at = base,
                _ => break,
            }
        }
        // A simple type also comes from a union it is a member of.
        match (self.simple(d), self.simple(b)) {
            (Some(ds), Some(bs)) => simple_derives(&ds, &bs),
            _ => false,
        }
    }

    fn simple(&self, id: TypeId) -> Option<Arc<SimpleType>> {
        match self.schema.types.get(id.0).map(|t| &t.kind) {
            Some(TypeKind::Simple(t)) => Some(t.clone()),
            _ => None,
        }
    }

    /// Is the content `r` (of a type derived by restriction) a restriction of `b`, the content of its base (clause 5)?
    pub(super) fn content_restricts(&mut self, r: &ContentType, b: &ContentType) -> Result<(), Fail> {
        match (r, b) {
            (ContentType::Simple(rt), ContentType::Simple(bt)) => {
                if simple_derives(rt, bt) {
                    Ok(())
                } else {
                    Err(not("its simple content is not derived from the simple content of the base".to_owned()))
                }
            }
            (ContentType::Simple(_), ContentType::Mixed(c)) if Builder::emptiable(&c.particle) => Ok(()),
            (ContentType::Simple(_), _) => Err(not("it has simple content, which its base's content does not allow".to_owned())),
            (ContentType::Empty, ContentType::Empty) => Ok(()),
            (ContentType::Empty, ContentType::ElementOnly(c) | ContentType::Mixed(c)) => {
                if Builder::emptiable(&c.particle) {
                    Ok(())
                } else {
                    Err(not("it is empty, and the content of its base cannot be".to_owned()))
                }
            }
            (ContentType::Empty, ContentType::Simple(_)) => Err(not("it is empty, and its base has simple content".to_owned())),
            (ContentType::Mixed(_), ContentType::ElementOnly(_)) => Err(not("it is mixed, and its base is not".to_owned())),
            (ContentType::ElementOnly(rc) | ContentType::Mixed(rc), ContentType::ElementOnly(bc) | ContentType::Mixed(bc)) => {
                match self.schema.version {
                    XsdVersion::V1_0 => self.particle_restricts(&rc.particle, &bc.particle),
                    // XSD 1.1 asks what the compiled models take, once they are there (`subsume.rs`).
                    XsdVersion::V1_1 => Ok(()),
                }
            }
            (ContentType::ElementOnly(_) | ContentType::Mixed(_), ContentType::Empty) => {
                Err(not("it has elements, and its base is empty".to_owned()))
            }
            (ContentType::ElementOnly(_) | ContentType::Mixed(_), ContentType::Simple(_)) => {
                Err(not("it has elements, and its base has simple content".to_owned()))
            }
        }
    }

    /// Particle Valid (Restriction) for two particles as the schema has them.
    pub(super) fn particle_restricts(&mut self, r: &SParticle, b: &SParticle) -> Result<(), Fail> {
        let nothing = || P { min: 1, max: Some(1), term: T::Group(GroupKind::Sequence, Vec::new()) };
        let r = Some(self.normal(r, 0)?).filter(|p| p.max != Some(0)).unwrap_or_else(nothing);
        let b = Some(self.normal(b, 0)?).filter(|p| p.max != Some(0)).unwrap_or_else(nothing);
        self.restricts(&r, &b, 0)
    }

    /// Clauses 2, 3 and 4: the attribute uses and the wildcard `r` against those of the base `b`. `base_is_any_type` relaxes the
    /// processing of the wildcard (4.3).
    pub(super) fn attributes_restrict(
        &self,
        r: (&[SAttributeUse], Option<&SWildcard>),
        b: (&[SAttributeUse], Option<&SWildcard>),
        base_is_any_type: bool,
    ) -> Result<(), Fail> {
        let declaration = |u: &SAttributeUse| self.schema.attribute(u.attribute);
        for own in r.0 {
            let Some(decl) = declaration(own) else { continue };
            let shown = format!("the attribute '{}'", decl.name);
            match b.0.iter().find(|u| declaration(u).is_some_and(|d| d.name == decl.name)) {
                Some(base_use) => {
                    let Some(base_decl) = declaration(base_use) else { continue };
                    if base_use.required && !own.required {
                        return Err(not(format!("{shown} is optional where the base requires it")));
                    }
                    // XSD 1.1 §3.4.6.3 (derivation-ok-restriction 2.1.4): the same {inheritable}.
                    if own.inheritable != base_use.inheritable {
                        return Err(not(format!("{shown} is inheritable here and not in the base, or the other way round")));
                    }
                    if own.attribute != base_use.attribute && !simple_derives(&decl.type_, &base_decl.type_) {
                        return Err(not(format!("the type of {shown} is not derived from the type in the base")));
                    }
                    let effective = |u: &SAttributeUse, d: &s_decl::AttributeDecl| u.value_constraint.clone().or_else(|| d.value_constraint.clone());
                    if let Some(fixed) = effective(base_use, base_decl).filter(|v| v.fixed) {
                        let same = effective(own, decl).is_some_and(|v| v.fixed && v.value.equals(&fixed.value));
                        if !same {
                            return Err(not(format!("{shown} does not have the fixed value '{}' of the base", fixed.lexical)));
                        }
                    }
                }
                None => {
                    let allowed = b.1.is_some_and(|w| w.allows_name(&decl.name));
                    if !allowed {
                        return Err(not(format!("{shown} is not in the base, and no wildcard of the base lets it in")));
                    }
                }
            }
        }
        for base_use in b.0.iter().filter(|u| u.required) {
            let Some(base_decl) = declaration(base_use) else { continue };
            let kept = r.0.iter().any(|u| u.required && declaration(u).is_some_and(|d| d.name == base_decl.name));
            if !kept {
                return Err(not(format!("the attribute '{}' is required by the base and is not required here", base_decl.name)));
            }
        }
        if let Some(own) = r.1 {
            let Some(base) = b.1 else {
                return Err(not("it has an attribute wildcard, and its base has none".to_owned()));
            };
            if !wildcard_subset(own, base) {
                return Err(not("its attribute wildcard allows namespaces or names the base's does not".to_owned()));
            }
            if !base_is_any_type && strength(own.process_contents) < strength(base.process_contents) {
                return Err(not("its attribute wildcard validates less strictly than the base's".to_owned()));
            }
        }
        Ok(())
    }
}

/// Type Derivation OK (Simple): `d` is `b` or comes from it, or `b` is `anySimpleType`, or `b` is a union `d` comes from a member of.
pub(super) fn simple_derives(d: &Arc<SimpleType>, b: &Arc<SimpleType>) -> bool {
    if Arc::ptr_eq(d, b) || d.is_derived_from(b) || b.base().is_none() {
        return true;
    }
    b.member_types().is_some_and(|members| members.iter().any(|m| Arc::ptr_eq(d, m) || d.is_derived_from(m)))
}

impl Builder<'_> {
    /// Check every complex type derived by restriction against its base, and the redefining groups and attribute groups that must be
    /// restrictions of what they redefine.
    pub(super) fn check_restrictions(&mut self) {
        let mut problems: Vec<(Origin, Code, Vec<String>)> = Vec::new();
        let mut checker = Checker::new(&self.schema);
        for index in self.schema.builtin_count..self.schema.types.len() {
            let Some(entry) = self.schema.types.get(index) else { continue };
            let (TypeKind::Complex(derived), Some(base_id), Some(DerivationMethod::Restriction), Some(origin)) =
                (&entry.kind, entry.base, entry.derivation, entry.origin.as_ref())
            else {
                continue;
            };
            // Clause 5.1: anything restricts the ur-type.
            if base_id == TypeId(0) {
                continue;
            }
            let Some(base) = self.schema.types.get(base_id.0) else { continue };
            // A base that could not be built was reported, and stands for anything.
            if base.name.as_ref().is_some_and(|n| self.failed.contains(&(Kind::Type, n.clone()))) {
                continue;
            }
            let TypeKind::Complex(base_complex) = &base.kind else { continue };
            let shown = entry.name.as_ref().map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
            let verdict = checker
                .attributes_restrict(
                    (&derived.attributes, derived.attribute_wildcard.as_ref()),
                    (&base_complex.attributes, base_complex.attribute_wildcard.as_ref()),
                    false,
                )
                .and_then(|()| checker.content_restricts(&derived.content, &base_complex.content));
            if let Err(Fail::Not(why)) = verdict {
                problems.push((origin.clone(), Code::XsdRestriction, vec![shown, why]));
            }
        }
        let steps = checker.steps;
        drop(checker);
        for (origin, code, args) in problems {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            self.report(origin.document, code, origin.range, &args);
        }
        self.check_redefined_restrictions(steps);
    }

    /// Build the redefining groups and attribute groups that do not refer to the originals, and the originals, with the other
    /// components (the anonymous types of the elements in them are built with the others), for [`Self::check_redefined_restrictions`].
    pub(super) fn build_redefined(&mut self) {
        let pending: Vec<(usize, Kind, QRef, QRef)> = self
            .redefined_restrictions
            .iter()
            .map(|p| {
                let reference = |name: &QName| QRef { name: name.clone(), span: p.span.clone() };
                (p.document, p.kind, reference(&p.name), reference(&p.original))
            })
            .collect();
        for (document, kind, redefined, original) in pending {
            if kind == Kind::Group {
                let _ = (self.group(document, &redefined), self.group(document, &original));
            } else {
                let _ = (self.attribute_group(document, &redefined), self.attribute_group(document, &original));
            }
        }
    }

    /// src-redefine 6.2 and 7.2: a redefining group or attribute group that does not refer to itself restricts the original. `steps`
    /// is what the check of the types took of [`MAX_STEPS`].
    fn check_redefined_restrictions(&mut self, mut steps: usize) {
        for pending in std::mem::take(&mut self.redefined_restrictions) {
            let reference = |name: &QName| QRef { name: name.clone(), span: pending.span.clone() };
            let shown = pending.name.to_string();
            let verdict = match pending.kind {
                Kind::Group => {
                    let (Some(r), Some(b)) =
                        (self.group(pending.document, &reference(&pending.name)), self.group(pending.document, &reference(&pending.original)))
                    else {
                        continue;
                    };
                    let one = |p: &SParticle| SParticle { min: 1, max: Some(1), term: p.term.clone() };
                    let mut checker = Checker::new(&self.schema);
                    checker.steps = steps;
                    let verdict = checker.particle_restricts(&one(&r), &one(&b));
                    steps = checker.steps;
                    verdict
                }
                _ => {
                    let (Some(r), Some(b)) = (
                        self.attribute_group(pending.document, &reference(&pending.name)),
                        self.attribute_group(pending.document, &reference(&pending.original)),
                    ) else {
                        continue;
                    };
                    Checker::new(&self.schema).attributes_restrict((&r.uses, r.wildcard.as_ref()), (&b.uses, b.wildcard.as_ref()), false)
                }
            };
            if let Err(Fail::Not(why)) = verdict {
                self.report(
                    pending.document,
                    Code::XsdRedefine,
                    pending.span.clone(),
                    &[&shown, &format!("it does not refer to the original, and is not a restriction of it: {why}")],
                );
            }
        }
    }
}
