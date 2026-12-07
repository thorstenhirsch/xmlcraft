//! Pending update lists (XQuery Update Facility 3.0 §2.1, §8): the update primitives an updating query returns, read from the
//! arrays the rewritten query builds ([`crate::update`]), checked as `upd:compatibilityCheck` says (§8.2.1), and applied to a tree
//! as `upd:applyUpdates` says (§8.2.3, in its order; revalidation `skip`, no `upd:put`). The copies of `copy … modify` are
//! modified here, through the host function of the vendored interpreter (`fn:xmlcraft-host`); a document open in the editor is
//! changed through text edits instead ([`crate::edits`]), and the tree application here is what those edits are tested against.

use std::collections::HashMap;

use xee_interpreter::error::{ApplicationError, Error};
use xee_interpreter::function::Function;
use xee_interpreter::sequence::{Item, Sequence};
use xot::{Node, Xot};

use crate::parse::{ERR_NS, XML_NS};

/// The most update primitives one list may hold.
pub(crate) const MAX_PRIMITIVES: usize = 100_000;

/// The kind of an update primitive (§8.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    InsertInto,
    InsertFirst,
    InsertLast,
    InsertBefore,
    InsertAfter,
    InsertAttributes,
    Delete,
    ReplaceNode,
    ReplaceValue,
    ReplaceElementContent,
    Rename,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "insertInto" => Kind::InsertInto,
            "insertFirst" => Kind::InsertFirst,
            "insertLast" => Kind::InsertLast,
            "insertBefore" => Kind::InsertBefore,
            "insertAfter" => Kind::InsertAfter,
            "insertAttributes" => Kind::InsertAttributes,
            "delete" => Kind::Delete,
            "replaceNode" => Kind::ReplaceNode,
            "replaceValue" => Kind::ReplaceValue,
            "replaceElementContent" => Kind::ReplaceElementContent,
            "rename" => Kind::Rename,
            _ => return None,
        })
    }

    /// The primitive's name in the specification (`upd:insertBefore` without the prefix).
    pub fn name(self) -> &'static str {
        match self {
            Kind::InsertInto => "insertInto",
            Kind::InsertFirst => "insertIntoAsFirst",
            Kind::InsertLast => "insertIntoAsLast",
            Kind::InsertBefore => "insertBefore",
            Kind::InsertAfter => "insertAfter",
            Kind::InsertAttributes => "insertAttributes",
            Kind::Delete => "delete",
            Kind::ReplaceNode => "replaceNode",
            Kind::ReplaceValue => "replaceValue",
            Kind::ReplaceElementContent => "replaceElementContent",
            Kind::Rename => "rename",
        }
    }

    /// The step of `upd:applyUpdates` (§8.2.3 rule 2, a–e) the primitive is applied in.
    pub(crate) fn step(self) -> u8 {
        match self {
            Kind::InsertInto | Kind::InsertAttributes | Kind::ReplaceValue | Kind::Rename => 0,
            Kind::InsertBefore | Kind::InsertAfter | Kind::InsertFirst | Kind::InsertLast => 1,
            Kind::ReplaceNode => 2,
            Kind::ReplaceElementContent => 3,
            Kind::Delete => 4,
        }
    }
}

/// An expanded name with the prefix it was written with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QName {
    pub local: String,
    pub namespace: String,
    pub prefix: String,
}

/// One update primitive. `nodes` are the content (insertions, the replacement of `replaceNode`); `value` the new string value
/// (`replaceValue`, `replaceElementContent`, where an empty string means no text node); `name` the new name (`rename`).
#[derive(Clone, Debug)]
pub struct Primitive {
    pub kind: Kind,
    pub target: Node,
    pub nodes: Vec<Node>,
    pub value: String,
    pub name: Option<QName>,
}

/// An error in the W3C error namespace (`err:XUDY0015`).
pub(crate) fn update_error(code: &str, message: impl Into<String>) -> Error {
    let name = xot::xmlname::OwnedName::new(code.to_owned(), ERR_NS.to_owned(), "err".to_owned());
    Error::Application(Box::new(ApplicationError::new(name, message.into())))
}

fn malformed() -> Error {
    update_error("XMLC0002", "a pending update list is malformed (a bug)")
}

/// The update primitives of a pending update list as the rewritten query returns it (a sequence of arrays).
pub(crate) fn decode(xot: &Xot, list: &Sequence) -> Result<Vec<Primitive>, Error> {
    let mut out = Vec::new();
    for item in list.iter() {
        if out.len() >= MAX_PRIMITIVES {
            return Err(update_error("XMLC0006", format!("the query makes more than {MAX_PRIMITIVES} updates")));
        }
        let Item::Function(Function::Array(array)) = item else { return Err(malformed()) };
        let member = |i: usize| array.index(i).ok_or_else(malformed);
        let kind = Kind::parse(&member(0)?.string_value(xot)?).ok_or_else(malformed)?;
        let target = member(1)?.nodes().next().ok_or_else(malformed)??;
        let nodes = member(2)?.nodes().collect::<Result<Vec<_>, _>>()?;
        let value = match member(3)?.iter().next() {
            Some(i) => i.string_value(xot)?,
            None => String::new(),
        };
        let parts: Vec<String> = member(4)?.iter().map(|i| i.string_value(xot)).collect::<Result<_, _>>()?;
        let name = match parts.as_slice() {
            [local, namespace, prefix] => Some(QName { local: local.clone(), namespace: namespace.clone(), prefix: prefix.clone() }),
            [] => None,
            _ => return Err(malformed()),
        };
        if kind == Kind::Rename && name.is_none() {
            return Err(malformed());
        }
        out.push(Primitive { kind, target, nodes, value, name });
    }
    Ok(out)
}

/// The expanded name of a node (element, attribute, PI target), when it has one.
pub(crate) fn node_name(xot: &Xot, node: Node) -> Option<(String, String)> {
    let id = xot.node_name(node)?;
    let (local, ns) = xot.name_ns_str(id);
    Some((local.to_owned(), ns.to_owned()))
}

/// The namespace a prefix is bound to in scope at `element` (`""` for the empty prefix without a default namespace; `None` for an
/// unbound prefix).
pub(crate) fn in_scope(xot: &Xot, element: Node, prefix: &str) -> Option<String> {
    if prefix == "xml" {
        return Some(XML_NS.to_owned());
    }
    let id = xot.prefix(prefix);
    let ns = id.and_then(|p| xot.namespace_for_prefix(element, p)).map(|n| xot.namespace_str(n).to_owned());
    match ns {
        Some(n) => Some(n),
        None if prefix.is_empty() => Some(String::new()),
        None => None,
    }
}

/// The prefix an attribute of the content was written with (looked up where it was built), or `None`.
pub(crate) fn attribute_prefix(xot: &Xot, attribute: Node, namespace: &str) -> Option<String> {
    if namespace.is_empty() {
        return Some(String::new());
    }
    if namespace == XML_NS {
        return Some("xml".to_owned());
    }
    let ns = xot.namespace(namespace)?;
    let at = xot.parent(attribute).unwrap_or(attribute);
    xot.prefix_for_namespace(at, ns).map(|p| xot.prefix_str(p).to_owned()).filter(|p| !p.is_empty())
}

/// A namespace binding a primitive adds to an element (§8.2.1 rule 6): the element, the prefix, the namespace.
fn bindings(xot: &Xot, p: &Primitive) -> Vec<(Node, String, String)> {
    let mut out = Vec::new();
    let attributes = |nodes: &[Node], on: Node, out: &mut Vec<(Node, String, String)>| {
        for &a in nodes {
            if let Some((_, ns)) = node_name(xot, a).filter(|(_, ns)| !ns.is_empty())
                && let Some(prefix) = attribute_prefix(xot, a, &ns)
            {
                out.push((on, prefix, ns));
            }
        }
    };
    match p.kind {
        Kind::InsertAttributes => attributes(&p.nodes, p.target, &mut out),
        Kind::ReplaceNode if xot.is_attribute_node(p.target) => {
            if let Some(parent) = xot.parent(p.target) {
                attributes(&p.nodes, parent, &mut out);
            }
        }
        Kind::Rename => {
            if let Some(q) = &p.name {
                if xot.is_element(p.target) {
                    out.push((p.target, q.prefix.clone(), q.namespace.clone()));
                } else if xot.is_attribute_node(p.target)
                    && !q.namespace.is_empty()
                    && !q.prefix.is_empty()
                    && let Some(parent) = xot.parent(p.target)
                {
                    out.push((parent, q.prefix.clone(), q.namespace.clone()));
                }
            }
        }
        _ => {}
    }
    out
}

/// `upd:compatibilityCheck` (§8.2.1), the conflicts with the bindings already on the elements (XUDY0023, which the insert,
/// replace and rename expressions raise, checked here once for the whole list), and the attributes that would share a name at the
/// end (XUDY0021, §8.2.3 rule 5).
pub(crate) fn check(xot: &Xot, list: &[Primitive]) -> Result<(), Error> {
    let mut seen: HashMap<(u8, Node), ()> = HashMap::new();
    for p in list {
        let (group, code, what) = match p.kind {
            Kind::Rename => (0u8, "XUDY0015", "renamed"),
            Kind::ReplaceNode => (1, "XUDY0016", "replaced"),
            Kind::ReplaceValue | Kind::ReplaceElementContent => (2, "XUDY0017", "given a new value"),
            _ => continue,
        };
        if seen.insert((group, p.target), ()).is_some() {
            let name = node_name(xot, p.target).map(|(l, _)| format!(" ({l})")).unwrap_or_default();
            return Err(update_error(code, format!("a node{name} is {what} more than once")));
        }
    }
    let mut bound: HashMap<(Node, String), String> = HashMap::new();
    for p in list {
        for (element, prefix, ns) in bindings(xot, p) {
            if let Some(existing) = in_scope(xot, element, &prefix)
                && existing != ns
                && !(prefix.is_empty() && p.kind != Kind::Rename)
            {
                let shown = if prefix.is_empty() { "the default namespace".to_owned() } else { format!("the prefix '{prefix}'") };
                return Err(update_error("XUDY0023", format!("{shown} is bound to '{existing}' on the element; the update would bind it to '{ns}'")));
            }
            match bound.get(&(element, prefix.clone())) {
                Some(other) if *other != ns => {
                    return Err(update_error(
                        "XUDY0024",
                        format!("the updates bind the prefix '{prefix}' to '{other}' and to '{ns}' on one element"),
                    ));
                }
                _ => {
                    bound.insert((element, prefix), ns);
                }
            }
        }
    }
    duplicate_attributes(xot, list)
}

/// XUDY0021 for attributes: the names each changed element's attributes have after the list is applied.
fn duplicate_attributes(xot: &Xot, list: &[Primitive]) -> Result<(), Error> {
    let mut elements: Vec<Node> = Vec::new();
    for p in list {
        let element = match p.kind {
            Kind::InsertAttributes => Some(p.target),
            Kind::Rename | Kind::ReplaceNode if xot.is_attribute_node(p.target) => xot.parent(p.target),
            _ => None,
        };
        if let Some(e) = element
            && !elements.contains(&e)
        {
            elements.push(e);
        }
    }
    for e in elements {
        // (node, name) of each attribute after steps a, c and e.
        let mut attrs: Vec<(Option<Node>, (String, String))> = Vec::new();
        for a in attribute_nodes(xot, e) {
            if let Some(n) = node_name(xot, a) {
                attrs.push((Some(a), n));
            }
        }
        for p in list.iter().filter(|p| p.kind.step() == 0) {
            if p.kind == Kind::InsertAttributes && p.target == e {
                attrs.extend(p.nodes.iter().filter_map(|&a| node_name(xot, a).map(|n| (None, n))));
            }
            if p.kind == Kind::Rename
                && let Some(q) = &p.name
                && let Some(slot) = attrs.iter_mut().find(|(n, _)| *n == Some(p.target))
            {
                slot.1 = (q.local.clone(), q.namespace.clone());
            }
        }
        for p in list.iter().filter(|p| p.kind == Kind::ReplaceNode) {
            if let Some(i) = attrs.iter().position(|(n, _)| *n == Some(p.target)) {
                attrs.remove(i);
                attrs.extend(p.nodes.iter().filter_map(|&a| node_name(xot, a).map(|n| (None, n))));
            }
        }
        for p in list.iter().filter(|p| p.kind == Kind::Delete) {
            attrs.retain(|(n, _)| *n != Some(p.target));
        }
        let mut names: Vec<&(String, String)> = attrs.iter().map(|(_, n)| n).collect();
        names.sort();
        if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) {
            return Err(update_error("XUDY0021", format!("an element would have two attributes named '{}'", w[0].0)));
        }
    }
    Ok(())
}

/// The attribute nodes of an element.
pub(crate) fn attribute_nodes(xot: &Xot, element: Node) -> Vec<Node> {
    xot.attribute_nodes(element).collect()
}

fn xot_error(e: xot::Error) -> Error {
    update_error("XUDY0021", format!("the update cannot be applied to the tree: {e}"))
}

/// The id of a name, made if new.
fn name_id(xot: &mut Xot, local: &str, namespace: &str) -> xot::NameId {
    let ns = xot.add_namespace(namespace);
    xot.add_name_ns(local, ns)
}

/// Declare `prefix` for `namespace` on `element` unless that binding is in scope there.
fn ensure_prefix(xot: &mut Xot, element: Node, prefix: &str, namespace: &str) {
    if prefix == "xml" || (prefix.is_empty() && namespace.is_empty()) || !xot.is_element(element) {
        return;
    }
    if in_scope(xot, element, prefix).as_deref() == Some(namespace) {
        return;
    }
    let p = xot.add_prefix(prefix);
    let n = xot.add_namespace(namespace);
    xot.namespaces_mut(element).insert(p, n);
}

/// Copy a node of the content (or a replacement) for the tree: a new node, which keeps the prefixes its names were written with.
fn content_copy(xot: &mut Xot, node: Node) -> Node {
    if xot.is_attribute_node(node) {
        return xot.clone_node(node);
    }
    xot.clone_with_prefixes(node)
}

/// Give an attribute node a new name in place (xot has no setter: the value of a new attribute node is moved in).
fn rename_attribute(xot: &mut Xot, attribute: Node, name: xot::NameId) {
    let value = xot.attribute_node(attribute).map(|a| a.value().to_owned()).unwrap_or_default();
    let fresh = xot.new_attribute_node(name, value);
    let moved = xot.value(fresh).clone();
    *xot.value_mut(attribute) = moved;
    // (A parentless node: removing it detaches nothing.)
    let _ = xot.remove(fresh);
}

/// `upd:applyUpdates` (§8.2.3) on the tree, after [`check`]: steps a–e in order, then adjacent text merged and empty text removed
/// under every parent that changed. Revalidation is `skip`; there is no `upd:put`.
pub(crate) fn apply(xot: &mut Xot, list: &[Primitive]) -> Result<(), Error> {
    check(xot, list)?;
    let consolidating = true;
    // (Without consolidation: xot would merge text nodes as they become adjacent, and free nodes this code still holds.)
    xot.set_text_consolidation(false);
    let result = apply_steps(xot, list);
    if let Ok(parents) = &result {
        for &parent in parents {
            normalize_text(xot, parent);
        }
    }
    xot.set_text_consolidation(consolidating);
    result.map(|_| ())
}

fn apply_steps(xot: &mut Xot, list: &[Primitive]) -> Result<Vec<Node>, Error> {
    let mut touched: Vec<Node> = Vec::new();
    let touch = |n: Option<Node>, touched: &mut Vec<Node>| {
        if let Some(n) = n
            && !touched.contains(&n)
        {
            touched.push(n);
        }
    };
    // The tree keeps one attribute per name, so an attribute is inserted only after the one of its name has gone: deletes and
    // replacements of attributes are made first (nothing else in the list depends on when an attribute leaves its element),
    // and in step a, renames of attributes before insertions. [`check`] has made sure no two attributes share a name at the end.
    let early = |p: &&Primitive| matches!(p.kind, Kind::Delete | Kind::ReplaceNode) && xot.is_attribute_node(p.target);
    let mut first: Vec<&Primitive> = list.iter().filter(early).collect();
    // (replaceNode before delete, as steps c and e: a replaced attribute that is also deleted is replaced.)
    first.sort_by_key(|p| p.kind.step());
    let mut ordered: Vec<&Primitive> = first.clone();
    for step in 0..5u8 {
        let mut in_step: Vec<&Primitive> = list.iter().filter(|p| p.kind.step() == step && !first.iter().any(|f| std::ptr::eq(*f, *p))).collect();
        if step == 0 {
            in_step.sort_by_key(|p| !(p.kind == Kind::Rename && xot.is_attribute_node(p.target)));
        }
        ordered.extend(in_step);
    }
    {
        for p in ordered {
            let t = p.target;
            match p.kind {
                Kind::InsertInto | Kind::InsertLast => {
                    for &n in &p.nodes {
                        let c = content_copy(xot, n);
                        xot.append(t, c).map_err(xot_error)?;
                    }
                    touch(Some(t), &mut touched);
                }
                Kind::InsertFirst => {
                    for &n in p.nodes.iter().rev() {
                        let c = content_copy(xot, n);
                        xot.prepend(t, c).map_err(xot_error)?;
                    }
                    touch(Some(t), &mut touched);
                }
                Kind::InsertBefore => {
                    for &n in &p.nodes {
                        let c = content_copy(xot, n);
                        xot.insert_before(t, c).map_err(xot_error)?;
                    }
                    touch(xot.parent(t), &mut touched);
                }
                Kind::InsertAfter => {
                    let mut at = t;
                    for &n in &p.nodes {
                        let c = content_copy(xot, n);
                        xot.insert_after(at, c).map_err(xot_error)?;
                        at = c;
                    }
                    touch(xot.parent(t), &mut touched);
                }
                Kind::InsertAttributes => {
                    for &a in &p.nodes {
                        let c = content_copy(xot, a);
                        if let Some((_, ns)) = node_name(xot, a)
                            && let Some(prefix) = attribute_prefix(xot, a, &ns)
                        {
                            ensure_prefix(xot, t, &prefix, &ns);
                        }
                        xot.append_attribute_node(t, c).map_err(xot_error)?;
                    }
                }
                Kind::ReplaceValue => {
                    if xot.is_attribute_node(t) {
                        if let Some(a) = xot.attribute_node_mut(t) {
                            a.set_value(p.value.clone());
                        }
                    } else if xot.is_text(t) {
                        if let Some(text) = xot.text_mut(t) {
                            text.set(p.value.clone());
                        }
                        touch(xot.parent(t), &mut touched);
                    } else if xot.is_comment(t) {
                        if let Some(c) = xot.comment_mut(t) {
                            c.set(p.value.clone()).map_err(xot_error)?;
                        }
                    } else if let Some(pi) = xot.processing_instruction_mut(t) {
                        pi.set_data(if p.value.is_empty() { None } else { Some(p.value.clone()) });
                    }
                }
                Kind::Rename => {
                    let Some(q) = &p.name else { continue };
                    if xot.is_element(t) {
                        let id = name_id(xot, &q.local, &q.namespace);
                        xot.set_element_name(t, id);
                        ensure_prefix(xot, t, &q.prefix, &q.namespace);
                    } else if xot.is_attribute_node(t) {
                        let id = name_id(xot, &q.local, &q.namespace);
                        rename_attribute(xot, t, id);
                        // (An attribute in a namespace needs a prefix: an empty one binds nothing; the tree's names are expanded.)
                        if let Some(parent) = xot.parent(t).filter(|_| !q.prefix.is_empty()) {
                            ensure_prefix(xot, parent, &q.prefix, &q.namespace);
                        }
                    } else if xot.is_processing_instruction(t) {
                        let id = name_id(xot, &q.local, "");
                        if let Some(pi) = xot.processing_instruction_mut(t) {
                            pi.set_target::<String>(id).map_err(xot_error)?;
                        }
                    }
                }
                Kind::ReplaceNode => {
                    let Some(parent) = xot.parent(t) else { continue };
                    if xot.is_attribute_node(t) {
                        xot.detach(t).map_err(xot_error)?;
                        for &a in &p.nodes {
                            let c = content_copy(xot, a);
                            if let Some((_, ns)) = node_name(xot, a)
                                && let Some(prefix) = attribute_prefix(xot, a, &ns)
                            {
                                ensure_prefix(xot, parent, &prefix, &ns);
                            }
                            xot.append_attribute_node(parent, c).map_err(xot_error)?;
                        }
                    } else {
                        for &n in &p.nodes {
                            let c = content_copy(xot, n);
                            xot.insert_before(t, c).map_err(xot_error)?;
                        }
                        xot.detach(t).map_err(xot_error)?;
                        touch(Some(parent), &mut touched);
                    }
                }
                Kind::ReplaceElementContent => {
                    let children: Vec<Node> = xot.children(t).collect();
                    for c in children {
                        xot.detach(c).map_err(xot_error)?;
                    }
                    if !p.value.is_empty() {
                        let text = xot.new_text(&p.value);
                        xot.append(t, text).map_err(xot_error)?;
                    }
                }
                Kind::Delete => {
                    let Some(parent) = xot.parent(t) else { continue };
                    xot.detach(t).map_err(xot_error)?;
                    if !xot.is_attribute_node(t) {
                        touch(Some(parent), &mut touched);
                    }
                }
            }
        }
    }
    Ok(touched)
}

/// §8.2.3 rules 3 and 4 under one parent: adjacent text nodes merged, empty ones removed.
fn normalize_text(xot: &mut Xot, parent: Node) {
    if xot.is_removed(parent) {
        return;
    }
    let children: Vec<Node> = xot.children(parent).collect();
    let mut previous_text: Option<Node> = None;
    for c in children {
        if xot.is_removed(c) {
            continue;
        }
        let Some(text) = xot.text_str(c).map(str::to_owned) else {
            previous_text = None;
            continue;
        };
        if text.is_empty() {
            let _ = xot.remove(c);
            continue;
        }
        match previous_text {
            Some(prev) => {
                if let Some(t) = xot.text_mut(prev) {
                    t.get_mut().push_str(&text);
                }
                let _ = xot.remove(c);
            }
            None => previous_text = Some(c),
        }
    }
}

/// The function of the host the vendored interpreter calls for `fn:xmlcraft-host($op, $args)`:
/// - `copy`: a copy of the node, without a parent (§5.6 step 1);
/// - `check`: the compatibility check of a list (§7.5);
/// - `apply`: a list applied to copies (§5.6 steps 2 and 3: every target must be in a copy, XUDY0014), and the copies returned
///   as new nodes (so that nothing the engine knew about the old ones, such as their document order, is used again).
pub(crate) fn host(xot: &mut Xot, op: &str, args: Vec<Sequence>) -> Result<Sequence, Error> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    match op {
        "copy" => {
            let node = arg(0).nodes().next().ok_or_else(malformed)??;
            let copy = if xot.is_attribute_node(node) { xot.clone_node(node) } else { xot.clone_with_prefixes(node) };
            Ok(Sequence::from(vec![Item::Node(copy)]))
        }
        "check" => {
            let list = decode(xot, &arg(0))?;
            check(xot, &list)?;
            Ok(Sequence::default())
        }
        "apply" => {
            let list = decode(xot, &arg(0))?;
            let copies = arg(1).nodes().collect::<Result<Vec<_>, _>>()?;
            for p in &list {
                let root = xot.root(p.target);
                if !copies.iter().any(|&c| xot.root(c) == root) {
                    return Err(update_error(
                        "XUDY0014",
                        format!("the modify clause changes a node that the copy clause did not copy ({})", p.kind.name()),
                    ));
                }
            }
            apply(xot, &list)?;
            let mut out = Vec::new();
            for c in copies {
                let fresh = if xot.is_attribute_node(c) { xot.clone_node(c) } else { xot.clone_with_prefixes(c) };
                out.push(Item::Node(fresh));
            }
            Ok(Sequence::from(out))
        }
        _ => Err(malformed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prim(kind: Kind, target: Node, nodes: Vec<Node>, value: &str) -> Primitive {
        Primitive { kind, target, nodes, value: value.to_owned(), name: None }
    }

    #[test]
    fn adjacent_text_is_merged_and_empty_text_removed() {
        let mut xot = Xot::new();
        let doc = xot.parse("<r><a>one</a><b>x</b></r>").expect("parses");
        let r = xot.document_element(doc).expect("has an element");
        let a = xot.first_child(r).expect("a");
        let b = xot.next_sibling(a).expect("b");
        let one = xot.first_child(a).expect("text");
        let x = xot.first_child(b).expect("text");
        let more = xot.new_text("more");
        let list = vec![prim(Kind::InsertAfter, one, vec![more], ""), prim(Kind::ReplaceValue, x, Vec::new(), "")];
        apply(&mut xot, &list).expect("applies");
        let texts: Vec<String> = xot.children(a).filter_map(|c| xot.text_str(c).map(str::to_owned)).collect();
        assert_eq!(texts, ["onemore"], "§8.2.3 rule 3: one text node");
        assert_eq!(xot.children(b).count(), 0, "§8.2.3 rule 4: the empty text node is gone");
    }

    #[test]
    fn replace_value_of_an_element_wins_whatever_the_order_of_the_list() {
        let mut xot = Xot::new();
        let doc = xot.parse("<r><a>one</a></r>").expect("parses");
        let r = xot.document_element(doc).expect("has an element");
        let a = xot.first_child(r).expect("a");
        let x = xot.new_element(xot.name("r").expect("a name"));
        // replaceElementContent first in the list, an insert after it: step d comes after step b
        let list = vec![prim(Kind::ReplaceElementContent, a, Vec::new(), "v"), prim(Kind::InsertFirst, a, vec![x], "")];
        apply(&mut xot, &list).expect("applies");
        assert_eq!(xot.to_string(a).expect("writes"), "<a>v</a>");
    }
}
