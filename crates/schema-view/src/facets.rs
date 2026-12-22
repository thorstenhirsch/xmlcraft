//! What the facets of a simple type say, in a few words.

use xmlcraft_xsd::model::{FacetDef, FacetKind, SimpleTypeDef, SimpleTypeKind};

use crate::text::one_line;

/// The most enumeration values named in a summary.
const SHOWN_VALUES: usize = 4;
/// The most characters of a summary.
pub const MAX_SUMMARY: usize = 80;

/// A facet's name and value, in order, for a details view. Enumerations are one entry.
pub fn details(facets: &[FacetDef]) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut values = Vec::new();
    for f in facets {
        match f.kind {
            FacetKind::Enumeration => {
                if values.len() < 200 {
                    values.push(one_line(&f.value, 80));
                }
            }
            _ => out.push((f.kind.local(), one_line(&f.value, 200))),
        }
    }
    if !values.is_empty() {
        out.push(("enumeration", values.join(" | ")));
    }
    out
}

/// The facets as a few words: `a | b | c`, `1–40 chars`, `≥ 0, ≤ 100`, `pattern [A-Z]{2}`.
pub fn summary(facets: &[FacetDef]) -> Option<String> {
    let value = |kind: FacetKind| facets.iter().find(|f| f.kind == kind).map(|f| one_line(&f.value, 24));
    let mut parts: Vec<String> = Vec::new();
    let values: Vec<&FacetDef> = facets.iter().filter(|f| f.kind == FacetKind::Enumeration).collect();
    if !values.is_empty() {
        let mut shown: Vec<String> = values.iter().take(SHOWN_VALUES).map(|f| one_line(&f.value, 16)).collect();
        if values.len() > SHOWN_VALUES {
            shown.push("…".to_owned());
        }
        parts.push(shown.join(" | "));
    }
    match (value(FacetKind::Length), value(FacetKind::MinLength), value(FacetKind::MaxLength)) {
        (Some(n), _, _) => parts.push(format!("{n} chars")),
        (None, Some(a), Some(b)) => parts.push(format!("{a}–{b} chars")),
        (None, Some(a), None) => parts.push(format!("≥ {a} chars")),
        (None, None, Some(b)) => parts.push(format!("≤ {b} chars")),
        (None, None, None) => {}
    }
    for (kind, sign) in
        [(FacetKind::MinInclusive, "≥"), (FacetKind::MinExclusive, ">"), (FacetKind::MaxInclusive, "≤"), (FacetKind::MaxExclusive, "<")]
    {
        if let Some(v) = value(kind) {
            parts.push(format!("{sign} {v}"));
        }
    }
    if let Some(n) = value(FacetKind::TotalDigits) {
        parts.push(format!("≤ {n} digits"));
    }
    if let Some(n) = value(FacetKind::FractionDigits) {
        parts.push(format!("≤ {n} decimals"));
    }
    for f in facets.iter().filter(|f| f.kind == FacetKind::Pattern).take(1) {
        parts.push(format!("pattern {}", one_line(&f.value, 32)));
    }
    (!parts.is_empty()).then(|| one_line(&parts.join(", "), MAX_SUMMARY))
}

/// The summary of a simple type definition as it is written: its facets, or what it lists or unites.
pub fn of_simple(definition: &SimpleTypeDef) -> Option<String> {
    match &definition.kind {
        SimpleTypeKind::Restriction { facets, .. } => summary(facets),
        SimpleTypeKind::List { item_type, .. } => Some(format!("list of {}", item_type.as_ref().map_or("values", |t| t.name.local.as_str()))),
        SimpleTypeKind::Union { member_types, inline_members } => {
            let mut names: Vec<String> = member_types.iter().take(SHOWN_VALUES).map(|t| one_line(&t.name.local, 24)).collect();
            if member_types.len() + inline_members.len() > names.len() {
                names.push("…".to_owned());
            }
            Some(one_line(&format!("union of {}", names.join(", ")), MAX_SUMMARY))
        }
        SimpleTypeKind::Missing => None,
    }
}
