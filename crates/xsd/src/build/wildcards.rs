//! Wildcards: the namespaces and names they allow, and the intersection and union of two of them (the rules for combining the attribute
//! wildcards of attribute groups and of a type with its base).
//!
//! XSD 1.0 can write only some sets of namespaces: all, a list, or all but the target namespace (and no namespace). XSD 1.1 adds
//! `notNamespace` (all but a list) and `notQName` (all but some names), and with them every union and intersection can be written
//! (Structures 1.1 §3.10.6.3, §3.10.6.4). Read as 1.0, a result 1.0 cannot write is refused (`None`), as 1.0 says.

use xmlcraft_datatypes::XsdVersion;
use xmlcraft_syntax::Code;

use super::Builder;
use crate::model::{self, NotQName, QName};
use crate::schema::{NamespaceSet, Wildcard};

impl Builder<'_> {
    /// The wildcard `w` of a definition in document `doc`. A name `notQName` leaves out that is in a namespace the wildcard does not
    /// allow anyway is a mistake (Wildcard Properties Correct 4, XSD 1.1 §3.10.6.1).
    pub(super) fn wildcard(&mut self, doc: usize, w: &model::Wildcard) -> Wildcard {
        let out = self.wildcard_unchecked(doc, w);
        for name in &out.not_names {
            if !out.constraint.allows(name.namespace.as_deref()) {
                self.report(
                    doc,
                    Code::XsdComponent,
                    w.span.clone(),
                    &["wildcard", &format!("notQName leaves out '{name}', whose namespace the wildcard does not allow anyway")],
                );
            }
        }
        out
    }

    /// The wildcard `w`, without reporting its mistakes.
    pub(super) fn wildcard_unchecked(&self, doc: usize, w: &model::Wildcard) -> Wildcard {
        let target = self.namespace_of(doc);
        let mut out = Wildcard::new(NamespaceSet::from_constraint(&w.namespace, target.as_deref()), w.process_contents);
        for item in &w.not_qname {
            match item {
                NotQName::Name(name) => out.not_names.push(name.clone()),
                NotQName::Defined => out.not_defined = true,
                NotQName::DefinedSibling => out.not_sibling = true,
            }
        }
        out.not_names.sort_unstable();
        out.not_names.dedup();
        out
    }
}

fn contains(list: &[Option<String>], n: &Option<String>) -> bool {
    list.contains(n)
}

/// Whether XSD 1.0 can write the set: all but a list only as `##other` (no namespace, and the target namespace if there is one).
fn writable_in_1_0(set: &NamespaceSet) -> bool {
    match set {
        NamespaceSet::Not(list) => list.contains(&None) && list.iter().filter(|n| n.is_some()).count() <= 1,
        NamespaceSet::Any | NamespaceSet::List(_) => true,
    }
}

/// The namespaces both sets allow (XSD 1.1 §3.10.6.4); `None` when the version cannot write that.
pub(super) fn intersect(a: &NamespaceSet, b: &NamespaceSet, version: XsdVersion) -> Option<NamespaceSet> {
    use NamespaceSet::*;
    let out = match (a, b) {
        (Any, other) | (other, Any) => other.clone(),
        (Not(x), Not(y)) => {
            let mut all = x.clone();
            all.extend(y.iter().filter(|n| !contains(x, n)).cloned());
            Not(all)
        }
        (Not(_), List(list)) => List(list.iter().filter(|n| a.allows(n.as_deref())).cloned().collect()),
        (List(list), Not(_)) => List(list.iter().filter(|n| b.allows(n.as_deref())).cloned().collect()),
        (List(x), List(y)) => List(x.iter().filter(|n| y.contains(n)).cloned().collect()),
    };
    (version == XsdVersion::V1_1 || writable_in_1_0(&out)).then_some(out)
}

/// The namespaces either set allows (XSD 1.1 §3.10.6.3); `None` when the version cannot write that.
pub(super) fn union(a: &NamespaceSet, b: &NamespaceSet, version: XsdVersion) -> Option<NamespaceSet> {
    use NamespaceSet::*;
    let out = match (a, b) {
        (Any, _) | (_, Any) => Any,
        (Not(x), Not(y)) => {
            let both: Vec<Option<String>> = x.iter().filter(|n| contains(y, n)).cloned().collect();
            if both.is_empty() { Any } else { Not(both) }
        }
        (Not(negated), List(list)) | (List(list), Not(negated)) => {
            let left: Vec<Option<String>> = negated.iter().filter(|n| !contains(list, n)).cloned().collect();
            if left.is_empty() { Any } else { Not(left) }
        }
        (List(x), List(y)) => {
            let mut all = x.clone();
            all.extend(y.iter().filter(|n| !contains(x, n)).cloned());
            List(all)
        }
    };
    (version == XsdVersion::V1_1 || writable_in_1_0(&out)).then_some(out)
}

fn sorted(mut names: Vec<QName>) -> Vec<QName> {
    names.sort_unstable();
    names.dedup();
    names
}

/// Combine two wildcards by intersection; the processing is the first one's. The names left out are those of either that the other's
/// namespaces allow, and `##defined` if either has it.
pub(super) fn intersect_wildcards(first: &Wildcard, second: &Wildcard, version: XsdVersion) -> Option<Wildcard> {
    let mut out = Wildcard::new(intersect(&first.constraint, &second.constraint, version)?, first.process_contents);
    let names = first
        .not_names
        .iter()
        .filter(|n| second.constraint.allows(n.namespace.as_deref()))
        .chain(second.not_names.iter().filter(|n| first.constraint.allows(n.namespace.as_deref())))
        .cloned()
        .collect();
    out.not_names = sorted(names);
    out.not_defined = first.not_defined || second.not_defined;
    Some(out)
}

/// Combine two wildcards by union; the processing is the first one's. The names left out are those of either that the other does not
/// allow, and `##defined` if both have it.
pub(super) fn union_wildcards(first: &Wildcard, second: &Wildcard, version: XsdVersion) -> Option<Wildcard> {
    let mut out = Wildcard::new(union(&first.constraint, &second.constraint, version)?, first.process_contents);
    let names =
        first.not_names.iter().filter(|n| !second.allows_name(n)).chain(second.not_names.iter().filter(|n| !first.allows_name(n))).cloned().collect();
    out.not_names = sorted(names);
    out.not_defined = first.not_defined && second.not_defined;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProcessContents;

    fn n(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    /// The sets XSD 1.0 can write.
    fn sets_1_0() -> Vec<NamespaceSet> {
        let mut sets =
            vec![NamespaceSet::Any, NamespaceSet::Not(vec![None]), NamespaceSet::Not(vec![None, n("a")]), NamespaceSet::Not(vec![None, n("b")])];
        for list in [
            vec![],
            vec![None],
            vec![n("a")],
            vec![n("b")],
            vec![n("a"), n("b")],
            vec![None, n("a")],
            vec![None, n("c")],
            vec![n("a"), n("c")],
            vec![None, n("a"), n("b")],
        ] {
            sets.push(NamespaceSet::List(list));
        }
        sets
    }

    /// And those of `notNamespace` in XSD 1.1.
    fn sets_1_1() -> Vec<NamespaceSet> {
        let mut sets = sets_1_0();
        for list in [vec![n("a")], vec![n("a"), n("b")], vec![None, n("a"), n("c")]] {
            sets.push(NamespaceSet::Not(list));
        }
        sets
    }

    // The namespaces to ask about: the ones the sets mention, none, and one nothing mentions.
    fn universe() -> Vec<Option<&'static str>> {
        vec![None, Some("a"), Some("b"), Some("c"), Some("z")]
    }

    #[test]
    fn the_intersection_allows_what_both_allow() {
        for version in [XsdVersion::V1_0, XsdVersion::V1_1] {
            let sets = if version == XsdVersion::V1_0 { sets_1_0() } else { sets_1_1() };
            for a in &sets {
                for b in &sets {
                    match intersect(a, b, version) {
                        Some(both) => {
                            for ns in universe() {
                                assert_eq!(both.allows(ns), a.allows(ns) && b.allows(ns), "{a:?} and {b:?}, {ns:?}");
                            }
                        }
                        // XSD 1.0 cannot write all but two namespaces (and no namespace); XSD 1.1 can write every intersection.
                        None => assert!(
                            version == XsdVersion::V1_0
                                && matches!((a, b), (NamespaceSet::Not(x), NamespaceSet::Not(y)) if x != y && x.len() == 2 && y.len() == 2),
                            "{a:?} and {b:?} can be written in {version:?}"
                        ),
                    }
                }
            }
        }
    }

    #[test]
    fn the_union_allows_what_either_allows() {
        for version in [XsdVersion::V1_0, XsdVersion::V1_1] {
            let sets = if version == XsdVersion::V1_0 { sets_1_0() } else { sets_1_1() };
            for a in &sets {
                for b in &sets {
                    match union(a, b, version) {
                        Some(either) => {
                            for ns in universe() {
                                assert_eq!(either.allows(ns), a.allows(ns) || b.allows(ns), "{a:?} and {b:?}, {ns:?}");
                            }
                        }
                        None => {
                            // The only union 1.0 cannot write: all but one namespace together with no namespace.
                            let unwritable = |negated: &NamespaceSet, list: &NamespaceSet| matches!((negated, list), (NamespaceSet::Not(x), NamespaceSet::List(l)) if x.len() == 2 && l.contains(&None) && !x.iter().all(|m| l.contains(m)));
                            assert!(
                                version == XsdVersion::V1_0 && (unwritable(a, b) || unwritable(b, a)),
                                "{a:?} and {b:?} can be written in {version:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_names_left_out_combine_as_1_1_says() {
        let q = |ns: &str, local: &str| QName::new(Some(ns), local);
        let mut a = Wildcard::new(NamespaceSet::List(vec![n("a"), n("b")]), ProcessContents::Lax);
        a.not_names = vec![q("a", "x"), q("b", "y")];
        a.not_defined = true;
        let mut b = Wildcard::new(NamespaceSet::List(vec![n("a")]), ProcessContents::Strict);
        b.not_names = vec![q("a", "z")];
        // Union: a name stays out only where the other does not let it in either.
        let either = union_wildcards(&a, &b, XsdVersion::V1_1).expect("a union");
        assert_eq!(either.not_names, vec![q("b", "y")]);
        assert!(!either.not_defined, "##defined stays only when both have it");
        assert_eq!(either.process_contents, ProcessContents::Lax);
        // Intersection: a name stays out where the other's namespaces let it in.
        let both = intersect_wildcards(&a, &b, XsdVersion::V1_1).expect("an intersection");
        assert_eq!(both.constraint, NamespaceSet::List(vec![n("a")]));
        assert_eq!(both.not_names, vec![q("a", "x"), q("a", "z")]);
        assert!(both.not_defined);
    }
}
