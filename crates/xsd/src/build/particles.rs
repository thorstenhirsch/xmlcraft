//! Content models: particles, with the references to model groups expanded.

use std::rc::Rc;

use xmlcraft_datatypes::XsdVersion;

use super::*;

impl<'a> Builder<'a> {
    /// Use up `n` of the particles a schema may have. The schema is refused (once) when they are gone.
    fn spend(&mut self, doc: usize, span: &Range<usize>, n: usize) -> bool {
        match self.particles_left.checked_sub(n) {
            Some(left) => {
                self.particles_left = left;
                true
            }
            None => {
                if !self.particle_limit_reported {
                    self.particle_limit_reported = true;
                    self.report(doc, Code::XsdLimit, span.clone(), &["the content models have too many particles, group references counted"]);
                }
                self.particles_left = 0;
                false
            }
        }
    }

    /// The particle `p` written in document `doc`; the elements declared in it are local to the type `scope` (none: to a model group).
    pub(super) fn particle(&mut self, doc: usize, p: &'a Particle, scope: Option<TypeId>) -> Option<SParticle> {
        if !self.spend(doc, &p.span, 1) {
            return None;
        }
        let max = match p.max_occurs {
            MaxOccurs::Bounded(n) => Some(n),
            MaxOccurs::Unbounded => None,
        };
        let term = match &p.term {
            Term::Element(decl) => match &decl.reference {
                Some(reference) => STerm::Element(self.global_element(doc, reference)?),
                None => STerm::Element(self.element_decl(doc, decl, scope, None)?),
            },
            Term::GroupRef(reference) => self.group(doc, reference)?.term.clone(),
            Term::Sequence(children) => STerm::Sequence(self.particles(doc, children, scope)),
            Term::Choice(children) => STerm::Choice(self.particles(doc, children, scope)),
            Term::All(children) => {
                let built = self.particles(doc, children, scope);
                STerm::All(self.all_particles(doc, &p.span, built))
            }
            Term::Any(w) => STerm::Wildcard(self.wildcard(doc, w)),
        };
        // All Group Limited (Structures §3.8.6): an all group, written here or referred to, occurs once at most (in XSD 1.0, the
        // maximum is exactly one).
        if matches!(term, STerm::All(_)) {
            let max_allowed = max == Some(1) || (max == Some(0) && self.schema.version == XsdVersion::V1_1);
            if p.min_occurs > 1 || !max_allowed {
                let why = match self.schema.version {
                    XsdVersion::V1_0 => "it may have a minOccurs of 0 or 1 and a maxOccurs of 1",
                    XsdVersion::V1_1 => "it may have a minOccurs and a maxOccurs of 0 or 1",
                };
                self.report(doc, Code::XsdComponent, p.span.clone(), &["xs:all", why]);
            }
        }
        Some(SParticle { min: p.min_occurs, max, term })
    }

    /// The particles of an `xs:all` group (All Group Limited, Structures 1.1 §3.8.6.2). XSD 1.0: elements that occur at most once.
    /// XSD 1.1: elements and wildcards, each as often as it says, and the particles of a referenced all group that occurs once, which
    /// become this group's own; any other model group is a mistake and is left out.
    fn all_particles(&mut self, doc: usize, span: &Range<usize>, built: Vec<SParticle>) -> Vec<SParticle> {
        if self.schema.version == XsdVersion::V1_0 {
            if built.iter().any(|c| c.max.is_none_or(|m| m > 1)) {
                self.report(doc, Code::XsdComponent, span.clone(), &["xs:all", "an element in it may occur at most once"]);
            }
            return built;
        }
        let mut out = Vec::with_capacity(built.len());
        let mut misplaced = false;
        for child in built {
            match child.term {
                STerm::Element(_) | STerm::Wildcard(_) => out.push(child),
                // A group reference: its all group was checked when it was built, so its particles are elements and wildcards.
                STerm::All(inner) if child.min == 1 && child.max == Some(1) => out.extend(inner),
                // One that occurs no times is no particle at all.
                _ if child.max == Some(0) => {}
                _ => misplaced = true,
            }
        }
        if misplaced {
            self.report(
                doc,
                Code::XsdComponent,
                span.clone(),
                &["xs:all", "it can hold only elements, wildcards and references to all groups that occur exactly once"],
            );
        }
        out
    }

    fn particles(&mut self, doc: usize, list: &'a [Particle], scope: Option<TypeId>) -> Vec<SParticle> {
        list.iter().filter_map(|p| self.particle(doc, p, scope)).collect()
    }

    /// The model group a reference names, with its occurrence of one; it is built once.
    pub(super) fn group(&mut self, doc: usize, reference: &QRef) -> Option<Rc<SParticle>> {
        let name = self.visible_name(doc, reference, "group")?;
        if let Some(done) = self.group_memo.get(&name).cloned() {
            let (group, nodes) = done?;
            return self.spend(doc, &reference.span, nodes).then_some(group);
        }
        let key = (Kind::Group, name.clone());
        if self.progress.contains(&key) {
            if self.reported.insert(key) {
                self.report(doc, Code::XsdCircular, reference.span.clone(), &[&name.to_string(), "the group contains itself"]);
            }
            return None;
        }
        let Some(&place) = self.group_places.get(&name) else {
            self.report(doc, Code::XsdUnresolved, reference.span.clone(), &["group", &name.to_string()]);
            return None;
        };
        let Some(Item::Group(def)) = self.item(place) else { return None };
        if self.depth >= MAX_DEPTH {
            self.report(doc, Code::XsdTooDeep, reference.span.clone(), &[&name.to_string()]);
            return None;
        }
        self.progress.insert(key.clone());
        self.depth += 1;
        let before = self.particles_left;
        let built = def.content.as_ref().and_then(|content| self.particle(place.0, content, None));
        let nodes = before.saturating_sub(self.particles_left).max(1);
        self.depth -= 1;
        self.progress.remove(&key);
        let built = built.map(|p| (Rc::new(p), nodes));
        self.group_memo.insert(name, built.clone());
        built.map(|(group, _)| group)
    }

    /// Can the particle match nothing?
    pub(super) fn emptiable(p: &SParticle) -> bool {
        if p.min == 0 {
            return true;
        }
        match &p.term {
            STerm::Element(_) | STerm::Wildcard(_) => false,
            STerm::Sequence(children) | STerm::All(children) => children.iter().all(Self::emptiable),
            STerm::Choice(children) => children.is_empty() || children.iter().any(Self::emptiable),
        }
    }

    /// A particle that can match nothing but the empty content, so that a type with only this has no elements.
    pub(super) fn vacuous(p: &SParticle) -> bool {
        p.max == Some(0)
            || match &p.term {
                STerm::Sequence(children) | STerm::All(children) => children.iter().all(Self::vacuous),
                // A choice with nothing to choose from cannot be matched at all, unless it may occur no times.
                STerm::Choice(children) if children.is_empty() => p.min == 0,
                STerm::Choice(children) => children.iter().all(Self::vacuous),
                STerm::Element(_) | STerm::Wildcard(_) => false,
            }
    }
}
