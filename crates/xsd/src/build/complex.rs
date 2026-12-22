//! Complex type definitions: the content and the attributes of a type, by itself or derived from another.

use xmlcraft_datatypes::{XsdVersion, restrict};

use super::restriction;
use super::wildcards::union_wildcards;
use super::*;
use crate::schema::OpenContent;

/// What the definition of a complex type comes to.
struct Parts {
    base: TypeId,
    method: DerivationMethod,
    content: ContentType,
    attributes: Vec<SAttributeUse>,
    wildcard: Option<SWildcard>,
}

/// The base of a derivation: its number and what is inherited from it.
struct Base {
    id: TypeId,
    content: ContentType,
    attributes: Vec<SAttributeUse>,
    wildcard: Option<SWildcard>,
}

impl<'a> Builder<'a> {
    /// Build a complex type definition into `slot` (the number reserved for a top-level one), or at the end of the table.
    pub(super) fn complex_type(&mut self, doc: usize, def: &'a ComplexTypeDef, name: Option<QName>, slot: Option<TypeId>) -> Option<TypeId> {
        let shown = name.as_ref().map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
        let origin = Self::origin(doc, &def.span);
        let id = slot.unwrap_or_else(|| self.reserve_type(origin.clone()));
        let document = self.defaults(doc, def.span.start)?;
        let (block_default, final_default) = (document.block_default, document.final_default);
        let derivations = |d: DerivationSet| DerivationSet { extension: d.extension, restriction: d.restriction, ..DerivationSet::default() };
        let mut parts = match &def.content {
            ComplexContentDef::Implicit { particle, attributes } => {
                let content = self.explicit_content(doc, particle.as_ref(), def.mixed.unwrap_or(false), id);
                let set = self.attribute_set(doc, attributes, self.default_group(doc, def));
                Parts { base: self.any_type(), method: DerivationMethod::Restriction, content, attributes: set.uses, wildcard: set.wildcard }
            }
            ComplexContentDef::Complex { method, base, mixed, particle, attributes } => {
                self.complex_content(doc, def, &shown, id, *method, base.as_ref()?, mixed.or(def.mixed), particle.as_ref(), attributes)?
            }
            ComplexContentDef::Simple { method, base, inline_base, facets, assertions, attributes } => {
                self.simple_content(doc, def, &shown, *method, base.as_ref()?, inline_base.as_deref(), facets, assertions, attributes)?
            }
        };
        if self.schema.version == XsdVersion::V1_1 && !matches!(def.content, ComplexContentDef::Simple { .. }) {
            parts.content = self.with_open_content(doc, def, parts.content);
            self.check_open_content(doc, &def.span, &shown, parts.method, parts.base, &parts.content);
        }
        self.check_one_id(doc, &def.span, &shown, &parts.attributes);
        // XSD 1.1 (§3.4.2.x, {assertions}): the base type's assertions, then the type's own.
        let mut assertions = match self.schema.types.get(parts.base.0).map(|t| &t.kind) {
            Some(TypeKind::Complex(c)) => c.assertions.clone(),
            _ => Vec::new(),
        };
        assertions.extend(def.asserts.iter().map(|a| self.expression(doc, a)));
        let complex = ComplexType {
            abstract_: def.abstract_.unwrap_or(false),
            block: def.block.unwrap_or(derivations(block_default)),
            content: parts.content,
            attributes: parts.attributes,
            attribute_wildcard: parts.wildcard,
            assertions,
        };
        let final_ = def.final_.unwrap_or(derivations(final_default));
        Some(self.put_type(
            Some(id),
            TypeEntry {
                name,
                kind: TypeKind::Complex(Box::new(complex)),
                base: Some(parts.base),
                derivation: Some(parts.method),
                final_,
                origin: Some(origin),
            },
        ))
    }

    /// The content of a type from the particle written in it; `scope` is the type.
    fn explicit_content(&mut self, doc: usize, particle: Option<&'a Particle>, mixed: bool, scope: TypeId) -> ContentType {
        match particle.and_then(|p| self.particle(doc, p, Some(scope))) {
            Some(p) if !Self::vacuous(&p) => {
                let content = Content::of(p);
                if mixed { ContentType::Mixed(content) } else { ContentType::ElementOnly(content) }
            }
            // No elements: the type is empty, or has only text.
            _ if mixed => ContentType::Mixed(Content::of(SParticle { min: 1, max: Some(1), term: STerm::Sequence(Vec::new()) })),
            _ => ContentType::Empty,
        }
    }

    /// The base of a derivation, complete, and whether the derivation is allowed.
    fn derivation_base(&mut self, doc: usize, shown: &str, reference: &QRef, method: DerivationMethod) -> Option<TypeId> {
        let id = self.resolve_type_built(doc, reference)?;
        let entry = self.schema.types.get(id.0)?;
        let blocked = match method {
            DerivationMethod::Extension => entry.final_.extension,
            DerivationMethod::Restriction => entry.final_.restriction,
        };
        if blocked {
            let word = if method == DerivationMethod::Extension { "extension" } else { "restriction" };
            let base_name = entry.name.as_ref().map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
            self.report(doc, Code::XsdDerivationNotAllowed, reference.span.clone(), &[shown, &format!("'{base_name}' is final for {word}")]);
        }
        Some(id)
    }

    fn attribute_name(&self, u: &SAttributeUse) -> Option<&QName> {
        self.schema.attributes.get(u.attribute.0).map(|d| &d.name)
    }

    /// The attributes of a derived type: a restriction keeps those of the base that it does not redeclare or prohibit and has only
    /// its own wildcard; an extension adds to those of the base and widens the wildcard.
    fn derive_attributes(
        &mut self,
        doc: usize,
        span: &Range<usize>,
        method: DerivationMethod,
        base: &Base,
        set: AttributeSet,
    ) -> (Vec<SAttributeUse>, Option<SWildcard>) {
        match method {
            DerivationMethod::Restriction => {
                let mut uses = set.uses.clone();
                for inherited in &base.attributes {
                    let Some(name) = self.attribute_name(inherited).cloned() else { continue };
                    let redeclared = uses.iter().any(|u| self.attribute_name(u) == Some(&name));
                    if !redeclared && !set.prohibited.contains(&name) {
                        uses.push(inherited.clone());
                    }
                }
                (uses, set.wildcard)
            }
            DerivationMethod::Extension => {
                let mut merged = AttributeSet { uses: Vec::new(), prohibited: Vec::new(), wildcard: None };
                for inherited in &base.attributes {
                    merged.uses.push(inherited.clone());
                }
                for own in set.uses {
                    self.push_use(doc, span, &mut merged, own);
                }
                let wildcard = match (set.wildcard, &base.wildcard) {
                    (Some(own), Some(inherited)) => union_wildcards(&own, inherited, self.schema.version).or_else(|| {
                        self.report(
                            doc,
                            Code::XsdComponent,
                            span.clone(),
                            &["attribute wildcard", "the wildcard of the type and that of its base have no union that can be written"],
                        );
                        Some(own)
                    }),
                    (own, inherited) => own.or_else(|| inherited.clone()),
                };
                (merged.uses, wildcard)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn complex_content(
        &mut self,
        doc: usize,
        def: &'a ComplexTypeDef,
        shown: &str,
        id: TypeId,
        method: DerivationMethod,
        reference: &QRef,
        mixed: Option<bool>,
        particle: Option<&'a Particle>,
        attributes: &'a AttributeUses,
    ) -> Option<Parts> {
        let base_id = self.derivation_base(doc, shown, reference, method)?;
        let base = match self.schema.types.get(base_id.0).map(|t| &t.kind) {
            Some(TypeKind::Complex(c)) => {
                Base { id: base_id, content: c.content.clone(), attributes: c.attributes.clone(), wildcard: c.attribute_wildcard.clone() }
            }
            _ => {
                let base_name = self.qualify(doc, &reference.name).to_string();
                self.report(doc, Code::XsdWrongKind, reference.span.clone(), &[&base_name, "a simple type, where a complex type is needed"]);
                return None;
            }
        };
        let set = self.attribute_set(doc, attributes, self.default_group(doc, def));
        let content = match method {
            DerivationMethod::Restriction => self.explicit_content(doc, particle, mixed.unwrap_or(false), id),
            DerivationMethod::Extension => self.extended_content(doc, &def.span, shown, id, &base.content, mixed, particle),
        };
        let (uses, wildcard) = self.derive_attributes(doc, &def.span, method, &base, set);
        Some(Parts { base: base.id, method, content, attributes: uses, wildcard })
    }

    /// The content of an extension: the content of the base, followed by the particle of the extension.
    #[allow(clippy::too_many_arguments)]
    fn extended_content(
        &mut self,
        doc: usize,
        span: &Range<usize>,
        shown: &str,
        id: TypeId,
        base: &ContentType,
        mixed: Option<bool>,
        particle: Option<&'a Particle>,
    ) -> ContentType {
        let own = self.explicit_content(doc, particle, mixed.unwrap_or(false), id);
        let (base_content, base_mixed) = match base {
            ContentType::Empty => return own,
            ContentType::Simple(t) => {
                if !matches!(own, ContentType::Empty) {
                    self.report(doc, Code::XsdComponent, span.clone(), &[shown, "a type with simple content cannot be extended with elements"]);
                }
                return ContentType::Simple(t.clone());
            }
            ContentType::ElementOnly(c) => (c, false),
            ContentType::Mixed(c) => (c, true),
        };
        // Nothing of its own: the type has the content of its base.
        let own_particle = match own {
            ContentType::ElementOnly(c) => c.particle,
            ContentType::Mixed(c) if !Self::vacuous(&c.particle) => c.particle,
            _ => return base.clone(),
        };
        if mixed.unwrap_or(false) != base_mixed {
            self.report(
                doc,
                Code::XsdComponent,
                span.clone(),
                &[shown, "an extension must be mixed if its base is, and not mixed if its base is not"],
            );
        }
        let joined = match (&base_content.particle.term, own_particle.term) {
            // XSD 1.1: an all group extended by an all group is one all group with the particles of both (Structures 1.1 §3.4.2.3.3,
            // clause 4.2.3.2), occurring as the extension's does.
            (STerm::All(base_children), STerm::All(own_children)) if self.schema.version == XsdVersion::V1_1 => {
                // Particle Valid (Extension) clause 3.1: the two occur alike.
                if own_particle.min != base_content.particle.min {
                    self.report(
                        doc,
                        Code::XsdComponent,
                        span.clone(),
                        &[shown, "an xs:all group that extends an xs:all group must have the same minOccurs as the base's"],
                    );
                }
                let mut all = base_children.clone();
                all.extend(own_children);
                SParticle { min: own_particle.min, max: Some(1), term: STerm::All(all) }
            }
            (_, term) => {
                SParticle { min: 1, max: Some(1), term: STerm::Sequence(vec![base_content.particle.clone(), SParticle { term, ..own_particle }]) }
            }
        };
        // The open content of the base stays (clause 4.2.3).
        let joined = Content { particle: joined, open: base_content.open.clone() };
        if base_mixed { ContentType::Mixed(joined) } else { ContentType::ElementOnly(joined) }
    }

    #[allow(clippy::too_many_arguments)]
    fn simple_content(
        &mut self,
        doc: usize,
        def: &'a ComplexTypeDef,
        shown: &str,
        method: DerivationMethod,
        reference: &QRef,
        inline_base: Option<&'a SimpleTypeDef>,
        facets: &'a [FacetDef],
        assertions: &'a [XPathExpression],
        attributes: &'a AttributeUses,
    ) -> Option<Parts> {
        let base_id = self.derivation_base(doc, shown, reference, method)?;
        let base_name = self.qualify(doc, &reference.name).to_string();
        let (base, simple) = match self.schema.types.get(base_id.0).map(|t| &t.kind) {
            Some(TypeKind::Complex(c)) => match &c.content {
                ContentType::Simple(t) => (
                    Base { id: base_id, content: c.content.clone(), attributes: c.attributes.clone(), wildcard: c.attribute_wildcard.clone() },
                    Some(t.clone()),
                ),
                // A restriction can turn text in a mixed type that may be empty into a simple type.
                ContentType::Mixed(content) if method == DerivationMethod::Restriction && Self::emptiable(&content.particle) => {
                    (Base { id: base_id, content: c.content.clone(), attributes: c.attributes.clone(), wildcard: c.attribute_wildcard.clone() }, None)
                }
                _ => {
                    self.report(
                        doc,
                        Code::XsdWrongKind,
                        reference.span.clone(),
                        &[&base_name, "a type without simple content, where simple content is needed"],
                    );
                    return None;
                }
            },
            Some(TypeKind::Simple(t)) if method == DerivationMethod::Extension => {
                (Base { id: base_id, content: ContentType::Empty, attributes: Vec::new(), wildcard: None }, Some(t.clone()))
            }
            _ => {
                self.report(
                    doc,
                    Code::XsdWrongKind,
                    reference.span.clone(),
                    &[&base_name, "a simple type, where a complex type with simple content is needed"],
                );
                return None;
            }
        };
        let inline = inline_base.and_then(|def| self.simple_type(doc, def, None, None)).and_then(|id| self.simple_arc(id));
        let Some(mut text) = inline.or(simple) else {
            self.report(
                doc,
                Code::XsdComponent,
                def.span.clone(),
                &[shown, "a restriction of a type with mixed content needs a simple type inside it"],
            );
            return None;
        };
        if method == DerivationMethod::Restriction && !(facets.is_empty() && assertions.is_empty()) {
            let mut spec = self.facet_spec(doc, shown, facets);
            spec.assertions = assertions.iter().map(|a| self.expression(doc, a)).collect();
            let namespaces = facets.first().map(|f| f.namespaces.clone()).unwrap_or_default();
            match restrict(&text, None, &spec, &Scope(&namespaces)) {
                Ok(restricted) => {
                    self.schema.add_simple_place(&restricted, Self::origin(doc, &def.span), facets);
                    text = restricted;
                }
                Err(problems) => {
                    for problem in problems {
                        self.report(doc, Code::XsdFacetProblem, def.span.clone(), &[shown, &problem]);
                    }
                }
            }
        }
        let set = self.attribute_set(doc, attributes, self.default_group(doc, def));
        let (uses, wildcard) = self.derive_attributes(doc, &def.span, method, &base, set);
        Some(Parts { base: base.id, method, content: ContentType::Simple(text), attributes: uses, wildcard })
    }

    /// XSD 1.1 `defaultAttributes`: the attribute group the type `def` has after its own references (Structures 1.1 §3.4.2.4 and
    /// §3.4.2.5), unless it says `defaultAttributesApply="false"`; with the document it is written in.
    fn default_group(&self, doc: usize, def: &'a ComplexTypeDef) -> Option<(usize, &'a AttributeGroupRef)> {
        if self.schema.version != XsdVersion::V1_1 || def.default_attributes_apply == Some(false) {
            return None;
        }
        let context = self.context_doc(doc, def.span.start);
        Some((context, self.document(context)?.document.default_attributes.as_ref()?))
    }

    /// XSD 1.1: the content type with the open content of the type's `openContent`, or of the document's `defaultOpenContent` (which
    /// applies to an empty content only with `appliesToEmpty`), on top of what it has (Structures 1.1 §3.4.2.3.3 clauses 5 and 6).
    /// An extension keeps its base's open content; a wildcard of its own is joined to that by union.
    fn with_open_content(&mut self, doc: usize, def: &'a ComplexTypeDef, explicit: ContentType) -> ContentType {
        let context = self.context_doc(doc, def.span.start);
        let default = self.document(context).and_then(|d| d.document.default_open_content.as_ref());
        let empty = matches!(explicit, ContentType::Empty);
        let (element, is_default) = match (&def.open_content, default) {
            (Some(own), _) => (&**own, false),
            (None, Some(default)) if !empty || default.applies_to_empty => (default, true),
            _ => return explicit,
        };
        // Mode none has no wildcard (one it has anyway was reported).
        let mode = element.mode;
        let (false, Some(w)) = (mode == OpenContentMode::None, element.wildcard.as_ref()) else { return explicit };
        let mut wildcard = if is_default && !self.default_open_checked.insert(doc) { self.wildcard_unchecked(doc, w) } else { self.wildcard(doc, w) };
        let (mut content, mixed) = match explicit {
            ContentType::Empty => (Content::of(SParticle { min: 1, max: Some(1), term: STerm::Sequence(Vec::new()) }), false),
            ContentType::ElementOnly(c) => (c, false),
            ContentType::Mixed(c) => (c, true),
            simple @ ContentType::Simple(_) => return simple,
        };
        if let Some(inherited) = &content.open
            && let Some(both) = union_wildcards(&wildcard, &inherited.wildcard, XsdVersion::V1_1)
        {
            wildcard = both;
        }
        content.open = Some(OpenContent { mode, wildcard });
        if mixed { ContentType::Mixed(content) } else { ContentType::ElementOnly(content) }
    }

    /// The open content of a derived type against its base's. An extension: Derivation Valid (Extension) 1.4.3.2.2.3 (1.4.3.2.2.4 holds by construction: the wildcard of an
    /// extension's open content is joined to its base's).
    /// A restriction must accept no more than its base, open content included (Content type restricts, §3.4.6.4); the particle rules
    /// that check restrictions do not see open content, so only what is plain from the two open contents alone is checked: when both
    /// have one, the restriction's wildcard lets in no more than the base's, and validates what it lets in no less strictly.
    fn check_open_content(&mut self, doc: usize, span: &Range<usize>, shown: &str, method: DerivationMethod, base: TypeId, own: &ContentType) {
        let open_of = |content: &ContentType| match content {
            ContentType::ElementOnly(c) | ContentType::Mixed(c) => c.open.clone(),
            ContentType::Empty | ContentType::Simple(_) => None,
        };
        let Some(TypeKind::Complex(b)) = self.schema.types.get(base.0).map(|t| &t.kind) else { return };
        let (Some(base_open), Some(own_open)) = (open_of(&b.content), open_of(own)) else { return };
        let (code, why) = match method {
            DerivationMethod::Extension if own_open.mode == OpenContentMode::Suffix && base_open.mode != OpenContentMode::Suffix => {
                (Code::XsdComponent, "its open content is a suffix, and the open content of its base is interleaved")
            }
            DerivationMethod::Restriction if !restriction::wildcard_subset(&own_open.wildcard, &base_open.wildcard) => {
                (Code::XsdRestriction, "the wildcard of its open content allows more than that of its base")
            }
            DerivationMethod::Restriction
                if restriction::strength(own_open.wildcard.process_contents) < restriction::strength(base_open.wildcard.process_contents) =>
            {
                (Code::XsdRestriction, "the wildcard of its open content validates less strictly than that of its base")
            }
            _ => return,
        };
        self.report(doc, code, span.clone(), &[shown, why]);
    }

    /// A type can have one attribute of type ID at most (XSD 1.0 only: Complex Type Definition Properties Correct 5, which 1.1 dropped).
    fn check_one_id(&mut self, doc: usize, span: &Range<usize>, shown: &str, uses: &[SAttributeUse]) {
        if self.schema.version != XsdVersion::V1_0 {
            return;
        }
        let ids = uses.iter().filter(|u| self.schema.attributes.get(u.attribute.0).is_some_and(|d| d.type_.is_derived_from_builtin("ID"))).count();
        if ids > 1 {
            self.report(doc, Code::XsdComponent, span.clone(), &[shown, "it has more than one attribute of type ID"]);
        }
    }
}
