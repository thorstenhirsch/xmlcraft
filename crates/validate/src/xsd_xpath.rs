//! XSD 1.1 in the validator: conditional type assignment (`xs:alternative`, Structures §3.12) and assertions (`xs:assert`, §3.13),
//! evaluated by the XPath engine the schema was assembled with ([`xmlcraft_xsd::xdm::XPathHost`]).
//!
//! - **Type alternatives** are evaluated when an element starts, on a tree of the element alone: its attributes as written (untyped)
//!   and the inheritable attributes of its ancestors that it does not have itself (§3.3.4.1, the `inheritable` attributes), with the
//!   namespaces in scope, and no children or parent. The first alternative whose test is true (or that has none) gives the type; a
//!   dynamic error makes a test false. When the type is `xs:error` the element is not valid.
//! - **Assertions** need the element's content: while an element whose type has assertions is open, the elements, attributes and text in
//!   it are recorded as a tree (whitespace in element-only content, comments and processing instructions left out), with the typed value
//!   of each node once it is known (when it ends); the element itself is untyped in its own assertions (it is not valid yet). When the element ends its assertions are evaluated on its subtree, with `$value` its
//!   typed value when it has simple content. The tree is bounded ([`MAX_NODES`], [`MAX_TEXT`]); past that the assertions are not
//!   checked.
//! - **What is not decided is never valid:** without an engine, past the engine's budget, or past the bounds of the tree, the element
//!   is reported as not checked (`cvc.not-checked`, an error).

use std::ops::Range;
use std::rc::Rc;

use xmlcraft_datatypes::NamespaceContext;
use xmlcraft_syntax::Code;
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::schema::{TypeId, TypeTable};
use xmlcraft_xsd::xdm::{Tree, TreeAttribute, TreeNode, Truth, Typed, TypedAtomic};

use crate::xsd_validator::{Content, XSI_NAMESPACE, XsdAttribute, XsdValidator};

/// The most nodes recorded for the assertions of the elements that are open.
pub const MAX_NODES: usize = 200_000;
/// The most bytes of text and attribute values recorded.
pub const MAX_TEXT: usize = 32 << 20;
/// The most nodes copied for the assertions of one document. Each element with assertions is given a copy of its subtree, so
/// elements with assertions inside one another would otherwise cost the square of their depth.
pub const MAX_COPIED_NODES: usize = 2_000_000;

/// The tree recorded for the assertions of the open elements.
pub(crate) struct Recorder {
    tree: Tree,
    bytes: usize,
    /// More was in the elements than is kept: their assertions are not checked.
    too_large: bool,
}

impl Recorder {
    fn room(&mut self, bytes: usize) -> bool {
        if self.too_large {
            return false;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        if self.tree.nodes.len() >= MAX_NODES || self.bytes > MAX_TEXT {
            self.too_large = true;
            return false;
        }
        true
    }

    fn push_child(&mut self, parent: Option<usize>, node: TreeNode) -> Option<usize> {
        let index = self.tree.nodes.len();
        self.tree.nodes.push(node);
        if let Some(p) = parent
            && let Some(TreeNode::Element { children, .. }) = self.tree.nodes.get_mut(p)
        {
            children.push(index);
        }
        Some(index)
    }

    /// The subtree of the node `root`, as a tree of its own (its root first).
    fn subtree(&self, root: usize) -> Tree {
        let mut out = Tree::default();
        // (the node in the recording, its parent in `out`)
        let mut stack: Vec<(usize, Option<usize>)> = vec![(root, None)];
        while let Some((at, parent)) = stack.pop() {
            let Some(node) = self.tree.nodes.get(at) else { continue };
            let index = out.nodes.len();
            let copied = match node {
                TreeNode::Text(t) => TreeNode::Text(t.clone()),
                TreeNode::Element { name, prefix, attributes, namespaces, typed, children } => {
                    for &c in children.iter().rev() {
                        stack.push((c, Some(index)));
                    }
                    TreeNode::Element {
                        name: name.clone(),
                        prefix: prefix.clone(),
                        attributes: attributes.clone(),
                        namespaces: namespaces.clone(),
                        typed: typed.clone(),
                        children: Vec::new(),
                    }
                }
            };
            out.nodes.push(copied);
            if let Some(p) = parent
                && let Some(TreeNode::Element { children, .. }) = out.nodes.get_mut(p)
            {
                children.push(index);
            }
        }
        out
    }
}

/// The prefix a name was written with.
fn prefix_of(shown: &str) -> Option<String> {
    shown.split_once(':').map(|(p, _)| p.to_owned())
}

impl<'s> XsdValidator<'s> {
    /// Say once per document that something was not checked (each place it happens is not listed: one is enough to make the
    /// document not valid, and a document of many elements would otherwise say it many times).
    fn not_checked(&mut self, what: &str, range: Range<usize>, why: &str) {
        if std::mem::replace(&mut self.not_checked_reported, true) {
            return;
        }
        self.note(Code::CvcNotChecked, range, &[what, why], None);
    }

    pub(crate) fn is_error_type(&self, id: TypeId) -> bool {
        self.schema.type_entry(id).and_then(|e| e.name.as_ref()).is_some_and(|n| {
            n.namespace.as_deref() == Some(xmlcraft_xsd::XSD_NAMESPACE) && n.local == "error" && self.schema.version == xmlcraft_xsd::XsdVersion::V1_1
        })
    }

    /// Conditional type assignment (§3.12.4): the type the type table selects for the element; `None` when it cannot be decided (which
    /// was reported).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn select_type(
        &mut self,
        table: &TypeTable,
        declared: TypeId,
        name: &QName,
        shown: &str,
        range: &Range<usize>,
        attributes: &[XsdAttribute<'_>],
        ns: &dyn NamespaceContext,
    ) -> Option<TypeId> {
        let mut tree: Option<Tree> = None;
        for alternative in &table.alternatives {
            let Some(test) = &alternative.test else { return Some(alternative.type_id) };
            let Some(host) = self.xpath else {
                self.not_checked(&format!("The element '{shown}'"), range.clone(), "its type alternatives need an XPath engine");
                return None;
            };
            let tree = tree.get_or_insert_with(|| self.alternative_tree(name, shown, attributes, ns));
            match host.evaluate(test, tree, &[]) {
                Truth::True => return Some(alternative.type_id),
                Truth::False => {}
                Truth::NotChecked(why) => {
                    self.not_checked(&format!("The type alternative '{}' of '{shown}'", test.test), range.clone(), &why);
                    return None;
                }
            }
        }
        Some(declared)
    }

    /// The tree a type alternative sees: the element with its attributes and the inheritable attributes of its ancestors.
    fn alternative_tree(&self, name: &QName, shown: &str, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) -> Tree {
        let mut list: Vec<TreeAttribute> = attributes
            .iter()
            .map(|a| TreeAttribute { name: a.name.clone(), prefix: prefix_of(a.shown), value: a.value.to_owned(), typed: Typed::Untyped })
            .collect();
        if let Some(parent) = self.stack.last() {
            for inherited in parent.inheritable.iter() {
                if !list.iter().any(|a| a.name == inherited.name) {
                    list.push(TreeAttribute { typed: Typed::Untyped, ..inherited.clone() });
                }
            }
        }
        Tree {
            nodes: vec![TreeNode::Element {
                name: name.clone(),
                prefix: prefix_of(shown),
                attributes: list,
                namespaces: ns.in_scope(),
                typed: Typed::Untyped,
                children: Vec::new(),
            }],
        }
    }

    /// After the frame of a new element is pushed: its inheritable attributes, and its node in the recording (which starts here when
    /// its type has assertions).
    pub(crate) fn after_open(&mut self, name: &QName, shown: &str, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) {
        let schema = self.schema;
        let Some(frame) = self.stack.last_mut() else { return };
        // The attributes of this element that its type makes inheritable.
        if let Some((uses, _)) = frame.uses {
            let own: Vec<TreeAttribute> = attributes
                .iter()
                .filter(|a| {
                    uses.iter().any(|u| u.inheritable && schema.attribute(u.attribute).is_some_and(|d| d.name == a.name))
                        || (!uses.iter().any(|u| schema.attribute(u.attribute).is_some_and(|d| d.name == a.name))
                            && schema.attribute_by_name(&a.name).and_then(|id| schema.attribute(id)).is_some_and(|d| d.inheritable))
                })
                .map(|a| TreeAttribute { name: a.name.clone(), prefix: prefix_of(a.shown), value: a.value.to_owned(), typed: Typed::Untyped })
                .collect();
            if !own.is_empty() {
                let mut merged: Vec<TreeAttribute> = own.clone();
                merged.extend(frame.inheritable.iter().filter(|i| !own.iter().any(|o| o.name == i.name)).cloned());
                frame.inheritable = Rc::new(merged);
            }
        }
        let has_assertions = !frame.assertions.is_empty();
        let parent_node = {
            let depth = self.stack.len();
            self.stack.get(depth.saturating_sub(2)).and_then(|p| p.node).filter(|_| depth >= 2)
        };
        if self.recorder.is_none() {
            if !has_assertions {
                return;
            }
            self.recorder = Some(Recorder { tree: Tree::default(), bytes: 0, too_large: false });
        } else if parent_node.is_none() {
            // The parent is not recorded (it was past the bounds): nor is this.
            return;
        }
        let Some(frame) = self.stack.last() else { return };
        let types = &frame.attribute_types;
        let list: Vec<TreeAttribute> = attributes
            .iter()
            .enumerate()
            .map(|(i, a)| TreeAttribute {
                name: a.name.clone(),
                prefix: prefix_of(a.shown),
                value: a.value.to_owned(),
                typed: if a.name.namespace.as_deref() == Some(XSI_NAMESPACE) {
                    Typed::Untyped
                } else {
                    types.get(i).cloned().unwrap_or(Typed::Untyped)
                },
            })
            .collect();
        let bytes = list.iter().fold(64usize, |n, a| n.saturating_add(a.value.len()).saturating_add(32));
        let Some(recorder) = self.recorder.as_mut() else { return };
        if !recorder.room(bytes) {
            return;
        }
        let node = TreeNode::Element {
            name: name.clone(),
            prefix: prefix_of(shown),
            attributes: list,
            // The root of the recording has every declaration in scope; below it, they are inherited.
            namespaces: if parent_node.is_none() { ns.in_scope() } else { Vec::new() },
            typed: Typed::Untyped,
            children: Vec::new(),
        };
        let index = recorder.push_child(parent_node, node);
        if let Some(frame) = self.stack.last_mut() {
            frame.node = index;
        }
    }

    /// Text in the open element, recorded when the element is.
    pub(crate) fn record_text(&mut self, text: &str) {
        let Some(frame) = self.stack.last() else { return };
        let Some(node) = frame.node else { return };
        // White space in element-only content is not part of the data model (§3.13.4.1 takes it from the PSVI).
        if matches!(frame.content, Content::Elements { mixed: false, .. }) && text.chars().all(xmlcraft_syntax::is_xml_space) {
            return;
        }
        let Some(recorder) = self.recorder.as_mut() else { return };
        if !recorder.room(text.len()) {
            return;
        }
        // Adjacent text is one text node.
        let last = match recorder.tree.nodes.get(node) {
            Some(TreeNode::Element { children, .. }) => children.last().copied(),
            _ => None,
        };
        if let Some(last) = last
            && let Some(TreeNode::Text(t)) = recorder.tree.nodes.get_mut(last)
        {
            t.push_str(text);
            return;
        }
        recorder.push_child(Some(node), TreeNode::Text(text.to_owned()));
    }

    /// The end of an element: its typed value is recorded, its assertions are evaluated, and the recording ends with the outermost
    /// element it was started for.
    pub(crate) fn element_end(&mut self, frame: &crate::xsd_validator::Frame<'s>, typed: Typed) {
        let Some(node) = frame.node else {
            if !frame.assertions.is_empty() && self.recorder.as_ref().is_some_and(|r| r.too_large) {
                self.not_checked(&format!("The element '{}'", frame.shown), frame.range.clone(), "it is too large to be given to its assertions");
            }
            self.end_recording_if_outermost();
            return;
        };
        let value: Vec<TypedAtomic> = match (&frame.content, &typed) {
            (Content::Simple(_), Typed::Atomics(v)) => v.clone(),
            _ => Vec::new(),
        };
        if let Some(recorder) = self.recorder.as_mut()
            && let Some(TreeNode::Element { typed: t, .. }) = recorder.tree.nodes.get_mut(node)
        {
            *t = if frame.nil { Typed::Atomics(Vec::new()) } else { typed };
        }
        if !frame.assertions.is_empty() {
            self.check_assertions(frame, node, &value);
        }
        self.end_recording_if_outermost();
    }

    fn end_recording_if_outermost(&mut self) {
        if !self.stack.iter().any(|f| f.node.is_some()) {
            self.recorder = None;
        }
    }

    fn check_assertions(&mut self, frame: &crate::xsd_validator::Frame<'s>, node: usize, value: &[TypedAtomic]) {
        let shown = frame.shown.clone();
        let Some(host) = self.xpath else {
            self.not_checked(&format!("The element '{shown}'"), frame.range.clone(), "its assertions need an XPath engine");
            return;
        };
        let Some(recorder) = self.recorder.as_ref() else { return };
        if recorder.too_large {
            self.not_checked(&format!("The element '{shown}'"), frame.range.clone(), "it is too large to be given to its assertions");
            return;
        }
        if self.copied > self.limits.copied {
            self.not_checked(
                &format!("The element '{shown}'"),
                frame.range.clone(),
                "the assertions of this document have been given too much to read",
            );
            return;
        }
        let mut tree = recorder.subtree(node);
        self.copied = self.copied.saturating_add(tree.nodes.len());
        // The element being validated is not typed yet when its assertions are evaluated: in their tree it has the type xs:anyType
        // and atomizes to its string value as xs:untypedAtomic (§3.13.4.1); its attributes and descendants have their types, and
        // `$value` its typed value.
        if let Some(TreeNode::Element { typed, .. }) = tree.nodes.get_mut(0) {
            *typed = Typed::Untyped;
        }
        for assertion in frame.assertions {
            match host.evaluate(assertion, &tree, value) {
                Truth::True => {}
                Truth::False => {
                    let declared = self.of_assertion(assertion);
                    self.report_at(Code::CvcAssertion, frame.range.clone(), &[&shown, &assertion.test], declared);
                }
                Truth::NotChecked(why) => {
                    self.not_checked(&format!("The assertion '{}' of '{shown}'", assertion.test), frame.range.clone(), &why);
                }
            }
        }
    }
}
