//! A left-to-right tree layout of a diagram, and the geometry of its boxes, shared by every renderer: the SVG of this crate and
//! the window's painter measure text their own way and draw the same shapes.

use crate::model::{Diagram, Expansion, Node, NodeKind};

/// The text styles of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Font {
    Title,
    Subtitle,
    Note,
    Badge,
}

impl Font {
    /// The size in pixels at 100 %.
    pub fn size(self) -> f32 {
        match self {
            Self::Title => 13.0,
            Self::Subtitle => 11.5,
            Self::Note => 11.0,
            Self::Badge => 10.5,
        }
    }

    pub fn bold(self) -> bool {
        self == Self::Title
    }

    /// The height of a line.
    pub fn line(self) -> f32 {
        match self {
            Self::Title => 17.0,
            Self::Subtitle => 15.0,
            Self::Note => 14.0,
            Self::Badge => 14.0,
        }
    }
}

pub const PAD_X: f32 = 10.0;
pub const PAD_Y: f32 = 5.0;
/// The bar at the left edge that says what kind of box it is.
pub const BAR: f32 = 4.0;
/// Between a box and its children: room for the connector and the expand button.
pub const H_GAP: f32 = 34.0;
/// Between two boxes, one above the other.
pub const V_GAP: f32 = 10.0;
pub const ROOT_GAP: f32 = 28.0;
/// The offset of the second box drawn behind one that may repeat.
pub const STACK: f32 = 4.0;
/// The radius of the expand button on the right edge of a box.
pub const HANDLE: f32 = 7.0;
const MIN_WIDTH: f32 = 96.0;
const MAX_WIDTH: f32 = 280.0;
/// The side of the square a compositor's sign is drawn in.
pub const GLYPH: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

/// The elbow from a box to one of its children: out of the parent, along the middle of the gap, into the child.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Connector {
    pub child: usize,
    pub points: [(f32, f32); 4],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// For each node of the diagram its box; none for a node under a closed one.
    pub boxes: Vec<Option<Rect>>,
    pub connectors: Vec<Connector>,
    pub width: f32,
    pub height: f32,
}

/// A line of a sign: x1, y1, x2, y2.
pub type Stroke = (f32, f32, f32, f32);
/// A dot of a sign: x, y, radius.
pub type Dot = (f32, f32, f32);

/// The sign of a compositor in a [`GLYPH`] square.
pub fn glyph(kind: NodeKind) -> (&'static [Stroke], &'static [Dot]) {
    match kind {
        NodeKind::Sequence => (&[(2.0, 8.0, 14.0, 8.0)], &[(3.0, 8.0, 2.0), (8.0, 8.0, 2.0), (13.0, 8.0, 2.0)]),
        NodeKind::Choice => (
            &[(3.0, 8.0, 12.0, 3.0), (3.0, 8.0, 13.0, 8.0), (3.0, 8.0, 12.0, 13.0)],
            &[(3.0, 8.0, 2.0), (12.5, 3.0, 1.5), (13.0, 8.0, 2.4), (12.5, 13.0, 1.5)],
        ),
        NodeKind::All => (
            &[(3.5, 3.0, 3.5, 13.0), (3.5, 3.0, 12.0, 3.0), (3.5, 8.0, 12.0, 8.0), (3.5, 13.0, 12.0, 13.0)],
            &[(12.5, 3.0, 2.0), (12.5, 8.0, 2.0), (12.5, 13.0, 2.0)],
        ),
        _ => (&[], &[]),
    }
}

/// The colour of the bar (and of the repeat count) of a kind of node, in a light or a dark theme, as red, green, blue.
pub const fn accent(kind: NodeKind, dark: bool) -> [u8; 3] {
    match (kind, dark) {
        (NodeKind::Element, false) => [0x1f, 0x6f, 0xeb],
        (NodeKind::Element, true) => [0x58, 0xa6, 0xff],
        (NodeKind::Attribute, false) => [0xb3, 0x59, 0x00],
        (NodeKind::Attribute, true) => [0xe3, 0xa8, 0x57],
        (NodeKind::ComplexType | NodeKind::SimpleType | NodeKind::Base, false) => [0x82, 0x50, 0xdf],
        (NodeKind::ComplexType | NodeKind::SimpleType | NodeKind::Base, true) => [0xbc, 0x8c, 0xff],
        (NodeKind::Group | NodeKind::AttributeGroup, false) => [0x1a, 0x7f, 0x37],
        (NodeKind::Group | NodeKind::AttributeGroup, true) => [0x56, 0xd3, 0x64],
        (_, false) => [0x6e, 0x77, 0x81],
        (_, true) => [0x8b, 0x94, 0x9e],
    }
}

/// Whether the node is drawn as a small pill (a compositor, the attributes) rather than a box of lines.
pub fn is_pill(kind: NodeKind) -> bool {
    kind.is_compositor() || kind == NodeKind::Attributes
}

/// The words of a pill.
pub fn pill_label(node: &Node) -> String {
    match (node.kind, &node.note) {
        (NodeKind::Attributes, Some(count)) => format!("@ attributes · {count}"),
        _ => node.title(),
    }
}

/// The size of a node's box, `measure` giving the width of a text in a style.
pub fn size(node: &Node, measure: &mut dyn FnMut(&str, Font) -> f32) -> (f32, f32) {
    if is_pill(node.kind) {
        let mut width = measure(&pill_label(node), Font::Subtitle) + 2.0 * PAD_X;
        if node.kind.is_compositor() {
            width += GLYPH + 5.0;
        }
        if let Some(badge) = node.occurrence() {
            width += measure(&badge, Font::Badge) + 8.0;
        }
        return (width.ceil().min(MAX_WIDTH), 24.0);
    }
    let mut title = measure(&node.title(), Font::Title);
    if let Some(badge) = node.occurrence() {
        title += measure(&badge, Font::Badge) + 10.0;
    }
    let mut width = title;
    let mut height = Font::Title.line();
    if let Some(sub) = node.subtitle() {
        width = width.max(measure(&sub, Font::Subtitle));
        height += Font::Subtitle.line();
    }
    if let Some(note) = &node.note {
        width = width.max(measure(note, Font::Note));
        height += Font::Note.line();
    }
    ((width + 2.0 * PAD_X + BAR).ceil().clamp(MIN_WIDTH, MAX_WIDTH), height + 2.0 * PAD_Y)
}

/// Place the boxes of `diagram`: roots one under another, the children of a node to its right in order, a node centred on its
/// children.
pub fn layout(diagram: &Diagram, measure: &mut dyn FnMut(&str, Font) -> f32) -> Layout {
    let count = diagram.nodes.len();
    let sizes: Vec<(f32, f32)> = diagram.nodes.iter().map(|n| size(n, measure)).collect();
    let open = |i: usize| diagram.nodes.get(i).is_some_and(|n| n.expansion == Expansion::Open);
    // A child is always later in the arena than its parent, so the heights of the subtrees are known from the end backwards, and
    // the places from the start forwards.
    let mut heights = vec![0f32; count];
    for i in (0..count).rev() {
        let Some(node) = diagram.nodes.get(i) else { continue };
        let own = sizes.get(i).map_or(0.0, |s| s.1) + if node.repeats() { STACK } else { 0.0 };
        let mut children = 0f32;
        if open(i) {
            let below: Vec<f32> = node.children.iter().filter(|&&c| c > i).filter_map(|&c| heights.get(c).copied()).collect();
            if !below.is_empty() {
                children = below.iter().sum::<f32>() + V_GAP * (below.len() - 1) as f32;
            }
        }
        if let Some(h) = heights.get_mut(i) {
            *h = own.max(children);
        }
    }
    let mut boxes: Vec<Option<Rect>> = vec![None; count];
    // Where the subtree of each shown node starts.
    let mut tops = vec![0f32; count];
    let mut x_of = vec![0f32; count];
    let mut top = 0f32;
    for &root in &diagram.roots {
        if let Some(t) = tops.get_mut(root) {
            *t = top;
        }
        if let Some(b) = boxes.get_mut(root) {
            *b = Some(Rect::default());
        }
        top += heights.get(root).copied().unwrap_or(0.0) + ROOT_GAP;
    }
    for i in 0..count {
        if boxes.get(i).is_none_or(Option::is_none) {
            continue;
        }
        let (Some(node), Some(&(w, h))) = (diagram.nodes.get(i), sizes.get(i)) else { continue };
        let x = x_of.get(i).copied().unwrap_or(0.0);
        let subtree_top = tops.get(i).copied().unwrap_or(0.0);
        let subtree = heights.get(i).copied().unwrap_or(h);
        if let Some(b) = boxes.get_mut(i) {
            *b = Some(Rect { x, y: subtree_top, w, h });
        }
        if !open(i) {
            continue;
        }
        let below: Vec<usize> = node.children.iter().copied().filter(|&c| c > i && c < count).collect();
        let block: f32 = below.iter().filter_map(|&c| heights.get(c)).sum::<f32>() + V_GAP * below.len().saturating_sub(1) as f32;
        let mut at = subtree_top + ((subtree - block) / 2.0).max(0.0);
        for c in below {
            if let (Some(t), Some(cx), Some(b)) = (tops.get_mut(c), x_of.get_mut(c), boxes.get_mut(c)) {
                *t = at;
                *cx = x + w + H_GAP;
                *b = Some(Rect::default());
            }
            at += heights.get(c).copied().unwrap_or(0.0) + V_GAP;
        }
    }
    // Centre each node on its children (they have their final places: from the end backwards).
    for i in (0..count).rev() {
        if !open(i) {
            continue;
        }
        let Some(node) = diagram.nodes.get(i) else { continue };
        let centre = |c: usize| boxes.get(c).copied().flatten().map(|r| r.center_y());
        let (Some(first), Some(last)) = (node.children.first().and_then(|&c| centre(c)), node.children.last().and_then(|&c| centre(c))) else {
            continue;
        };
        let subtree_top = tops.get(i).copied().unwrap_or(0.0);
        let subtree = heights.get(i).copied().unwrap_or(0.0);
        if let Some(Some(rect)) = boxes.get_mut(i) {
            let lowest = (subtree_top + subtree - rect.h - if node.repeats() { STACK } else { 0.0 }).max(subtree_top);
            rect.y = ((first + last) / 2.0 - rect.h / 2.0).clamp(subtree_top, lowest);
        }
    }
    let mut connectors = Vec::new();
    let mut width = 0f32;
    let mut height = 0f32;
    for (i, node) in diagram.nodes.iter().enumerate() {
        let Some(Some(rect)) = boxes.get(i).copied() else { continue };
        let extra = if node.repeats() { STACK } else { 0.0 };
        width = width.max(rect.right() + extra + HANDLE);
        height = height.max(rect.bottom() + extra);
        if node.expansion != Expansion::Open {
            continue;
        }
        let from = (rect.right(), rect.center_y());
        let middle = rect.right() + H_GAP / 2.0;
        for &c in &node.children {
            if let Some(Some(child)) = boxes.get(c).copied() {
                let to = (child.x, child.center_y());
                connectors.push(Connector { child: c, points: [from, (middle, from.1), (middle, to.1), to] });
            }
        }
    }
    Layout { boxes, connectors, width, height }
}
