//! XSD 1.1 in the reader: which version a schema document asks to be read by, and what is done to a document read as 1.1 before it is
//! read (XSD 1.1 Part 1 §4.2.2 makes the reader work on a pre-processed copy of the document; here that is the tree of elements, so
//! every position in it stays where it was written).
//!
//! What XSD 1.1 adds and is not supported yet is taken out of the tree and recorded ([`Unsupported`]), so the rest of the reader sees an
//! XSD 1.0 document and a document validated against the schema is told it was not fully checked. Later slices of the 1.1 work replace
//! the taking out with reading.

use xmlcraft_datatypes::{Decimal, SimpleType, XsdVersion, collapse};
use xmlcraft_syntax::{Code, Diagnostic};

use crate::dom::{Dom, El};
use crate::model::{FacetKind, MaxOccurs, QName, Unsupported};
use crate::reader::XSD_NAMESPACE;
use crate::values::qname_list;

/// The namespace of the version control attributes (`vc:minVersion` and the others).
pub const VC_NAMESPACE: &str = "http://www.w3.org/2007/XMLSchema-versioning";

/// The most elements of a document that are visited (the tree holds at most as many; this keeps the walk bounded whatever it holds).
const MAX_VISITS: usize = crate::dom::MAX_ELEMENTS;

fn is_xs(el: &El) -> bool {
    el.namespace.as_deref() == Some(XSD_NAMESPACE)
}

fn vc_attribute<'a>(el: &'a El, local: &str) -> Option<&'a str> {
    el.attrs.iter().find(|a| a.namespace.as_deref() == Some(VC_NAMESPACE) && a.local == local).map(|a| a.value.as_str())
}

/// A `vc:minVersion` or `vc:maxVersion` read as the decimal it is declared as; `None` for a value that is not one.
pub(crate) fn version_number(value: &str) -> Option<Decimal> {
    Decimal::parse(&collapse(value))
}

/// The version the `schema` element of a document asks for: 1.1 when its `vc:minVersion` is a decimal greater than 1.0 (a processor of
/// 1.0 could not read it); otherwise 1.0, which is what a schema is read by unless the person asks for 1.1.
pub fn asked_for(dom: &Dom) -> XsdVersion {
    let Some(root) = dom.root().and_then(|i| dom.elements.get(i)) else { return XsdVersion::V1_0 };
    if !(is_xs(root) && root.local == "schema") {
        return XsdVersion::V1_0;
    }
    let one = Decimal::from_i64(1);
    match vc_attribute(root, "minVersion").and_then(version_number) {
        Some(min) if min > one => XsdVersion::V1_1,
        _ => XsdVersion::V1_0,
    }
}

/// Whether a type is "automatically known" to an XSD 1.1 processor here: the built-in types (`vc:typeAvailable`).
fn type_known(name: &QName) -> bool {
    name.namespace.as_deref() == Some(XSD_NAMESPACE) && (name.local == "anyType" || SimpleType::builtin_in(&name.local, XsdVersion::V1_1).is_some())
}

/// Whether a facet is known here (`vc:facetAvailable`): every facet of XSD 1.1. That includes `assertion`, which is not supported yet:
/// what a schema gives for a processor that has it is kept, and then taken out as unsupported, so that a document is not reported valid
/// because the schema had something else to say to a processor without it.
fn facet_known(name: &QName) -> bool {
    name.namespace.as_deref() == Some(XSD_NAMESPACE) && (FacetKind::from_local(&name.local).is_some() || name.local == "assertion")
}

/// Whether conditional inclusion leaves out the element `at` (XSD 1.1 Part 1 §4.2.2, the version being 1.1). A `vc` attribute whose
/// value is not of its type is a mistake of the schema (Conditional Inclusion Constraints): it is reported, and does not decide.
fn left_out(dom: &Dom, at: usize, problems: &mut Vec<Diagnostic>) -> bool {
    let Some(el) = dom.elements.get(at) else { return false };
    // The version of this processor, V; "1.1" is a decimal, so this is never None.
    let Some(v) = Decimal::parse("1.1") else { return false };
    let mut out = false;
    for attr in el.attrs.iter().filter(|a| a.namespace.as_deref() == Some(VC_NAMESPACE)) {
        let mut bad = |why: String| problems.push(Diagnostic::new(Code::XsdBadValue, attr.value_range.clone(), vec![attr.qname.clone(), why]));
        let not_decimal = || format!("'{}' is not a decimal", attr.value);
        match attr.local.as_str() {
            "minVersion" => match version_number(&attr.value) {
                Some(min) => out |= v < min,
                None => bad(not_decimal()),
            },
            "maxVersion" => match version_number(&attr.value) {
                Some(max) => out |= v >= max,
                None => bad(not_decimal()),
            },
            local @ ("typeAvailable" | "typeUnavailable" | "facetAvailable" | "facetUnavailable") => match qname_list(dom, at, &attr.value) {
                Ok(names) => {
                    let known: fn(&QName) -> bool = if local.starts_with("type") { type_known } else { facet_known };
                    out |= if local.ends_with("Unavailable") { names.iter().all(known) } else { !names.iter().all(known) };
                }
                Err(why) => bad(why),
            },
            // Others are allowed (a later version may add them), and say nothing here.
            _ => {}
        }
    }
    out
}

/// Conditional inclusion (XSD 1.1 Part 1 §4.2.2): take the elements that a processor of XSD 1.1 is to ignore out of `dom`, with all
/// they hold. When the `schema` element itself is ignored, only its `targetNamespace`, `vc:minVersion` and `vc:maxVersion` stay, and
/// nothing in it. What is left is where it was written. The diagnostics are the `vc` attributes whose values are not of their types.
pub(crate) fn include_conditionally(dom: &mut Dom) -> Vec<Diagnostic> {
    let mut problems = Vec::new();
    let Some(root) = dom.root() else { return problems };
    if left_out(dom, root, &mut problems) {
        if let Some(el) = dom.elements.get_mut(root) {
            el.attrs.retain(|a| match a.namespace.as_deref() {
                None => a.local == "targetNamespace",
                Some(ns) => ns == VC_NAMESPACE && matches!(a.local.as_str(), "minVersion" | "maxVersion"),
            });
            el.children.clear();
            let deep = el.deep.clone();
            dom.removed_text.push(deep);
        }
        return problems;
    }
    let mut stack = vec![root];
    let mut visits = 0usize;
    while let Some(at) = stack.pop() {
        visits = visits.saturating_add(1);
        if visits > MAX_VISITS {
            break;
        }
        let children = dom.elements.get(at).map(|el| el.children.clone()).unwrap_or_default();
        let mut kept = Vec::with_capacity(children.len());
        for c in children {
            if left_out(dom, c, &mut problems) {
                if let Some(deep) = dom.elements.get(c).map(|el| el.deep.clone()) {
                    dom.removed_text.push(deep);
                }
            } else {
                kept.push(c);
            }
        }
        stack.extend(kept.iter().rev());
        if let Some(el) = dom.elements.get_mut(at) {
            el.children = kept;
        }
    }
    problems
}

/// An element XSD 1.1 adds that is not supported yet, as a child of `parent`: what it is.
fn unsupported_element(parent: &El, child: &El) -> Option<String> {
    if !is_xs(child) {
        return None;
    }
    match child.local.as_str() {
        "assert" | "assertion" | "alternative" | "openContent" | "defaultOpenContent" | "override" => Some(format!("xs:{}", child.local)),
        // A group reference in an `all` group (a group with a name there is a mistake in either version, left to the reader).
        "any" | "group"
            if parent.local == "all" && (child.local == "any" || child.attrs.iter().any(|a| a.namespace.is_none() && a.local == "ref")) =>
        {
            Some(format!("xs:{} in an xs:all group", child.local))
        }
        _ => None,
    }
}

/// The attributes XSD 1.1 adds to an element and that are not supported yet. `top` says whether the element is a child of `schema`
/// (a local element or attribute declaration may name its `targetNamespace` in 1.1).
fn unsupported_attributes(el: &El, top: bool) -> &'static [&'static str] {
    match el.local.as_str() {
        "schema" => &["defaultAttributes", "xpathDefaultNamespace"],
        "complexType" => &["defaultAttributesApply"],
        "any" | "anyAttribute" => &["notQName", "notNamespace"],
        "attribute" if top => &["inheritable"],
        "attribute" => &["inheritable", "targetNamespace"],
        "element" if !top => &["targetNamespace"],
        "selector" | "field" => &["xpathDefaultNamespace"],
        "unique" | "key" | "keyref" => &["ref"],
        _ => &[],
    }
}

/// Take the XSD 1.1 constructs that are not supported yet out of `dom` and say what they were. The `schema` element itself stays;
/// annotations are not looked into (what is in `appinfo` is not the schema's).
pub(crate) fn take_out_unsupported(dom: &mut Dom) -> Vec<Unsupported> {
    let mut found = Vec::new();
    let Some(root) = dom.root() else { return found };
    let mut stack = vec![(root, false)];
    let mut visits = 0usize;
    while let Some((at, top)) = stack.pop() {
        visits = visits.saturating_add(1);
        if visits > MAX_VISITS {
            break;
        }
        let Some(el) = dom.elements.get(at) else { continue };
        if !is_xs(el) || el.local == "annotation" {
            continue;
        }
        // The attributes.
        let names = unsupported_attributes(el, top);
        let mut dropped_attributes = Vec::new();
        for a in el.attrs.iter().filter(|a| a.namespace.is_none() && names.contains(&a.local.as_str())) {
            dropped_attributes.push(Unsupported { what: format!("the attribute '{}' of xs:{}", a.local, el.local), span: a.name_range.clone() });
        }
        // An element of an `all` group may occur more than once in 1.1.
        let mut many_in_all = None;
        if el.local == "element"
            && let Some(parent) = el.parent.and_then(|p| dom.elements.get(p))
            && is_xs(parent)
            && parent.local == "all"
            && let Some(max) = el.attrs.iter().find(|a| a.namespace.is_none() && a.local == "maxOccurs")
            // Only a value that is one and above 1; one that is not a value at all is the reader's to report.
            && crate::values::max_occurs(&max.value).is_ok_and(|occurs| match occurs {
                MaxOccurs::Bounded(n) => n > 1,
                MaxOccurs::Unbounded => true,
            })
        {
            many_in_all =
                Some(Unsupported { what: "an element of an xs:all group that may occur more than once".to_owned(), span: max.name_range.clone() });
        }
        // The children.
        let mut kept = Vec::new();
        let mut removed_text = Vec::new();
        let mut dropped_children = Vec::new();
        for &c in &el.children {
            match dom
                .elements
                .get(c)
                .and_then(|child| unsupported_element(el, child).map(|what| (what, child.name_range.clone(), child.deep.clone())))
            {
                Some((what, span, deep)) => {
                    dropped_children.push(Unsupported { what, span });
                    removed_text.push(deep);
                }
                None => kept.push(c),
            }
        }
        let child_is_top = el.local == "schema";
        stack.extend(kept.iter().rev().map(|&c| (c, child_is_top)));
        if let Some(el) = dom.elements.get_mut(at) {
            if !dropped_attributes.is_empty() {
                el.attrs.retain(|a| !(a.namespace.is_none() && names.contains(&a.local.as_str())));
            }
            if many_in_all.is_some() {
                el.attrs.retain(|a| !(a.namespace.is_none() && a.local == "maxOccurs"));
            }
            el.children = kept;
        }
        dom.removed_text.extend(removed_text);
        found.extend(dropped_attributes);
        found.extend(many_in_all);
        found.extend(dropped_children);
    }
    found.sort_by_key(|u| (u.span.start, u.span.end));
    found
}
