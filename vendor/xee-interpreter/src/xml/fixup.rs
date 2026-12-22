// XmlCraft patch: namespace fix-up of a built tree before it is written.

use xot::{Node, Xot};

/// Give every element in no namespace that would be written inside a default namespace its `xmlns=""`. xot writes such an
/// element without a prefix and without the declaration, so that, read again, it is in the default namespace.
pub fn undeclare_default_namespaces(xot: &mut Xot, node: Node) {
    let empty_prefix = xot.empty_prefix();
    let no_namespace = xot.no_namespace();
    let mut found = Vec::new();
    // Each node, and whether a default namespace is in force around it. (A stack, not recursion: trees can be deep.)
    let mut stack = vec![(node, false)];
    while let Some((node, around)) = stack.pop() {
        let mut inside = around;
        if let Some(name) = xot.element(node).map(|element| element.name()) {
            inside = xot.namespaces(node).get(empty_prefix).map_or(around, |ns| *ns != no_namespace);
            if inside && xot.namespace_for_name(name) == no_namespace {
                found.push(node);
                inside = false;
            }
        }
        stack.extend(xot.children(node).map(|child| (child, inside)));
    }
    for element in found {
        xot.namespaces_mut(element).insert(empty_prefix, no_namespace);
    }
}
