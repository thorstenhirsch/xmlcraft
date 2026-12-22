//! Building a diagram: lazily and within limits.
//!
//! Recursive types are the normal case, so nothing is ever expanded without end. A node is expanded on its own only down to
//! [`ViewState::depth`] element levels and never when its content leads back to something it is inside; a person opens more node by
//! node ([`ViewState::opened`]). Elements are expanded level by level, so that when the node limit is reached the upper levels are
//! complete rather than one branch being deep and its siblings missing.

pub(crate) mod info;

use std::collections::{BTreeSet, HashSet, VecDeque};

use xmlcraft_xsd::model::{
    AttributeDecl, AttributeUse, AttributeUses, ComplexContentDef, ComplexTypeDef, DerivationMethod, DerivationSet, ElementDecl, Form, IdentityKind,
    InlineType, Item, MaxOccurs, NamespaceConstraint, NamespaceToken, Particle, ProcessContents, QName, QRef, SimpleTypeDef, SimpleTypeKind, Term,
    ValueConstraint, Wildcard,
};

use crate::facets;
use crate::model::{Diagram, Expansion, Flags, Node, NodeKind, Place};
use crate::set::{ComponentId, ComponentKind, SchemaSet, Space, documentation_of};
use crate::text::one_line;

/// The most element levels a diagram is opened to, whatever is asked.
pub const MAX_LEVELS: usize = 32;
/// The most nodes of one diagram, whatever is asked.
pub const MAX_NODES: usize = 20_000;
/// How deep the tree may go (compositors, groups and base types count).
const MAX_TREE_DEPTH: usize = 128;
/// The most base types a type is followed through.
const MAX_BASES: usize = 32;
/// The most attributes a type is shown with.
const MAX_ATTRIBUTES: usize = 500;
/// The most characters of a name or a type as it is said.
const MAX_NAME: usize = 200;

/// What of the schema a diagram shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewState {
    /// How many element levels are open without being asked: 1 shows the content of the roots, 2 that of their children too.
    pub depth: usize,
    /// The keys of the nodes a person opened.
    pub opened: BTreeSet<String>,
    /// The keys of the nodes a person closed.
    pub closed: BTreeSet<String>,
    pub max_nodes: usize,
}

impl Default for ViewState {
    fn default() -> Self {
        Self { depth: 1, opened: BTreeSet::new(), closed: BTreeSet::new(), max_nodes: 1500 }
    }
}

impl ViewState {
    pub fn with_depth(depth: usize) -> Self {
        Self { depth, ..Self::default() }
    }

    /// Open the node `key` if it is closed, close it if it is open.
    pub fn toggle(&mut self, key: &str, open_now: bool) {
        if open_now {
            self.opened.remove(key);
            self.closed.insert(key.to_owned());
        } else {
            self.closed.remove(key);
            self.opened.insert(key.to_owned());
        }
    }
}

/// The diagram of the components `roots` of `set` as `state` shows them.
pub fn build(set: &SchemaSet, roots: &[ComponentId], state: &ViewState) -> Diagram {
    Builder::new(set, state, &[]).run(roots).0
}

/// Make the element that `path` names (the names of an element of a document and of the elements around it, from the document's
/// root) visible in the diagram of `roots`: the nodes on the way are opened in `state`, and the key of the node of the last
/// element that was found is returned. The first name of the path must be one of the roots.
pub fn reveal(set: &SchemaSet, roots: &[ComponentId], state: &mut ViewState, path: &[QName]) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let path = path.get(..path.len().min(MAX_LEVELS)).unwrap_or(path);
    let mut probe = state.clone();
    probe.max_nodes = MAX_NODES;
    let (diagram, matched) = Builder::new(set, &probe, path).run(roots);
    // The deepest element of the path that was found, the first of several.
    let (target, _) = matched.iter().enumerate().filter_map(|(i, m)| m.map(|m| (i, m))).max_by_key(|&(i, m)| (m, std::cmp::Reverse(i)))?;
    for index in diagram.path_to(target).into_iter().skip(1) {
        if let Some(node) = diagram.node(index) {
            state.closed.remove(&node.key);
            state.opened.insert(node.key.clone());
        }
    }
    diagram.node(target).map(|n| n.key.clone())
}

/// What the builder keeps of a node besides what the node says.
#[derive(Clone, Copy, Default)]
struct Meta<'s> {
    /// The element level: of an element or a root its own, of what is between elements that of the element above.
    level: usize,
    depth: usize,
    /// For [`reveal`]: the index of the path element this node is (or, between elements, is under).
    path: Option<usize>,
    /// The components whose content is under this node, to know when a child leads back to them.
    expands: [Option<ComponentId>; 2],
    /// For an element node, what declares it (the global declaration of a `ref`) and the document it is in.
    element: Option<(usize, &'s ElementDecl)>,
}

/// A complex type definition and where it is.
#[derive(Clone, Copy)]
struct Complex<'s> {
    document: usize,
    def: &'s ComplexTypeDef,
    /// The named type it is, for what a redefinition's base means.
    component: Option<ComponentId>,
}

/// What is said of the type of an element.
#[derive(Default)]
struct TypeView<'s> {
    label: Option<String>,
    note: Option<String>,
    complex: Option<Complex<'s>>,
    component: Option<ComponentId>,
    documentation: Option<String>,
    missing: bool,
}

/// An attribute a type has.
struct Attr<'s> {
    name: QName,
    /// The declaration (the global one for a `ref`) and the document it is in.
    declaration: (usize, &'s AttributeDecl),
    /// The attribute as it is written in the type or group.
    usage: (usize, &'s AttributeDecl),
    /// The base type or the attribute group it comes from.
    from: Option<String>,
    inherited: bool,
    missing: bool,
}

/// What a type or an attribute group writes about attributes.
enum Written<'s> {
    Attribute(&'s AttributeDecl),
    Group(&'s QRef),
}

#[derive(Default)]
struct AttrSet<'s> {
    list: Vec<Attr<'s>>,
    wildcard: Option<(usize, &'s Wildcard)>,
}

struct Builder<'s, 'v> {
    set: &'s SchemaSet,
    state: &'v ViewState,
    reveal: &'v [QName],
    diagram: Diagram,
    meta: Vec<Meta<'s>>,
    /// The elements whose content is still to be built.
    queue: VecDeque<(usize, Complex<'s>)>,
}

fn blank(kind: NodeKind, name: &str) -> Node {
    Node {
        key: String::new(),
        kind,
        name: one_line(name, MAX_NAME),
        namespace: None,
        type_label: None,
        note: None,
        min: 1,
        max: Some(1),
        flags: Flags::default(),
        documentation: None,
        details: Vec::new(),
        declaration: None,
        extent: None,
        used_at: None,
        component: None,
        type_component: None,
        parent: None,
        children: Vec::new(),
        expansion: Expansion::Leaf,
    }
}

fn place(document: usize, span: &std::ops::Range<usize>) -> Option<Place> {
    Some(Place { document, start: span.start, end: span.end })
}

/// The place of a declaration: its name, or all of it when it has none.
fn name_place(document: usize, name_span: &std::ops::Range<usize>, span: &std::ops::Range<usize>) -> Option<Place> {
    place(document, if name_span.is_empty() { span } else { name_span })
}

/// A type name as it is said: `xs:string` for a built-in type, else the local name.
fn type_label(name: &QName) -> String {
    let local = one_line(&name.local, MAX_NAME);
    if SchemaSet::is_builtin(name) { format!("xs:{local}") } else { local }
}

fn max_of(max: MaxOccurs) -> Option<u32> {
    match max {
        MaxOccurs::Bounded(n) => Some(n),
        MaxOccurs::Unbounded => None,
    }
}

fn derivation_text(set: DerivationSet) -> Option<String> {
    let words: Vec<&str> = [
        (set.extension, "extension"),
        (set.restriction, "restriction"),
        (set.substitution, "substitution"),
        (set.list, "list"),
        (set.union, "union"),
    ]
    .into_iter()
    .filter_map(|(on, word)| on.then_some(word))
    .collect();
    (!words.is_empty()).then(|| words.join(", "))
}

/// The line under a node's type: what its values are limited to, then its default or fixed value.
fn note_line(values: Option<String>, value: Option<(&'static str, String)>) -> Option<String> {
    let value = value.map(|(key, value)| format!("{key} \"{value}\""));
    match (values, value) {
        (Some(values), Some(value)) => Some(format!("{values}, {value}")),
        (values, value) => values.or(value),
    }
}

fn value_note(default: Option<&ValueConstraint>, fixed: Option<&ValueConstraint>) -> Option<(&'static str, String)> {
    if let Some(v) = fixed {
        return Some(("fixed", one_line(&v.value, 40)));
    }
    default.map(|v| ("default", one_line(&v.value, 40)))
}

fn namespaces_text(constraint: &NamespaceConstraint) -> String {
    let token = |t: &NamespaceToken| match t {
        NamespaceToken::Uri(u) => one_line(u, 80),
        NamespaceToken::Local => "no namespace".to_owned(),
        NamespaceToken::TargetNamespace => "target namespace".to_owned(),
    };
    let list = |tokens: &[NamespaceToken]| tokens.iter().take(8).map(token).collect::<Vec<_>>().join(", ");
    match constraint {
        NamespaceConstraint::Any => "any namespace".to_owned(),
        NamespaceConstraint::Other => "other namespaces".to_owned(),
        NamespaceConstraint::Not(tokens) => one_line(&format!("not {}", list(tokens)), MAX_NAME),
        NamespaceConstraint::List(tokens) => one_line(&list(tokens), MAX_NAME),
    }
}

fn process_text(p: ProcessContents) -> &'static str {
    match p {
        ProcessContents::Strict => "strict",
        ProcessContents::Lax => "lax",
        ProcessContents::Skip => "skip",
    }
}

impl<'s, 'v> Builder<'s, 'v> {
    fn new(set: &'s SchemaSet, state: &'v ViewState, reveal: &'v [QName]) -> Self {
        Self { set, state, reveal, diagram: Diagram::default(), meta: Vec::new(), queue: VecDeque::new() }
    }

    /// The diagram, and for each node the path element it matched.
    fn run(mut self, roots: &[ComponentId]) -> (Diagram, Vec<Option<usize>>) {
        self.fill(roots);
        let reveal = !self.reveal.is_empty();
        let matched = self.meta.iter().zip(&self.diagram.nodes).map(|(m, n)| m.path.filter(|_| reveal && n.kind == NodeKind::Element)).collect();
        (self.diagram, matched)
    }

    /// Build the nodes of the diagram of `roots`.
    fn fill(&mut self, roots: &[ComponentId]) {
        for &root in roots {
            self.root(root);
        }
        while let Some((index, complex)) = self.queue.pop_front() {
            self.complex_content(index, complex);
        }
    }

    fn limit(&self) -> usize {
        self.state.max_nodes.min(MAX_NODES)
    }

    /// Add `node` under `parent`; none when the diagram is full.
    fn push(&mut self, parent: Option<usize>, mut node: Node, expands: [Option<ComponentId>; 2]) -> Option<usize> {
        if self.diagram.nodes.len() >= self.limit() {
            self.diagram.truncated = true;
            return None;
        }
        let index = self.diagram.nodes.len();
        let element = node.kind == NodeKind::Element;
        let meta = match parent.and_then(|p| Some((self.diagram.nodes.get_mut(p)?, self.meta.get(p)?))) {
            Some((above, above_meta)) => {
                node.key = format!("{}/{}", above.key, above.children.len());
                above.children.push(index);
                Meta { level: above_meta.level + usize::from(element), depth: above_meta.depth + 1, path: above_meta.path, expands, element: None }
            }
            // A root brings its own key.
            None => {
                self.diagram.roots.push(index);
                Meta { level: 0, depth: 0, path: None, expands, element: None }
            }
        };
        node.parent = parent;
        self.diagram.nodes.push(node);
        self.meta.push(meta);
        Some(index)
    }

    /// Whether the node at `index`, which has something under it, is shown with it.
    fn wants_open(&self, index: usize) -> bool {
        let (Some(node), Some(meta)) = (self.diagram.nodes.get(index), self.meta.get(index)) else { return false };
        if meta.depth >= MAX_TREE_DEPTH || meta.level > MAX_LEVELS {
            return false;
        }
        if !self.reveal.is_empty() {
            return meta.path.is_some_and(|i| i + 1 < self.reveal.len());
        }
        if self.state.closed.contains(&node.key) {
            return false;
        }
        if self.state.opened.contains(&node.key) {
            return true;
        }
        let depth = self.state.depth.min(MAX_LEVELS);
        match node.kind {
            NodeKind::Element | NodeKind::ComplexType | NodeKind::SimpleType => meta.level < depth && !node.flags.recursive,
            // The attributes of the roots are shown; those further down are a click away.
            NodeKind::Attributes => meta.level == 0 && depth > 0,
            NodeKind::Group | NodeKind::AttributeGroup | NodeKind::Base | NodeKind::Sequence | NodeKind::Choice | NodeKind::All => {
                depth > 0 && !node.flags.recursive
            }
            NodeKind::Attribute | NodeKind::Any | NodeKind::AnyAttribute => false,
        }
    }

    /// Say whether the node has something under it and whether that is to be shown.
    fn expansion(&mut self, index: usize, has: bool) -> bool {
        let open = has && self.wants_open(index);
        if let Some(node) = self.diagram.nodes.get_mut(index) {
            node.expansion = match (has, open) {
                (false, _) => Expansion::Leaf,
                (true, true) => Expansion::Open,
                (true, false) => Expansion::Closed,
            };
        }
        open
    }

    /// Whether `component` is what `from` or a node above it shows the content of.
    fn inside(&self, from: Option<usize>, component: ComponentId) -> bool {
        let mut at = from;
        let mut steps = 0usize;
        while let Some(i) = at {
            if steps > MAX_TREE_DEPTH.saturating_mul(2) {
                return false;
            }
            steps += 1;
            if self.meta.get(i).is_some_and(|m| m.expands.contains(&Some(component))) {
                return true;
            }
            at = self.diagram.nodes.get(i).and_then(|n| n.parent);
        }
        false
    }

    fn root(&mut self, id: ComponentId) {
        let Some(component) = self.set.component(id) else { return };
        let (document, item, name) = (component.document, &component.item, &component.name);
        let key = root_key(component.kind, name);
        let declaration = name_place(document, &component.name_span(), &component.span());
        let extent = place(document, &component.span());
        match item {
            Item::Element(e) => {
                self.element(None, document, e, (1, Some(1)), None, false, Some(id));
            }
            Item::Attribute(a) => {
                let attr =
                    Attr { name: name.clone(), declaration: (document, a), usage: (document, a), from: None, inherited: false, missing: false };
                self.attribute(None, &attr, Some(id));
            }
            Item::ComplexType(def) => {
                let complex = Complex { document, def, component: Some(id) };
                let mut node = blank(NodeKind::ComplexType, &name.local);
                node.key = key;
                node.namespace.clone_from(&name.namespace);
                node.type_label = derivation_label(def);
                node.documentation = documentation_of(def.annotation.as_ref());
                node.details = complex_details(def);
                node.declaration = declaration;
                node.extent = extent;
                node.component = Some(id);
                node.flags.abstract_ = def.abstract_ == Some(true);
                let has = self.has_content(complex);
                if let Some(index) = self.push(None, node, [Some(id), None]) {
                    // For [`reveal`], a type at the root stands for the element that has it: the first of the path.
                    if !self.reveal.is_empty()
                        && let Some(meta) = self.meta.get_mut(index)
                    {
                        meta.path = Some(0);
                    }
                    if self.expansion(index, has) {
                        self.queue.push_back((index, complex));
                    }
                }
            }
            Item::SimpleType(def) => {
                let mut node = blank(NodeKind::SimpleType, &name.local);
                node.key = key;
                node.namespace.clone_from(&name.namespace);
                node.type_label = Some(simple_derivation_label(def));
                node.note = facets::of_simple(def);
                node.documentation = documentation_of(def.annotation.as_ref());
                node.details = simple_details(def);
                node.declaration = declaration;
                node.extent = extent;
                node.component = Some(id);
                self.push(None, node, [Some(id), None]);
            }
            Item::Group(group) => {
                let mut node = blank(NodeKind::Group, &name.local);
                node.key = key;
                node.namespace.clone_from(&name.namespace);
                node.documentation = documentation_of(group.annotation.as_ref());
                node.declaration = declaration;
                node.extent = extent;
                node.component = Some(id);
                let content = group.content.as_ref();
                if let Some(index) = self.push(None, node, [Some(id), None])
                    && self.expansion(index, content.is_some())
                    && let Some(content) = content
                {
                    self.particle(index, document, content, Some(id), false);
                }
            }
            Item::AttributeGroup(group) => {
                let mut node = blank(NodeKind::AttributeGroup, &name.local);
                node.key = key;
                node.namespace.clone_from(&name.namespace);
                node.documentation = documentation_of(group.annotation.as_ref());
                node.declaration = declaration;
                node.extent = extent;
                node.component = Some(id);
                let mut attrs = AttrSet::default();
                self.uses(document, &group.uses, Some(id), None, &mut attrs, &mut HashSet::from([id]), 0);
                attrs.list.retain(|a| a.usage.1.use_ != Some(AttributeUse::Prohibited));
                let has = !attrs.list.is_empty() || attrs.wildcard.is_some();
                if let Some(index) = self.push(None, node, [Some(id), None])
                    && self.expansion(index, has)
                {
                    self.attribute_children(index, &attrs);
                }
            }
            Item::Include(_) | Item::Import(_) | Item::Redefine(_) | Item::Override(_) | Item::Notation(_) => {}
        }
    }

    /// The namespace of a local element or attribute declared in document `document`.
    fn local_namespace(&self, document: usize, form: Option<Form>, of_attribute: bool) -> Option<String> {
        let info = self.set.documents().get(document)?;
        let qualified = match form {
            Some(f) => f == Form::Qualified,
            None if of_attribute => info.attribute_qualified,
            None => info.element_qualified,
        };
        if qualified { info.namespace.clone() } else { None }
    }

    fn named_type(&self, document: usize, reference: &QRef) -> TypeView<'s> {
        let name = self.set.qualify(document, &reference.name);
        let mut view = TypeView { label: Some(type_label(&name)), ..TypeView::default() };
        if SchemaSet::is_builtin(&name) {
            return view;
        }
        let set: &'s SchemaSet = self.set;
        match set.find(Space::Type, &name).and_then(|id| set.component(id).map(|c| (id, c))) {
            Some((id, component)) => {
                view.component = Some(id);
                view.documentation = component.documentation();
                match &component.item {
                    Item::ComplexType(def) => {
                        view.complex = Some(Complex { document: component.document, def, component: Some(id) });
                        view.note = self.simple_content_note(component.document, def, Some(id));
                    }
                    Item::SimpleType(def) => view.note = facets::of_simple(def),
                    _ => {}
                }
            }
            None => view.missing = true,
        }
        view
    }

    /// For a type with simple content, what its text is.
    fn simple_content_note(&self, document: usize, def: &ComplexTypeDef, inside: Option<ComponentId>) -> Option<String> {
        let ComplexContentDef::Simple { base, .. } = &def.content else { return None };
        let mut base = base.as_ref().map(|b| (document, b, inside));
        for _ in 0..MAX_BASES {
            let (document, reference, inside) = base?;
            match self.base_complex(document, Some(reference), inside) {
                Some(Complex { document, def, component }) => match &def.content {
                    ComplexContentDef::Simple { base: next, .. } => base = next.as_ref().map(|b| (document, b, component)),
                    _ => break,
                },
                None => return Some(format!("text: {}", type_label(&self.set.qualify(document, &reference.name)))),
            }
        }
        None
    }

    fn element_type(&self, document: usize, decl: &'s ElementDecl, followed: usize) -> TypeView<'s> {
        match decl.inline_type.as_deref() {
            Some(InlineType::Complex(def)) => {
                return TypeView {
                    label: derivation_label(def),
                    note: self.simple_content_note(document, def, None),
                    complex: Some(Complex { document, def, component: None }),
                    documentation: documentation_of(def.annotation.as_ref()),
                    ..TypeView::default()
                };
            }
            Some(InlineType::Simple(def)) => {
                return TypeView {
                    label: Some(simple_base_label(def)),
                    note: facets::of_simple(def),
                    documentation: documentation_of(def.annotation.as_ref()),
                    ..TypeView::default()
                };
            }
            None => {}
        }
        if let Some(name) = &decl.type_name {
            return self.named_type(document, name);
        }
        // With no type of its own, a member of a substitution group has its head's.
        let set: &'s SchemaSet = self.set;
        if followed < 16
            && let Some(head) = &decl.substitution_group
            && let Some(component) = set.resolve_from(document, Space::Element, &head.name).and_then(|id| set.component(id))
            && let Item::Element(head) = &component.item
        {
            return self.element_type(component.document, head, followed + 1);
        }
        TypeView { label: Some("xs:anyType".to_owned()), ..TypeView::default() }
    }

    /// The path element an element node called `name` under `parent` is, when it is one.
    fn path_index(&self, parent: Option<usize>, name: &str, namespace: Option<&str>, component: Option<ComponentId>) -> Option<usize> {
        if self.reveal.is_empty() {
            return None;
        }
        let next = match parent {
            None => 0,
            Some(p) => self.meta.get(p)?.path? + 1,
        };
        let wanted = self.reveal.get(next)?;
        let same = name == wanted.local && namespace == wanted.namespace.as_deref();
        // A member of the substitution group may stand in the document where the head is declared.
        let substitute =
            || component.is_some_and(|c| self.set.substitutes(c).iter().any(|&s| self.set.component(s).is_some_and(|s| s.name == *wanted)));
        (same || substitute()).then_some(next)
    }

    #[allow(clippy::too_many_arguments)]
    fn element(
        &mut self,
        parent: Option<usize>,
        document: usize,
        decl: &'s ElementDecl,
        occurs: (u32, Option<u32>),
        used_at: Option<Place>,
        inherited: bool,
        global: Option<ComponentId>,
    ) -> Option<usize> {
        let set: &'s SchemaSet = self.set;
        let mut missing = false;
        // What declares it: the global element a `ref` names, or itself.
        let (at, declared, name, namespace, component, declaration) = match &decl.reference {
            Some(reference) => {
                let found = set.resolve_from(document, Space::Element, &reference.name).and_then(|id| set.component(id).map(|c| (id, c)));
                match found {
                    Some((id, c)) if matches!(c.item, Item::Element(_)) => {
                        let Item::Element(e) = &c.item else { return None };
                        let declaration = name_place(c.document, &e.name_span, &e.span);
                        (c.document, e, c.name.local.clone(), c.name.namespace.clone(), Some(id), declaration)
                    }
                    _ => {
                        missing = true;
                        let name = set.qualify(document, &reference.name);
                        (document, decl, name.local, name.namespace, None, place(document, &reference.span))
                    }
                }
            }
            None => {
                let name = decl.name.clone().unwrap_or_else(|| "(no name)".to_owned());
                let namespace = match global.and_then(|id| set.component(id)) {
                    Some(c) => c.name.namespace.clone(),
                    None => match &decl.target_namespace {
                        Some(local) => local.namespace.clone(),
                        None => self.local_namespace(document, decl.form, false),
                    },
                };
                (document, decl, name, namespace, global, name_place(document, &decl.name_span, &decl.span))
            }
        };
        let view = if missing { TypeView { missing: true, ..TypeView::default() } } else { self.element_type(at, declared, 0) };
        let type_of_content = view.complex.and_then(|c| c.component);
        let recursive = component.is_some_and(|c| self.inside(parent, c)) || type_of_content.is_some_and(|c| self.inside(parent, c));

        let mut node = blank(NodeKind::Element, &name);
        if parent.is_none()
            && let Some(c) = component.and_then(|id| set.component(id))
        {
            node.key = root_key(c.kind, &c.name);
        }
        node.min = occurs.0;
        node.max = occurs.1;
        node.type_label = view.label.clone();
        node.note = note_line(view.note.clone(), value_note(declared.default.as_ref(), declared.fixed.as_ref()));
        node.flags = Flags {
            abstract_: declared.abstract_ == Some(true),
            nillable: declared.nillable == Some(true),
            recursive,
            inherited,
            reference: decl.reference.is_some(),
            mixed: false,
            missing: missing || view.missing,
            required: false,
        };
        node.documentation = documentation_of(decl.annotation.as_ref()).or_else(|| documentation_of(declared.annotation.as_ref()));
        node.details = self.element_details(at, declared, component, &view, &namespace);
        node.namespace = namespace;
        node.declaration = declaration;
        node.extent = component.and_then(|id| set.component(id)).map_or_else(|| place(at, &declared.span), |c| place(c.document, &c.span()));
        node.used_at = used_at;
        node.component = component;
        node.type_component = view.component;
        let path = self.path_index(parent, &node.name, node.namespace.as_deref(), component);
        let index = self.push(parent, node, [component, type_of_content])?;
        if let Some(meta) = self.meta.get_mut(index) {
            meta.path = path;
            meta.element = (!missing).then_some((at, declared));
        }
        let has = view.complex.is_some_and(|c| self.has_content(c));
        if self.expansion(index, has)
            && let Some(complex) = view.complex
        {
            self.queue.push_back((index, complex));
        }
        Some(index)
    }

    fn element_details(
        &self,
        document: usize,
        decl: &ElementDecl,
        component: Option<ComponentId>,
        view: &TypeView<'_>,
        namespace: &Option<String>,
    ) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(label) = &view.label {
            out.push(("type", label.clone()));
        }
        if let Some(note) = &view.note {
            out.push(("values", note.clone()));
        }
        if let Some((key, value)) = value_note(decl.default.as_ref(), decl.fixed.as_ref()) {
            out.push((key, value));
        }
        if let Some(head) = &decl.substitution_group {
            out.push(("substitution group", type_label(&self.set.qualify(document, &head.name))));
        }
        if let Some(id) = component {
            let members: Vec<String> = self
                .set
                .substitutes(id)
                .into_iter()
                .take(20)
                .filter_map(|m| self.set.component(m).map(|c| one_line(&c.name.local, MAX_NAME)))
                .collect();
            if !members.is_empty() {
                out.push(("substitutes", members.join(", ")));
            }
        }
        if decl.abstract_ == Some(true) {
            out.push(("abstract", "yes".to_owned()));
        }
        if decl.nillable == Some(true) {
            out.push(("nillable", "yes".to_owned()));
        }
        if let Some(words) = decl.block.and_then(derivation_text) {
            out.push(("block", words));
        }
        if let Some(words) = decl.final_.and_then(derivation_text) {
            out.push(("final", words));
        }
        for c in decl.identity_constraints.iter().take(20) {
            let kind = match c.kind {
                IdentityKind::Unique => "unique",
                IdentityKind::Key => "key",
                IdentityKind::Keyref => "keyref",
            };
            let name = c.name.as_deref().or_else(|| c.reference.as_ref().map(|r| r.name.local.as_str())).unwrap_or_default();
            let path = c.selector.as_ref().map_or_else(String::new, |s| format!(" on {}", one_line(&s.xpath, 80)));
            out.push((kind, one_line(&format!("{name}{path}"), MAX_NAME)));
        }
        if let Some(namespace) = namespace {
            out.push(("namespace", one_line(namespace, MAX_NAME)));
        }
        if let Some(doc) = &view.documentation {
            out.push(("type documentation", doc.clone()));
        }
        out
    }

    /// The complex type a base reference names, when it is one.
    fn base_complex(&self, document: usize, base: Option<&QRef>, inside: Option<ComponentId>) -> Option<Complex<'s>> {
        let reference = base?;
        if SchemaSet::is_builtin(&self.set.qualify(document, &reference.name)) {
            return None;
        }
        let set: &'s SchemaSet = self.set;
        let id = set.resolve_base(document, Space::Type, &reference.name, inside)?;
        let component = set.component(id)?;
        let Item::ComplexType(def) = &component.item else { return None };
        Some(Complex { document: component.document, def, component: Some(id) })
    }

    /// Whether the type has elements (its own or a base's).
    fn has_elements(&self, complex: Complex<'s>, bases: usize) -> bool {
        let shown = |p: &Option<Particle>| {
            p.as_ref().is_some_and(|p| {
                p.max_occurs != MaxOccurs::Bounded(0)
                    && match &p.term {
                        Term::Sequence(c) | Term::Choice(c) | Term::All(c) => !c.is_empty(),
                        _ => true,
                    }
            })
        };
        match &complex.def.content {
            ComplexContentDef::Implicit { particle, .. } => shown(particle),
            ComplexContentDef::Complex { method: DerivationMethod::Restriction, particle, .. } => shown(particle),
            ComplexContentDef::Complex { method: DerivationMethod::Extension, base, particle, .. } => {
                shown(particle)
                    || (bases < MAX_BASES
                        && self.base_complex(complex.document, base.as_ref(), complex.component).is_some_and(|b| self.has_elements(b, bases + 1)))
            }
            ComplexContentDef::Simple { .. } => false,
        }
    }

    fn has_content(&self, complex: Complex<'s>) -> bool {
        if self.has_elements(complex, 0) {
            return true;
        }
        let attrs = self.attributes_of(complex, 0);
        !attrs.list.is_empty() || attrs.wildcard.is_some()
    }

    fn complex_content(&mut self, index: usize, complex: Complex<'s>) {
        let mixed = match &complex.def.content {
            ComplexContentDef::Complex { mixed: Some(m), .. } => *m,
            _ => complex.def.mixed == Some(true),
        };
        if let Some(node) = self.diagram.nodes.get_mut(index) {
            node.flags.mixed = mixed;
            if mixed {
                node.details.push(("mixed", "yes".to_owned()));
            }
        }
        self.element_content(index, complex, false, 0);
        let attrs = self.attributes_of(complex, 0);
        if attrs.list.is_empty() && attrs.wildcard.is_none() {
            return;
        }
        let count = attrs.list.len() + usize::from(attrs.wildcard.is_some());
        let mut node = blank(NodeKind::Attributes, "");
        node.note = Some(count.to_string());
        node.used_at = None;
        if let Some(group) = self.push(Some(index), node, [None, None])
            && self.expansion(group, true)
        {
            self.attribute_children(group, &attrs);
        }
    }

    fn element_content(&mut self, parent: usize, complex: Complex<'s>, inherited: bool, bases: usize) {
        match &complex.def.content {
            ComplexContentDef::Implicit { particle, .. } | ComplexContentDef::Complex { method: DerivationMethod::Restriction, particle, .. } => {
                if let Some(p) = particle {
                    self.particle(parent, complex.document, p, complex.component, inherited);
                }
            }
            ComplexContentDef::Complex { method: DerivationMethod::Extension, base, particle, .. } => {
                let inherited_content = self
                    .base_complex(complex.document, base.as_ref(), complex.component)
                    .filter(|b| bases < MAX_BASES && self.has_elements(*b, bases + 1));
                match (inherited_content, particle) {
                    (Some(b), Some(p)) => {
                        // The base's content and then the type's own: one sequence.
                        let mut node = blank(NodeKind::Sequence, "");
                        node.flags.inherited = inherited;
                        if let Some(sequence) = self.push(Some(parent), node, [None, None])
                            && self.expansion(sequence, true)
                        {
                            self.base(sequence, b, bases);
                            self.particle(sequence, complex.document, p, complex.component, inherited);
                        }
                    }
                    (Some(b), None) => self.base(parent, b, bases),
                    (None, Some(p)) => self.particle(parent, complex.document, p, complex.component, inherited),
                    (None, None) => {}
                }
            }
            ComplexContentDef::Simple { .. } => {}
        }
    }

    fn base(&mut self, parent: usize, base: Complex<'s>, bases: usize) {
        let Some(id) = base.component else { return };
        let Some(component) = self.set.component(id) else { return };
        let mut node = blank(NodeKind::Base, &component.name.local);
        node.namespace.clone_from(&component.name.namespace);
        node.documentation = component.documentation();
        node.declaration = name_place(component.document, &component.name_span(), &component.span());
        node.extent = place(component.document, &component.span());
        node.component = Some(id);
        node.flags.inherited = true;
        node.flags.recursive = self.inside(Some(parent), id);
        if let Some(index) = self.push(Some(parent), node, [Some(id), None])
            && self.expansion(index, true)
        {
            self.element_content(index, base, true, bases + 1);
        }
    }

    fn particle(&mut self, parent: usize, document: usize, p: &'s Particle, inside: Option<ComponentId>, inherited: bool) {
        // A particle that may not occur is no particle.
        if p.max_occurs == MaxOccurs::Bounded(0) || self.diagram.nodes.len() >= self.limit() {
            self.diagram.truncated |= p.max_occurs != MaxOccurs::Bounded(0);
            return;
        }
        let occurs = (p.min_occurs, max_of(p.max_occurs));
        let at = place(document, &p.span);
        match &p.term {
            Term::Element(decl) => {
                self.element(Some(parent), document, decl, occurs, at, inherited, None);
            }
            Term::GroupRef(reference) => self.group(parent, document, reference, occurs, at, inside, inherited),
            Term::Sequence(list) | Term::Choice(list) | Term::All(list) => {
                let kind = match p.term {
                    Term::Choice(_) => NodeKind::Choice,
                    Term::All(_) => NodeKind::All,
                    _ => NodeKind::Sequence,
                };
                let mut node = blank(kind, "");
                (node.min, node.max) = occurs;
                node.flags.inherited = inherited;
                node.declaration.clone_from(&at);
                node.used_at = at;
                if let Some(index) = self.push(Some(parent), node, [None, None])
                    && self.expansion(index, !list.is_empty())
                {
                    for child in list {
                        self.particle(index, document, child, inside, inherited);
                    }
                }
            }
            Term::Any(wildcard) => {
                let mut node = blank(NodeKind::Any, "");
                (node.min, node.max) = occurs;
                self.wildcard_node(&mut node, document, wildcard, at);
                node.flags.inherited = inherited;
                self.push(Some(parent), node, [None, None]);
            }
        }
    }

    fn wildcard_node(&self, node: &mut Node, document: usize, wildcard: &Wildcard, used_at: Option<Place>) {
        let namespaces = namespaces_text(&wildcard.namespace);
        node.type_label = Some(namespaces.clone());
        node.note = Some(process_text(wildcard.process_contents).to_owned());
        node.details = vec![("namespace", namespaces), ("process contents", process_text(wildcard.process_contents).to_owned())];
        node.declaration = place(document, &wildcard.span);
        node.used_at = used_at.or_else(|| place(document, &wildcard.span));
    }

    #[allow(clippy::too_many_arguments)]
    fn group(
        &mut self,
        parent: usize,
        document: usize,
        reference: &QRef,
        occurs: (u32, Option<u32>),
        used_at: Option<Place>,
        inside: Option<ComponentId>,
        inherited: bool,
    ) {
        let set: &'s SchemaSet = self.set;
        let found = set.resolve_base(document, Space::Group, &reference.name, inside).and_then(|id| set.component(id).map(|c| (id, c)));
        let name = set.qualify(document, &reference.name);
        let mut node = blank(NodeKind::Group, &name.local);
        node.namespace = name.namespace;
        (node.min, node.max) = occurs;
        node.used_at = used_at;
        node.flags.inherited = inherited;
        let Some((id, component)) = found else {
            node.flags.missing = true;
            node.declaration = place(document, &reference.span);
            self.push(Some(parent), node, [None, None]);
            return;
        };
        let Item::Group(group) = &component.item else { return };
        node.documentation = documentation_of(group.annotation.as_ref());
        node.declaration = name_place(component.document, &group.name_span, &group.span);
        node.extent = place(component.document, &group.span);
        node.component = Some(id);
        node.flags.recursive = self.inside(Some(parent), id);
        let content = group.content.as_ref();
        if let Some(index) = self.push(Some(parent), node, [Some(id), None])
            && self.expansion(index, content.is_some())
            && let Some(content) = content
        {
            self.particle(index, component.document, content, Some(id), inherited);
        }
    }

    /// The attributes of a type: the base's with the type's own over them.
    fn attributes_of(&self, complex: Complex<'s>, bases: usize) -> AttrSet<'s> {
        let (base, uses) = match &complex.def.content {
            ComplexContentDef::Implicit { attributes, .. } => (None, attributes),
            ComplexContentDef::Complex { base, attributes, .. } | ComplexContentDef::Simple { base, attributes, .. } => (base.as_ref(), attributes),
        };
        let mut set = AttrSet::default();
        if bases < MAX_BASES
            && let Some(b) = self.base_complex(complex.document, base, complex.component)
        {
            set = self.attributes_of(b, bases + 1);
            let name = b.component.and_then(|id| self.set.component(id)).map(|c| one_line(&c.name.local, 60));
            for a in &mut set.list {
                a.inherited = true;
                if a.from.is_none() {
                    a.from = name.as_ref().map(|n| format!("from {n}"));
                }
            }
        }
        let mut own = AttrSet::default();
        self.uses(complex.document, uses, complex.component, None, &mut own, &mut HashSet::new(), 0);
        if !set.list.is_empty() && !own.list.is_empty() {
            let replaced: HashSet<&QName> = own.list.iter().map(|a| &a.name).collect();
            set.list.retain(|a| !replaced.contains(&a.name));
        }
        set.list.extend(own.list.into_iter().filter(|a| a.usage.1.use_ != Some(AttributeUse::Prohibited)));
        set.list.truncate(MAX_ATTRIBUTES);
        set.wildcard = own.wildcard.or(set.wildcard);
        set
    }

    /// The attributes written in `uses` and in the attribute groups it refers to (each group once).
    #[allow(clippy::too_many_arguments)]
    fn uses(
        &self,
        document: usize,
        uses: &'s AttributeUses,
        inside: Option<ComponentId>,
        from: Option<&str>,
        out: &mut AttrSet<'s>,
        seen: &mut HashSet<ComponentId>,
        depth: usize,
    ) {
        if depth > MAX_BASES {
            return;
        }
        let set: &'s SchemaSet = self.set;
        // Attributes and attribute group references are kept apart in the model: here they are in the order they are written.
        let mut written: Vec<(usize, Written<'s>)> = uses
            .attributes
            .iter()
            .map(|a| (a.span.start, Written::Attribute(a)))
            .chain(uses.groups.iter().map(|g| (g.span.start, Written::Group(&g.reference))))
            .collect();
        written.sort_by_key(|(at, _)| *at);
        for (_, item) in written {
            if out.list.len() >= MAX_ATTRIBUTES {
                return;
            }
            let usage = match item {
                Written::Attribute(usage) => usage,
                Written::Group(reference) => {
                    let Some(id) = set.resolve_base(document, Space::AttributeGroup, &reference.name, inside) else { continue };
                    if !seen.insert(id) {
                        continue;
                    }
                    let Some(component) = set.component(id) else { continue };
                    let Item::AttributeGroup(def) = &component.item else { continue };
                    let from = format!("group {}", one_line(&component.name.local, 60));
                    self.uses(component.document, &def.uses, Some(id), Some(&from), out, seen, depth + 1);
                    continue;
                }
            };
            let mut missing = false;
            let (name, declaration) = match &usage.reference {
                Some(reference) => {
                    let found = set.resolve_from(document, Space::Attribute, &reference.name).and_then(|id| set.component(id));
                    match found.map(|c| (c, &c.item)) {
                        Some((c, Item::Attribute(a))) => (c.name.clone(), (c.document, a)),
                        _ => {
                            let name = set.qualify(document, &reference.name);
                            // The XML namespace's attributes are declared by the language.
                            missing = name.namespace.as_deref() != Some("http://www.w3.org/XML/1998/namespace");
                            (name, (document, usage))
                        }
                    }
                }
                None => {
                    let local = usage.name.clone().unwrap_or_else(|| "(no name)".to_owned());
                    let namespace = match &usage.target_namespace {
                        Some(n) => n.namespace.clone(),
                        None => self.local_namespace(document, usage.form, true),
                    };
                    (QName { namespace, local }, (document, usage))
                }
            };
            out.list.push(Attr { name, declaration, usage: (document, usage), from: from.map(str::to_owned), inherited: false, missing });
        }
        if out.wildcard.is_none()
            && let Some(w) = uses.wildcard.as_deref()
        {
            out.wildcard = Some((document, w));
        }
    }

    fn attribute_children(&mut self, parent: usize, attrs: &AttrSet<'s>) {
        for attr in &attrs.list {
            if self.attribute(Some(parent), attr, None).is_none() {
                return;
            }
        }
        if let Some((document, wildcard)) = attrs.wildcard {
            let mut node = blank(NodeKind::AnyAttribute, "");
            self.wildcard_node(&mut node, document, wildcard, None);
            self.push(Some(parent), node, [None, None]);
        }
    }

    /// The node of an attribute; `global` when it is a root (a global declaration shown by itself).
    fn attribute(&mut self, parent: Option<usize>, attr: &Attr<'s>, global: Option<ComponentId>) -> Option<usize> {
        let (at, declaration) = attr.declaration;
        let (used_in, usage) = attr.usage;
        let mut node = blank(NodeKind::Attribute, &attr.name.local);
        if parent.is_none() {
            node.key = root_key(ComponentKind::Attribute, &attr.name);
            node.component = global;
        }
        node.namespace.clone_from(&attr.name.namespace);
        let mut type_component = None;
        let (label, values) = match (&declaration.inline_type, &declaration.type_name) {
            (Some(def), _) => (simple_base_label(def), facets::of_simple(def)),
            (None, Some(name)) => {
                let view = self.named_type(at, name);
                node.flags.missing |= view.missing;
                type_component = view.component;
                (view.label.unwrap_or_default(), view.note)
            }
            (None, None) => ("xs:anySimpleType".to_owned(), None),
        };
        let value = value_note(usage.default.as_ref().or(declaration.default.as_ref()), usage.fixed.as_ref().or(declaration.fixed.as_ref()));
        node.details.push(("type", label.clone()));
        if let Some(values) = &values {
            node.details.push(("values", values.clone()));
        }
        if let Some((key, v)) = &value {
            node.details.push((key, v.clone()));
        }
        if let Some(from) = &attr.from {
            node.details.push(("from", from.clone()));
        }
        if let Some(namespace) = &attr.name.namespace {
            node.details.push(("namespace", one_line(namespace, MAX_NAME)));
        }
        node.note = note_line(values, value).or_else(|| attr.from.clone());
        node.type_label = Some(label);
        node.type_component = type_component;
        node.flags.required = usage.use_ == Some(AttributeUse::Required);
        node.flags.inherited = attr.inherited;
        node.flags.reference = usage.reference.is_some();
        node.flags.missing |= attr.missing;
        node.min = u32::from(node.flags.required);
        node.documentation = documentation_of(usage.annotation.as_ref()).or_else(|| documentation_of(declaration.annotation.as_ref()));
        node.declaration = name_place(at, &declaration.name_span, &declaration.span);
        node.extent = place(at, &declaration.span);
        node.used_at = place(used_in, &usage.span);
        self.push(parent, node, [None, None])
    }
}

/// The key of the node of a global component shown as a root.
pub fn root_key(kind: ComponentKind, name: &QName) -> String {
    format!("{}:{}", kind.name(), one_line(&name.to_string(), MAX_NAME))
}

/// `extends X` or `restricts X`, when the type is derived from another.
fn derivation_label(def: &ComplexTypeDef) -> Option<String> {
    let (method, base) = match &def.content {
        ComplexContentDef::Complex { method, base, .. } | ComplexContentDef::Simple { method, base, .. } => (*method, base.as_ref()?),
        ComplexContentDef::Implicit { .. } => return None,
    };
    let verb = match method {
        DerivationMethod::Extension => "extends",
        DerivationMethod::Restriction => "restricts",
    };
    Some(format!("{verb} {}", type_label(&base.name)))
}

/// What a simple type is made from, as an element with an inline type says it.
fn simple_base_label(def: &SimpleTypeDef) -> String {
    match &def.kind {
        SimpleTypeKind::Restriction { base: Some(base), .. } => type_label(&base.name),
        SimpleTypeKind::Restriction { inline_base: Some(inner), .. } => simple_base_label_shallow(inner),
        SimpleTypeKind::List { .. } => "list".to_owned(),
        SimpleTypeKind::Union { .. } => "union".to_owned(),
        _ => "simple type".to_owned(),
    }
}

fn simple_base_label_shallow(def: &SimpleTypeDef) -> String {
    match &def.kind {
        SimpleTypeKind::Restriction { base: Some(base), .. } => type_label(&base.name),
        SimpleTypeKind::List { .. } => "list".to_owned(),
        SimpleTypeKind::Union { .. } => "union".to_owned(),
        _ => "simple type".to_owned(),
    }
}

/// `restriction of xs:string`, `list of xs:int`, `union of …`.
fn simple_derivation_label(def: &SimpleTypeDef) -> String {
    match &def.kind {
        SimpleTypeKind::Restriction { base: Some(base), .. } => format!("restriction of {}", type_label(&base.name)),
        SimpleTypeKind::Restriction { .. } => "restriction".to_owned(),
        SimpleTypeKind::List { item_type: Some(item), .. } => format!("list of {}", type_label(&item.name)),
        SimpleTypeKind::List { .. } => "list".to_owned(),
        SimpleTypeKind::Union { .. } => "union".to_owned(),
        SimpleTypeKind::Missing => "simple type".to_owned(),
    }
}

fn complex_details(def: &ComplexTypeDef) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(label) = derivation_label(def) {
        out.push(("derivation", label));
    }
    if def.abstract_ == Some(true) {
        out.push(("abstract", "yes".to_owned()));
    }
    if let Some(words) = def.final_.and_then(derivation_text) {
        out.push(("final", words));
    }
    if let Some(words) = def.block.and_then(derivation_text) {
        out.push(("block", words));
    }
    out
}

fn simple_details(def: &SimpleTypeDef) -> Vec<(&'static str, String)> {
    let mut out = vec![("derivation", simple_derivation_label(def))];
    match &def.kind {
        SimpleTypeKind::Restriction { facets: list, .. } => out.extend(facets::details(list)),
        SimpleTypeKind::Union { member_types, inline_members } => {
            let mut names: Vec<String> = member_types.iter().take(20).map(|t| type_label(&t.name)).collect();
            names.extend(inline_members.iter().take(20).map(simple_base_label));
            out.push(("members", one_line(&names.join(", "), 400)));
        }
        _ => {}
    }
    if let Some(words) = def.final_.and_then(derivation_text) {
        out.push(("final", words));
    }
    out
}

/// The components a diagram of a whole schema shows: its global elements (those nothing refers to first), or else its types.
pub fn default_roots(set: &SchemaSet, max: usize) -> Vec<ComponentId> {
    let mut roots = set.root_elements();
    if roots.is_empty() {
        roots = set
            .components()
            .filter(|(_, c)| matches!(c.kind, ComponentKind::ComplexType | ComponentKind::SimpleType | ComponentKind::Group))
            .map(|(id, _)| id)
            .collect();
    }
    roots.truncate(max);
    roots
}
