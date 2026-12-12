//! XSD 1.1 in the reader: which version a schema document asks to be read by, and what is done to a document read as 1.1 before it is
//! read (XSD 1.1 Part 1 §4.2.2 makes the reader work on a pre-processed copy of the document; here that is the tree of elements, so
//! every position in it stays where it was written).
//!
//! What XSD 1.1 adds and is not supported yet is taken out of the tree and recorded ([`Unsupported`]), so the rest of the reader sees an
//! XSD 1.0 document and a document validated against the schema is told it was not fully checked. Later slices of the 1.1 work replace
//! the taking out with reading.

use xmlcraft_datatypes::{Decimal, XsdVersion, collapse};

use crate::dom::{Dom, El};
use crate::model::Unsupported;
use crate::reader::XSD_NAMESPACE;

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
        visits += 1;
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
            && !matches!(collapse(&max.value).as_str(), "0" | "1")
        {
            many_in_all =
                Some(Unsupported { what: "an element of an xs:all group that may occur more than once".to_owned(), span: max.name_range.clone() });
        }
        // The children.
        let mut kept = Vec::new();
        let mut dropped_children = Vec::new();
        for &c in &el.children {
            match dom.elements.get(c).and_then(|child| unsupported_element(el, child).map(|what| (what, child.name_range.clone()))) {
                Some((what, span)) => dropped_children.push(Unsupported { what, span }),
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
        found.extend(dropped_attributes);
        found.extend(many_in_all);
        found.extend(dropped_children);
    }
    found.sort_by_key(|u| (u.span.start, u.span.end));
    found
}
