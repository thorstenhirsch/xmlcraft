//! The prefixes a result needs that nothing in it declares (copied attributes, computed names).

use std::collections::{HashMap, HashSet};

use xot::{NamespaceId, NodeEdge, PrefixId, Xot};

/// Declare a prefix on `top` for each namespace that a name in it is in and that no declaration in scope names: `n0`, `n1`… in the
/// order the names come, passing over the prefixes the tree declares itself. The `xml` namespace has its prefix already.
///
/// (Xot's `create_missing_prefixes` numbers them in the order of a hash set, so that one result could be written two ways, starts at
/// `n0` also where the result declares that for something else, and makes up a prefix for the `xml` namespace.)
pub fn declare_missing_prefixes(xot: &mut Xot, top: xot::Node) {
    if !xot.is_element(top) {
        return;
    }
    let (missing, taken) = missing_namespaces(xot, top);
    let mut number = 0_usize;
    for namespace in missing {
        let mut prefix = format!("n{number}");
        // (Ends: the tree declares finitely many.)
        while taken.contains(&prefix) {
            number = number.saturating_add(1);
            prefix = format!("n{number}");
        }
        number = number.saturating_add(1);
        let prefix = xot.add_prefix(&prefix);
        xot.namespaces_mut(top).insert(prefix, namespace);
    }
}

/// The namespaces no declaration in scope names, in the order of the names that are in them, and the prefixes declared in the tree.
fn missing_namespaces(xot: &Xot, top: xot::Node) -> (Vec<NamespaceId>, HashSet<String>) {
    let (none, xml, empty) = (xot.no_namespace(), xot.xml_namespace(), xot.empty_prefix());
    let mut scope = Scope::default();
    let mut missing = Vec::new();
    let mut seen = HashSet::new();
    let mut taken = HashSet::new();
    for edge in xot.traverse(top) {
        match edge {
            NodeEdge::Start(node) => {
                let Some(element) = xot.element(node) else { continue };
                scope.open.push(scope.declared.len());
                for (prefix, namespace) in xot.namespaces(node).iter() {
                    taken.insert(xot.prefix_str(prefix).to_owned());
                    scope.declare(prefix, *namespace, prefix != empty);
                }
                // An element may be named by the default namespace; an attribute needs a prefix.
                let attributes = xot.attributes(node);
                let names = std::iter::once((element.name(), false)).chain(attributes.keys().map(|name| (name, true)));
                for (name, attribute) in names {
                    let namespace = xot.namespace_for_name(name);
                    if namespace != none && namespace != xml && !scope.names(namespace, attribute) && seen.insert(namespace) {
                        missing.push(namespace);
                    }
                }
            }
            NodeEdge::End(node) => {
                if xot.is_element(node) {
                    scope.leave(empty);
                }
            }
        }
    }
    (missing, taken)
}

/// The declarations in scope while a tree is walked, kept so that asking whether a namespace has a prefix costs nothing.
#[derive(Default)]
struct Scope {
    /// What each prefix stands for, the innermost declaration last.
    bound: HashMap<PrefixId, Vec<NamespaceId>>,
    /// The prefixes declared by the elements that are open, in order, and how many there were when each of those began.
    declared: Vec<PrefixId>,
    open: Vec<usize>,
    /// How many prefixes stand for each namespace now: all of them, and those that are not the empty one.
    standing: HashMap<NamespaceId, (usize, usize)>,
}

impl Scope {
    fn count(&mut self, namespace: NamespaceId, prefixed: bool, more: bool) {
        let (all, with_prefix) = self.standing.entry(namespace).or_default();
        let step = |n: &mut usize| *n = if more { n.saturating_add(1) } else { n.saturating_sub(1) };
        step(all);
        if prefixed {
            step(with_prefix);
        }
    }

    fn declare(&mut self, prefix: PrefixId, namespace: NamespaceId, prefixed: bool) {
        let stack = self.bound.entry(prefix).or_default();
        let shadowed = stack.last().copied();
        stack.push(namespace);
        self.declared.push(prefix);
        if let Some(shadowed) = shadowed {
            self.count(shadowed, prefixed, false);
        }
        self.count(namespace, prefixed, true);
    }

    fn leave(&mut self, empty: PrefixId) {
        let from = self.open.pop().unwrap_or_default();
        while self.declared.len() > from {
            let Some(prefix) = self.declared.pop() else { break };
            let Some(stack) = self.bound.get_mut(&prefix) else { continue };
            let gone = stack.pop();
            let back = stack.last().copied();
            if let Some(gone) = gone {
                self.count(gone, prefix != empty, false);
            }
            if let Some(back) = back {
                self.count(back, prefix != empty, true);
            }
        }
    }

    fn names(&self, namespace: NamespaceId, with_prefix: bool) -> bool {
        self.standing.get(&namespace).is_some_and(|&(all, prefixed)| if with_prefix { prefixed > 0 } else { all > 0 })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// The element `name` in `namespace`, with an attribute of that namespace when asked, under `parent`.
    fn add(xot: &mut Xot, parent: xot::Node, name: &str, namespace: &str, attribute: bool) -> xot::Node {
        let namespace = xot.add_namespace(namespace);
        let name = xot.add_name_ns(name, namespace);
        let element = xot.new_element(name);
        xot.append(parent, element).expect("appends");
        if attribute {
            xot.attributes_mut(element).insert(name, "v".to_owned());
        }
        element
    }

    fn written(xot: &mut Xot, top: xot::Node) -> String {
        declare_missing_prefixes(xot, top);
        xot.to_string(top).expect("every name has a prefix")
    }

    #[test]
    fn a_declaration_counts_only_where_it_is_in_scope() {
        let mut xot = Xot::new();
        let document = xot.parse(r#"<top><first xmlns:p="urn:p"/><second xmlns="urn:d"/></top>"#).expect("parses");
        let top = xot.document_element(document).expect("root");
        // After `first` and `second` have ended, what they declared does not count; and the default namespace names no attribute.
        add(&mut xot, top, "x", "urn:p", false);
        let second = xot.children(top).nth(1).expect("second");
        add(&mut xot, second, "y", "urn:d", true);
        let text = written(&mut xot, top);
        assert!(text.starts_with(r#"<top xmlns:n0="urn:d" xmlns:n1="urn:p">"#), "{text}");
        assert!(text.contains("<n1:x/>") && text.contains("n0:y=\"v\""), "{text}");
    }

    #[test]
    fn a_redeclared_prefix_stands_for_its_new_namespace_only_while_it_is_open() {
        let built = |inside: bool| {
            let mut xot = Xot::new();
            let document = xot.parse(r#"<top xmlns:p="urn:outer"><inner xmlns:p="urn:inner"/></top>"#).expect("parses");
            let top = xot.document_element(document).expect("root");
            let parent = if inside { xot.first_child(top).expect("inner") } else { top };
            add(&mut xot, parent, "a", "urn:outer", false);
            written(&mut xot, top)
        };
        // Shadowed inside `inner`, so a prefix is made; after it, `p` stands for the outer namespace again and none is.
        let inside = built(true);
        assert!(inside.contains(r#"xmlns:n0="urn:outer""#) && inside.contains("<n0:a/>"), "{inside}");
        let after = built(false);
        assert!(!after.contains("n0") && after.contains("<p:a/>"), "{after}");
    }
}
