//! Which declaration of the schema each rule the validator enforces comes from.

use xmlcraft_datatypes::{NamespaceContext, SimpleType, Violation, ViolationKind, XPathExpression};
use xmlcraft_xsd::model::FacetKind;
use xmlcraft_xsd::schema::{ConstraintId, ElementDecl, Origin, TypeId};

use crate::declaration::Declaration;
use crate::xsd_validator::XsdValidator;

pub(crate) fn of_origin(origin: &Origin) -> Option<Declaration> {
    Declaration::new(origin.document, &origin.range)
}

pub(crate) fn of_element(decl: Option<&ElementDecl>) -> Option<Declaration> {
    of_origin(&decl?.origin)
}

/// The facet a violation of this kind is about.
fn facet_of(kind: ViolationKind) -> Option<FacetKind> {
    Some(match kind {
        ViolationKind::Pattern => FacetKind::Pattern,
        ViolationKind::Enumeration => FacetKind::Enumeration,
        ViolationKind::Length => FacetKind::Length,
        ViolationKind::MinLength => FacetKind::MinLength,
        ViolationKind::MaxLength => FacetKind::MaxLength,
        ViolationKind::MinInclusive => FacetKind::MinInclusive,
        ViolationKind::MaxInclusive => FacetKind::MaxInclusive,
        ViolationKind::MinExclusive => FacetKind::MinExclusive,
        ViolationKind::MaxExclusive => FacetKind::MaxExclusive,
        ViolationKind::TotalDigits => FacetKind::TotalDigits,
        ViolationKind::FractionDigits => FacetKind::FractionDigits,
        ViolationKind::ExplicitTimezone => FacetKind::ExplicitTimezone,
        ViolationKind::Lexical | ViolationKind::Union | ViolationKind::Assertion | ViolationKind::NotChecked => return None,
    })
}

impl XsdValidator<'_> {
    /// The definition of the type `id` (none for a built-in type).
    pub(crate) fn of_type(&self, id: Option<TypeId>) -> Option<Declaration> {
        of_origin(self.schema.type_entry(id?)?.origin.as_ref()?)
    }

    /// Where what an element may hold is said: the definition of its type, or its declaration when the type is not written anywhere.
    pub(crate) fn of_content(&self, type_id: Option<TypeId>, decl: Option<&ElementDecl>) -> Option<Declaration> {
        self.of_type(type_id).or_else(|| of_element(decl))
    }

    pub(crate) fn of_constraint(&self, id: ConstraintId) -> Option<Declaration> {
        of_origin(&self.schema.constraints.get(id.0)?.origin)
    }

    pub(crate) fn of_assertion(&self, assertion: &XPathExpression) -> Option<Declaration> {
        Declaration::new(assertion.document, &assertion.span)
    }

    /// The rule a value of the type `ty` broke: the facet that rejects it, when one facet does; else `holder`, the declaration that
    /// gives the value its type.
    pub(crate) fn of_value(
        &self,
        ty: &SimpleType,
        lexical: &str,
        ns: &dyn NamespaceContext,
        violation: &Violation,
        holder: Option<Declaration>,
    ) -> Option<Declaration> {
        let facet = match violation.kind {
            ViolationKind::Assertion => ty.only_assertion().and_then(|a| self.of_assertion(a)),
            kind => facet_of(kind).and_then(|facet| {
                let place = self.schema.simple_place(ty.rejecting_step(lexical, ns, kind)?)?;
                let (_, range) = place.facets.iter().find(|(k, _)| *k == facet)?;
                Declaration::new(place.origin.document, range)
            }),
        };
        facet.or(holder)
    }
}
