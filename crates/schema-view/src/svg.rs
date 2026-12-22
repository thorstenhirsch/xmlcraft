//! A diagram as SVG: a file of its own, or a part of the documentation page. Everything from the schema is escaped, and there are no
//! scripts and no references to anything outside.

use std::fmt::Write;

use crate::layout::{self, BAR, Font, GLYPH, HANDLE, PAD_X, PAD_Y, Rect, STACK, is_pill, pill_label};
use crate::model::{Diagram, Expansion, Node, NodeKind};
use crate::text::{escape, estimate_width, fit, one_line, push_escaped};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Light,
    Dark,
    /// Light or dark as the viewer prefers.
    Auto,
}

impl Theme {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// The colours of one theme.
struct Palette {
    background: &'static str,
    surface: &'static str,
    border: &'static str,
    text: &'static str,
    muted: &'static str,
    line: &'static str,
    pill: &'static str,
    missing: &'static str,
}

/// The accent of a kind, as CSS.
fn accent_of(kind: NodeKind, dark: bool) -> String {
    let [r, g, b] = layout::accent(kind, dark);
    format!("#{r:02x}{g:02x}{b:02x}")
}

const LIGHT: Palette = Palette {
    background: "#ffffff",
    surface: "#ffffff",
    border: "#c5ccd6",
    text: "#1f2328",
    muted: "#59636e",
    line: "#a7b0bc",
    pill: "#f1f4f8",
    missing: "#cf222e",
};

const DARK: Palette = Palette {
    background: "#16181d",
    surface: "#20242b",
    border: "#434a55",
    text: "#e6e8eb",
    muted: "#9aa4af",
    line: "#565e6a",
    pill: "#2a2f37",
    missing: "#ff7b72",
};

fn rules(p: &Palette, dark: bool) -> String {
    let (element, attribute, types, group, wildcard) = (
        accent_of(NodeKind::Element, dark),
        accent_of(NodeKind::Attribute, dark),
        accent_of(NodeKind::ComplexType, dark),
        accent_of(NodeKind::Group, dark),
        accent_of(NodeKind::Any, dark),
    );
    format!(
        ".xv-bg{{fill:{bg}}}.xv-box{{fill:{surface};stroke:{border};stroke-width:1}}.xv-shadow{{fill:{surface};stroke:{border};stroke-width:1}}\
.optional>.xv-box,.optional>.xv-shadow{{stroke-dasharray:4 3}}.xv-pill{{fill:{pill};stroke:{border};stroke-width:1}}\
.xv-title{{fill:{text};font-weight:600;font-size:13px}}.xv-sub{{fill:{muted};font-size:11.5px}}.xv-type{{fill:{types}}}.xv-note{{fill:{muted};font-size:11px;font-style:italic}}\
.xv-badge{{fill:{muted};font-size:10.5px}}.xv-label{{fill:{text};font-size:11.5px}}.xv-line{{fill:none;stroke:{line};stroke-width:1.2}}\
.xv-glyph{{stroke:{muted};stroke-width:1.2;fill:none}}.xv-dot{{fill:{muted}}}\
.k-element>.xv-bar{{fill:{element}}}.k-attribute>.xv-bar{{fill:{attribute}}}.k-type>.xv-bar{{fill:{types}}}.k-group>.xv-bar{{fill:{group}}}\
.k-wildcard>.xv-bar{{fill:{wildcard}}}.k-base>.xv-bar{{fill:{types}}}.k-base>.xv-box{{stroke-dasharray:2 2}}\
.abstract>.xv-title{{font-style:italic}}.inherited>.xv-title{{fill:{muted}}}.missing>.xv-box{{stroke:{missing}}}.missing>.xv-title{{fill:{missing}}}\
.xv-handle{{fill:{surface};stroke:{muted};stroke-width:1}}.xv-plus{{stroke:{text};stroke-width:1.2}}a{{cursor:pointer}}a:hover>.xv-node>.xv-box{{stroke:{element};stroke-width:1.6}}",
        bg = p.background,
        surface = p.surface,
        border = p.border,
        text = p.text,
        muted = p.muted,
        line = p.line,
        pill = p.pill,
        missing = p.missing,
    )
}

/// The style sheet of the diagrams, for a theme.
pub fn style_sheet(theme: Theme) -> String {
    let font = "svg.xv{font-family:Inter,-apple-system,'Segoe UI',Roboto,Helvetica,Arial,sans-serif}";
    match theme {
        Theme::Light => format!("{font}{}", rules(&LIGHT, false)),
        Theme::Dark => format!("{font}{}", rules(&DARK, true)),
        Theme::Auto => format!("{font}{}@media (prefers-color-scheme: dark){{{}}}", rules(&LIGHT, false), rules(&DARK, true)),
    }
}

/// Where a node's box leads when clicked (a fragment of the same page), if anywhere.
pub type Link<'a> = &'a dyn Fn(&Node) -> Option<String>;

pub struct SvgOptions<'a> {
    pub theme: Theme,
    /// What the picture is of, for a screen reader.
    pub title: &'a str,
    /// Put the style sheet and a background into the picture (a file of its own) rather than leave them to the page around it.
    pub standalone: bool,
    pub link: Option<Link<'a>>,
}

impl Default for SvgOptions<'_> {
    fn default() -> Self {
        Self { theme: Theme::Light, title: "Content model", standalone: true, link: None }
    }
}

/// The margin around the diagram.
const MARGIN: f32 = 12.0;

/// The diagram as an SVG document.
pub fn to_svg(diagram: &Diagram, options: &SvgOptions<'_>) -> String {
    let mut measure = |text: &str, font: Font| estimate_width(text, font.size(), font.bold());
    let layout = layout::layout(diagram, &mut measure);
    let (width, height) = (layout.width + 2.0 * MARGIN, layout.height + 2.0 * MARGIN);
    let mut out = String::new();
    let _ = write!(
        out,
        "<svg class=\"xv\" xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" viewBox=\"0 0 {width:.0} {height:.0}\" role=\"img\" aria-label=\""
    );
    push_escaped(&mut out, &one_line(options.title, 300));
    out.push_str("\">");
    if options.standalone {
        let _ = write!(out, "<style>{}</style><rect class=\"xv-bg\" width=\"100%\" height=\"100%\"/>", style_sheet(options.theme));
    }
    let _ = write!(out, "<g transform=\"translate({MARGIN},{MARGIN})\">");
    for c in &layout.connectors {
        let [a, b, c2, d] = c.points;
        let _ = write!(out, "<path class=\"xv-line\" d=\"M{:.1} {:.1}H{:.1}V{:.1}H{:.1}\"/>", a.0, a.1, b.0, c2.1, d.0);
    }
    for (index, node) in diagram.nodes.iter().enumerate() {
        let Some(Some(rect)) = layout.boxes.get(index) else { continue };
        let link = options.link.and_then(|l| l(node));
        if let Some(href) = &link {
            let _ = write!(out, "<a href=\"{}\">", escape(href));
        }
        draw_node(&mut out, node, *rect);
        if link.is_some() {
            out.push_str("</a>");
        }
    }
    out.push_str("</g></svg>");
    out
}

fn class_of(node: &Node) -> String {
    let kind = match node.kind {
        NodeKind::Element => "k-element",
        NodeKind::Attribute => "k-attribute",
        NodeKind::ComplexType | NodeKind::SimpleType => "k-type",
        NodeKind::Group | NodeKind::AttributeGroup => "k-group",
        NodeKind::Any | NodeKind::AnyAttribute => "k-wildcard",
        NodeKind::Base => "k-base",
        NodeKind::Sequence | NodeKind::Choice | NodeKind::All => "k-compositor",
        NodeKind::Attributes => "k-attributes",
    };
    let mut class = format!("xv-node {kind}");
    for (on, name) in [
        (node.optional(), " optional"),
        (node.flags.abstract_, " abstract"),
        (node.flags.inherited && node.kind != NodeKind::Base, " inherited"),
        (node.flags.recursive, " recursive"),
        (node.flags.missing, " missing"),
    ] {
        if on {
            class.push_str(name);
        }
    }
    class
}

fn draw_node(out: &mut String, node: &Node, r: Rect) {
    let _ = write!(out, "<g class=\"{}\" aria-label=\"", class_of(node));
    push_escaped(out, &node.accessible_name());
    out.push_str("\">");
    let title = match &node.documentation {
        Some(doc) => format!("{}\n{}", node.accessible_name(), one_line(doc, 600)),
        None => node.accessible_name(),
    };
    out.push_str("<title>");
    push_escaped(out, &title);
    out.push_str("</title>");
    let pill = is_pill(node.kind);
    let radius = if pill { r.h / 2.0 } else { 6.0 };
    if node.repeats() && node.kind != NodeKind::Attribute {
        let _ = write!(
            out,
            "<rect class=\"xv-shadow\" x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{radius:.0}\"/>",
            r.x + STACK,
            r.y + STACK,
            r.w,
            r.h
        );
    }
    let box_class = if pill { "xv-box xv-pill" } else { "xv-box" };
    let _ =
        write!(out, "<rect class=\"{box_class}\" x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{radius:.0}\"/>", r.x, r.y, r.w, r.h);
    let measure = |text: &str, font: Font| estimate_width(text, font.size(), font.bold());
    let badge = node.occurrence();
    let badge_width = badge.as_deref().map_or(0.0, |b| measure(b, Font::Badge) + 10.0);
    if pill {
        let mut x = r.x + PAD_X;
        if node.kind.is_compositor() {
            draw_glyph(out, node.kind, x - 1.0, r.center_y() - GLYPH / 2.0);
            x += GLYPH + 4.0;
        }
        text(out, "xv-label", x, r.center_y() + 4.0, &pill_label(node), false);
        if let Some(badge) = &badge {
            text(out, "xv-badge", r.right() - PAD_X, r.center_y() + 4.0, badge, true);
        }
    } else {
        // The bar, clipped to the rounded corners of the box by being a little inside.
        let _ = write!(
            out,
            "<rect class=\"xv-bar\" x=\"{:.1}\" y=\"{:.1}\" width=\"{BAR}\" height=\"{:.1}\" rx=\"2\"/>",
            r.x + 1.0,
            r.y + 4.0,
            (r.h - 8.0).max(0.0)
        );
        let left = r.x + BAR + PAD_X - 2.0;
        let room = (r.w - BAR - 2.0 * PAD_X + 4.0).max(0.0);
        let mut y = r.y + PAD_Y;
        let shown = fit(&node.title(), (room - badge_width).max(0.0), &mut |t| measure(t, Font::Title));
        text(out, "xv-title", left, y + 13.0, &shown, false);
        if let Some(badge) = &badge {
            text(out, "xv-badge", r.right() - PAD_X + 2.0, y + 13.0, badge, true);
        }
        y += Font::Title.line();
        if let Some(sub) = node.subtitle() {
            let shown = fit(&sub, room, &mut |t| measure(t, Font::Subtitle));
            // A type that can be looked at by itself is coloured as types are.
            let typed = node.type_component.is_some() || node.kind == NodeKind::ComplexType;
            text(out, if typed { "xv-sub xv-type" } else { "xv-sub" }, left, y + 11.0, &shown, false);
            y += Font::Subtitle.line();
        }
        if let Some(note) = &node.note {
            let shown = fit(note, room, &mut |t| measure(t, Font::Note));
            text(out, "xv-note", left, y + 10.5, &shown, false);
        }
    }
    if node.expansion == Expansion::Closed {
        let (cx, cy) = (r.right(), r.center_y());
        let _ = write!(
            out,
            "<circle class=\"xv-handle\" cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{HANDLE}\"/><path class=\"xv-plus\" d=\"M{:.1} {cy:.1}H{:.1}M{cx:.1} {:.1}V{:.1}\"/>",
            cx - 3.5,
            cx + 3.5,
            cy - 3.5,
            cy + 3.5
        );
    }
    out.push_str("</g>");
}

fn draw_glyph(out: &mut String, kind: NodeKind, x: f32, y: f32) {
    let (lines, dots) = layout::glyph(kind);
    out.push_str("<path class=\"xv-glyph\" d=\"");
    for (x1, y1, x2, y2) in lines {
        let _ = write!(out, "M{:.1} {:.1}L{:.1} {:.1}", x + x1, y + y1, x + x2, y + y2);
    }
    out.push_str("\"/>");
    for (cx, cy, radius) in dots {
        let _ = write!(out, "<circle class=\"xv-dot\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{radius}\"/>", x + cx, y + cy);
    }
}

fn text(out: &mut String, class: &str, x: f32, y: f32, content: &str, end: bool) {
    let anchor = if end { " text-anchor=\"end\"" } else { "" };
    let _ = write!(out, "<text class=\"{class}\" x=\"{x:.1}\" y=\"{y:.1}\"{anchor}>");
    push_escaped(out, content);
    out.push_str("</text>");
}
