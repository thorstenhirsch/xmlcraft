//! The diagram of a schema: a forest of nodes (elements, attributes, compositors, groups, wildcards, types) with their occurrences,
//! types, documentation and places. It owns everything it says, so it can be kept and drawn without the schema.

use crate::set::ComponentId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Element,
    Attribute,
    Sequence,
    Choice,
    All,
    /// A reference to a model group, or a group itself.
    Group,
    /// What a type derived by extension takes from its base.
    Base,
    /// The attributes of an element or a type.
    Attributes,
    AttributeGroup,
    /// `xs:any`.
    Any,
    /// `xs:anyAttribute`.
    AnyAttribute,
    ComplexType,
    SimpleType,
}

impl NodeKind {
    /// `sequence`, `choice` or `all`.
    pub fn is_compositor(self) -> bool {
        matches!(self, Self::Sequence | Self::Choice | Self::All)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::Sequence => "sequence",
            Self::Choice => "choice",
            Self::All => "all",
            Self::Group => "group",
            Self::Base => "base",
            Self::Attributes => "attributes",
            Self::AttributeGroup => "attributeGroup",
            Self::Any => "any",
            Self::AnyAttribute => "anyAttribute",
            Self::ComplexType => "complexType",
            Self::SimpleType => "simpleType",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub abstract_: bool,
    pub nillable: bool,
    /// Its content leads back to something it is inside: it is not expanded unless asked.
    pub recursive: bool,
    /// Taken from a base type.
    pub inherited: bool,
    /// A `ref` to a global declaration.
    pub reference: bool,
    pub mixed: bool,
    /// What it refers to is not defined.
    pub missing: bool,
    /// An attribute that must be given.
    pub required: bool,
}

/// A place in a schema document of the set (an index into [`crate::SchemaSet::documents`]), as a byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub document: usize,
    pub start: usize,
    pub end: usize,
}

impl Place {
    pub fn contains(&self, document: usize, offset: usize) -> bool {
        self.document == document && self.start <= offset && offset <= self.end
    }

    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whether what is under a node is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Expansion {
    /// There is nothing under it.
    #[default]
    Leaf,
    Open,
    /// There is something under it that is not shown.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// A name for the node that stays the same while the schema does, to remember what was opened and closed.
    pub key: String,
    pub kind: NodeKind,
    /// The name of an element, attribute, type or group; empty for compositors and wildcards.
    pub name: String,
    pub namespace: Option<String>,
    /// The type, as it is said (`xs:string`, `AddressType`).
    pub type_label: Option<String>,
    /// A few words about its values or where it is from (`pattern [A-Z]{2}`, `default "EUR"`, `from BaseType`).
    pub note: Option<String>,
    pub min: u32,
    /// `None`: unbounded.
    pub max: Option<u32>,
    pub flags: Flags,
    pub documentation: Option<String>,
    /// Facts for a details view: what it is called and what it says.
    pub details: Vec<(&'static str, String)>,
    /// Where it is declared: its name, or the whole of an unnamed part.
    pub declaration: Option<Place>,
    /// All of what declares it, to know which node a place of a schema document is in.
    pub extent: Option<Place>,
    /// Where it is written in the content that holds it (the particle, the attribute).
    pub used_at: Option<Place>,
    /// The global component it is (a global element, a named type, a group).
    pub component: Option<ComponentId>,
    /// The named type of an element or attribute.
    pub type_component: Option<ComponentId>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub expansion: Expansion,
}

impl Node {
    /// The first line of its box.
    pub fn title(&self) -> String {
        match self.kind {
            NodeKind::Attribute => format!("@{}", self.name),
            NodeKind::Sequence | NodeKind::Choice | NodeKind::All => self.kind.name().to_owned(),
            NodeKind::Attributes => "attributes".to_owned(),
            NodeKind::Any => "any element".to_owned(),
            NodeKind::AnyAttribute => "any attribute".to_owned(),
            NodeKind::Base => format!("from {}", self.name),
            _ => self.name.clone(),
        }
    }

    /// The second line of its box.
    pub fn subtitle(&self) -> Option<String> {
        match self.kind {
            NodeKind::Element | NodeKind::Attribute => self.type_label.clone(),
            NodeKind::Group => Some("group".to_owned()),
            NodeKind::AttributeGroup => Some("attribute group".to_owned()),
            NodeKind::ComplexType => Some(self.type_label.clone().unwrap_or_else(|| "complex type".to_owned())),
            NodeKind::SimpleType => Some(self.type_label.clone().unwrap_or_else(|| "simple type".to_owned())),
            NodeKind::Any | NodeKind::AnyAttribute => self.type_label.clone(),
            NodeKind::Base => Some("inherited".to_owned()),
            _ => None,
        }
    }

    /// How often it may occur, when that is not exactly once (`0..1`, `1..∞`, `3`). Attributes say `optional` or `required`.
    pub fn occurrence(&self) -> Option<String> {
        if self.kind == NodeKind::Attribute {
            return Some(if self.flags.required { "required" } else { "optional" }.to_owned());
        }
        match (self.min, self.max) {
            (1, Some(1)) => None,
            (min, None) => Some(format!("{min}..∞")),
            (min, Some(max)) if min == max => Some(format!("{min}×")),
            (min, Some(max)) => Some(format!("{min}..{max}")),
        }
    }

    pub fn optional(&self) -> bool {
        self.min == 0
    }

    pub fn repeats(&self) -> bool {
        self.max.is_none_or(|m| m > 1)
    }

    /// What a screen reader says.
    pub fn accessible_name(&self) -> String {
        let mut out = match self.kind {
            NodeKind::Sequence | NodeKind::Choice | NodeKind::All => self.kind.name().to_owned(),
            NodeKind::Attributes => "attributes".to_owned(),
            NodeKind::Any => "any element".to_owned(),
            NodeKind::AnyAttribute => "any attribute".to_owned(),
            NodeKind::Base => format!("content of base type {}", self.name),
            NodeKind::ComplexType => format!("complex type {}", self.name),
            NodeKind::SimpleType => format!("simple type {}", self.name),
            NodeKind::AttributeGroup => format!("attribute group {}", self.name),
            kind => format!("{} {}", kind.name(), self.name),
        };
        if let Some(t) = &self.type_label
            && matches!(self.kind, NodeKind::Element | NodeKind::Attribute)
        {
            out.push_str(", type ");
            out.push_str(t);
        }
        match (self.kind, self.min, self.max) {
            (NodeKind::Attribute, _, _) => out.push_str(if self.flags.required { ", required" } else { ", optional" }),
            (_, 1, Some(1)) => {}
            (_, 0, Some(1)) => out.push_str(", optional"),
            (_, min, None) => out.push_str(&format!(", {min} to unbounded")),
            (_, min, Some(max)) if min == max => out.push_str(&format!(", exactly {min}")),
            (_, min, Some(max)) => out.push_str(&format!(", {min} to {max}")),
        }
        if self.flags.abstract_ {
            out.push_str(", abstract");
        }
        if self.flags.recursive {
            out.push_str(", recursive");
        }
        if self.flags.missing {
            out.push_str(", not defined");
        }
        match self.expansion {
            Expansion::Closed => out.push_str(", collapsed"),
            Expansion::Open => out.push_str(", expanded"),
            Expansion::Leaf => {}
        }
        out
    }
}

/// A diagram: nodes in an arena, children in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diagram {
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
    /// The node limit was reached: something is left out.
    pub truncated: bool,
}

impl Diagram {
    pub fn node(&self, index: usize) -> Option<&Node> {
        self.nodes.get(index)
    }

    pub fn find(&self, key: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.key == key)
    }

    /// The node written at `offset` of document `document`: the innermost part whose place holds it, else the innermost declaration.
    pub fn node_at(&self, document: usize, offset: usize) -> Option<usize> {
        let innermost = |place: fn(&Node) -> Option<&Place>| {
            self.nodes
                .iter()
                .enumerate()
                .filter_map(|(i, n)| place(n).filter(|p| p.contains(document, offset)).map(|p| (p.len(), i)))
                .min()
                .map(|(_, i)| i)
        };
        innermost(|n| n.used_at.as_ref()).or_else(|| innermost(|n| n.extent.as_ref()))
    }

    /// The node and what it is inside, from the node up to its root.
    pub fn path_to(&self, index: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut at = Some(index);
        while let Some(i) = at {
            if out.len() > self.nodes.len() {
                break;
            }
            let Some(node) = self.nodes.get(i) else { break };
            out.push(i);
            at = node.parent;
        }
        out
    }
}
