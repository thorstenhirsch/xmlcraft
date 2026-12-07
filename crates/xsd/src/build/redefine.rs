//! `xs:redefine` (XML Schema 1.0 Structures §4.2.2): the redefined document's components are included, except that each simple type,
//! complex type, model group and attribute group written inside the `xs:redefine` takes the place of the component of the same name.
//! The original stays, under a name no reference can write, for the one reference to it that the redefinition makes: the base of a
//! redefining type, or the reference of a redefining group or attribute group to itself. Every other reference to the name, in the
//! redefined documents as in the rest of the schema, means the redefinition (the redefinition is pervasive).
//!
//! What is wrong is reported with the place it was written (Schema Representation Constraint: Individual Component Redefinition,
//! src-redefine 5–7): a redefining type that is not derived from the type it redefines, a group or attribute group that refers to
//! itself more than once or with other occurrences than one, and a name the redefined documents do not define.

use super::*;

/// A definition written inside an `xs:redefine`, waiting to take the place of the original.
pub(super) struct Redefinition {
    pub(super) place: Place,
    pub(super) kind: Kind,
    pub(super) name: QName,
    pub(super) name_span: Range<usize>,
    /// The document the `xs:redefine` loaded (none when it could not be loaded; that was reported).
    pub(super) target: Option<usize>,
}

/// A redefining group or attribute group that does not refer to itself: it must be a restriction of the original (src-redefine 6.2,
/// 7.2), checked once the components are built.
pub(super) struct RedefinedRestriction {
    pub(super) document: usize,
    pub(super) kind: Kind,
    pub(super) name: QName,
    pub(super) original: QName,
    pub(super) span: Range<usize>,
}

impl<'a> Builder<'a> {
    /// The definitions written inside the `xs:redefine` at `index` of document `doc`.
    pub(super) fn redefinitions_of(&self, doc: usize, index: usize, r: &'a Redefine) -> Vec<Redefinition> {
        let target = self.document(doc).and_then(|d| d.redefines.iter().find(|(item, _)| *item == index).map(|&(_, to)| to));
        let mut found = Vec::new();
        for (inner, item) in r.items.iter().enumerate() {
            let (kind, name, name_span) = match item {
                Item::SimpleType(SimpleTypeDef { name: Some(name), name_span, .. })
                | Item::ComplexType(ComplexTypeDef { name: Some(name), name_span, .. }) => (Kind::Type, name, name_span),
                Item::Group(GroupDef { name: Some(name), name_span, .. }) => (Kind::Group, name, name_span),
                Item::AttributeGroup(AttributeGroupDef { name: Some(name), name_span, .. }) => (Kind::AttributeGroup, name, name_span),
                _ => continue,
            };
            found.push(Redefinition { place: (doc, index, Some(inner)), kind, name: self.named(doc, name), name_span: name_span.clone(), target });
        }
        found
    }

    /// Put the redefinitions in the place of the originals. A document that is redefined by one that is itself redefined comes first
    /// (the documents are numbered in the order they were reached, so the redefined one has the larger number), so that a chain of
    /// redefinitions ends with the outermost.
    pub(super) fn apply_redefinitions(&mut self, mut list: Vec<Redefinition>) {
        list.sort_by_key(|r| std::cmp::Reverse(r.place.0));
        let mut renamed = 0usize;
        // What each redefined name was last redefined in, the name its original goes by, and the document that redefined it.
        let mut redefined: HashMap<(Kind, QName), (usize, QName, usize)> = HashMap::new();
        for r in list {
            let Some(target) = r.target else { continue };
            let what = match r.kind {
                Kind::Type => "type",
                Kind::Group => "group",
                _ => "attribute group",
            };
            let doc = r.place.0;
            let current = match r.kind {
                Kind::Type => self.type_places.get(&r.name).copied(),
                Kind::Group => self.group_places.get(&r.name).copied(),
                _ => self.attribute_group_places.get(&r.name).copied(),
            };
            let Some(original) = current else {
                self.report(
                    doc,
                    Code::XsdRedefine,
                    r.name_span.clone(),
                    &[&r.name.to_string(), &format!("the redefined schema has no {what} of this name")],
                );
                // It is defined all the same, so that what refers to it is not reported as well.
                self.put_place(r.kind, r.name.clone(), r.place);
                continue;
            };
            // The same document redefined twice (by two documents of the schema): both redefine its original, and the one met last is the
            // component.
            if original.2.is_some()
                && let Some((earlier_target, hidden, by)) = redefined.get(&(r.kind, r.name.clone()))
                && *earlier_target == target
                && *by != doc
            {
                let hidden = hidden.clone();
                self.put_place(r.kind, r.name.clone(), r.place);
                self.find_self_reference(&r, &hidden);
                continue;
            }
            if !self.reaches(target, original.0) {
                self.report(doc, Code::XsdDuplicateComponent, r.name_span.clone(), &[what, &r.name.to_string()]);
                continue;
            }
            renamed = renamed.saturating_add(1);
            // Not a name: it has a space, so no reference can write it.
            let hidden = QName { namespace: r.name.namespace.clone(), local: format!("{} (redefined {renamed})", r.name.local) };
            match r.kind {
                Kind::Type => {
                    self.type_places.remove(&r.name);
                    self.type_places.insert(hidden.clone(), original);
                    if let Some(id) = self.schema.global_types.remove(&r.name) {
                        if let Some(entry) = self.schema.types.get_mut(id.0) {
                            entry.name = Some(hidden.clone());
                        }
                        self.schema.global_types.insert(hidden.clone(), id);
                        self.renamed_types.push((id, r.name.clone()));
                    }
                }
                Kind::Group => {
                    self.group_places.insert(hidden.clone(), original);
                }
                _ => {
                    self.attribute_group_places.insert(hidden.clone(), original);
                }
            }
            self.put_place(r.kind, r.name.clone(), r.place);
            self.find_self_reference(&r, &hidden);
            redefined.insert((r.kind, r.name.clone()), (target, hidden, doc));
        }
    }

    /// Register the definition at `place` as the component `name`, in the place of whatever had the name.
    fn put_place(&mut self, kind: Kind, name: QName, place: Place) {
        match kind {
            Kind::Type => {
                let id = match self.schema.global_types.get(&name) {
                    Some(&id) if id.0 >= self.schema.builtin_count => id,
                    _ => {
                        let id = TypeId(self.schema.types.len());
                        self.schema.types.push(TypeEntry {
                            name: Some(name.clone()),
                            kind: TypeKind::Complex(Box::new(any_type_complex())),
                            base: None,
                            derivation: None,
                            final_: DerivationSet::default(),
                            origin: None,
                        });
                        self.schema.global_types.insert(name.clone(), id);
                        id
                    }
                };
                let origin = self.item(place).and_then(|item| match item {
                    Item::SimpleType(d) => Some(Self::origin(place.0, &d.span)),
                    Item::ComplexType(d) => Some(Self::origin(place.0, &d.span)),
                    _ => None,
                });
                if let Some(entry) = self.schema.types.get_mut(id.0) {
                    entry.origin = origin;
                }
                self.type_places.insert(name, place);
            }
            Kind::Group => {
                self.group_places.insert(name, place);
            }
            _ => {
                self.attribute_group_places.insert(name, place);
            }
        }
    }

    /// Is the document `doc` the document `from` or one it includes or redefines, at any depth?
    fn reaches(&self, from: usize, doc: usize) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![from];
        while let Some(at) = stack.pop() {
            if at == doc {
                return true;
            }
            if seen.insert(at)
                && let Some(d) = self.document(at)
            {
                stack.extend(d.includes.iter().copied().filter(|i| !seen.contains(i)));
            }
        }
        false
    }

    /// Find the reference of the redefinition to the original and point it at `hidden`; report a redefinition that has none or more
    /// than one where the specification asks for one.
    fn find_self_reference(&mut self, r: &Redefinition, hidden: &QName) {
        let doc = r.place.0;
        let shown = r.name.to_string();
        match self.item(r.place) {
            Some(Item::SimpleType(def)) => {
                let base = match &def.kind {
                    SimpleTypeKind::Restriction { base: Some(base), .. } => Some(base),
                    _ => None,
                };
                match base {
                    Some(base) if self.qualify(doc, &base.name) == r.name => self.point_at(doc, base, hidden),
                    _ => self.report(
                        doc,
                        Code::XsdRedefine,
                        def.span.clone(),
                        &[&shown, "a redefining simple type must be a restriction of the type it redefines"],
                    ),
                }
            }
            Some(Item::ComplexType(def)) => {
                let base = match &def.content {
                    ComplexContentDef::Complex { base: Some(base), .. } | ComplexContentDef::Simple { base: Some(base), .. } => Some(base),
                    _ => None,
                };
                match base {
                    Some(base) if self.qualify(doc, &base.name) == r.name => self.point_at(doc, base, hidden),
                    _ => self.report(
                        doc,
                        Code::XsdRedefine,
                        def.span.clone(),
                        &[&shown, "a redefining complex type must be derived from the type it redefines"],
                    ),
                }
            }
            Some(Item::Group(def)) => {
                let mut found: Vec<(&'a QRef, bool)> = Vec::new();
                let mut stack: Vec<&'a Particle> = def.content.iter().collect();
                while let Some(p) = stack.pop() {
                    match &p.term {
                        Term::GroupRef(reference) if self.qualify(doc, &reference.name) == r.name => {
                            found.push((reference, p.min_occurs == 1 && p.max_occurs == MaxOccurs::Bounded(1)));
                        }
                        Term::Sequence(children) | Term::Choice(children) | Term::All(children) => stack.extend(children.iter()),
                        _ => {}
                    }
                }
                match found.as_slice() {
                    [] => self.redefined_restrictions.push(RedefinedRestriction {
                        document: doc,
                        kind: Kind::Group,
                        name: r.name.clone(),
                        original: hidden.clone(),
                        span: def.span.clone(),
                    }),
                    [(reference, true)] => self.point_at(doc, reference, hidden),
                    [(reference, false)] => self.report(
                        doc,
                        Code::XsdRedefine,
                        reference.span.clone(),
                        &[&shown, "the reference of a redefining group to itself must have minOccurs and maxOccurs 1"],
                    ),
                    [_, (reference, _), ..] => {
                        self.report(doc, Code::XsdRedefine, reference.span.clone(), &[&shown, "a redefining group can refer to itself only once"])
                    }
                }
            }
            Some(Item::AttributeGroup(def)) => {
                let found: Vec<&'a AttributeGroupRef> = def.uses.groups.iter().filter(|g| self.qualify(doc, &g.reference.name) == r.name).collect();
                match found.as_slice() {
                    [] => self.redefined_restrictions.push(RedefinedRestriction {
                        document: doc,
                        kind: Kind::AttributeGroup,
                        name: r.name.clone(),
                        original: hidden.clone(),
                        span: def.span.clone(),
                    }),
                    [one] => self.point_at(doc, &one.reference, hidden),
                    [_, second, ..] => self.report(
                        doc,
                        Code::XsdRedefine,
                        second.span.clone(),
                        &[&shown, "a redefining attribute group can refer to itself only once"],
                    ),
                }
            }
            _ => {}
        }
    }

    /// The reference `reference` written in `doc` names the original that was renamed `hidden`.
    fn point_at(&mut self, doc: usize, reference: &QRef, hidden: &QName) {
        self.self_references.insert((doc, reference.span.start, reference.span.end), hidden.clone());
    }

    /// The renamed originals of types get their names back once everything is built (they are found by number from now on), and the
    /// name that cannot be written is forgotten.
    pub(super) fn restore_redefined_names(&mut self) {
        for (id, name) in std::mem::take(&mut self.renamed_types) {
            if let Some(entry) = self.schema.types.get_mut(id.0)
                && let Some(hidden) = entry.name.replace(name)
            {
                self.schema.global_types.remove(&hidden);
            }
        }
    }
}
