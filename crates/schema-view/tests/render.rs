//! The layout, the SVG and the documentation page: nothing overlaps, everything is escaped, nothing runs away.

mod common;

use common::{PURCHASE_ORDER, schema, set_of, set_with};
use proptest::prelude::*;
use xmlcraft_schema_view::layout::{Font, Rect, layout};
use xmlcraft_schema_view::svg::{SvgOptions, Theme, to_svg};
use xmlcraft_schema_view::text::{escape, one_line, paragraphs};
use xmlcraft_schema_view::{Diagram, DocOptions, SchemaSet, ViewState, build, default_roots, documentation};

fn measure(text: &str, font: Font) -> f32 {
    text.chars().count() as f32 * font.size() * 0.55
}

fn whole(set: &SchemaSet, depth: usize) -> Diagram {
    build(set, &default_roots(set, 50), &ViewState::with_depth(depth))
}

/// No two boxes overlap, every connector goes from a parent to the right.
fn check_layout(d: &Diagram) {
    let l = layout(d, &mut measure);
    let boxes: Vec<(usize, Rect)> = l.boxes.iter().enumerate().filter_map(|(i, b)| b.map(|b| (i, b))).collect();
    for (at, &(i, a)) in boxes.iter().enumerate() {
        assert!(a.x >= 0.0 && a.y >= -0.5 && a.right() <= l.width + 0.5 && a.bottom() <= l.height + 0.5, "{i}: {a:?} {l:?}");
        for &(j, b) in &boxes[at + 1..] {
            let apart = a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y + 0.5 || b.bottom() <= a.y + 0.5;
            assert!(apart, "{i} {a:?} overlaps {j} {b:?}");
        }
    }
    for c in &l.connectors {
        let [from, _, _, to] = c.points;
        assert!(to.0 > from.0, "{c:?}");
    }
}

#[test]
fn boxes_do_not_overlap() {
    let set = set_of(PURCHASE_ORDER);
    for depth in 0..6 {
        check_layout(&whole(&set, depth));
    }
    let empty = Diagram::default();
    assert_eq!(layout(&empty, &mut measure).width, 0.0);
}

/// A schema whose names, namespace, documentation and values try to get out of the picture.
fn hostile() -> String {
    "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:&lt;script&gt;alert(1)&lt;/script&gt;'>\
     <xs:annotation><xs:documentation><![CDATA[</style></svg><script>alert('doc')</script><img src=x onerror=alert(2)>]]></xs:documentation></xs:annotation>\
     <xs:element name='&lt;img src=x onerror=alert(3)&gt;\"&apos;&amp;' type='s'/>\
     <xs:element name='e' default='&lt;/text&gt;&lt;script&gt;'>\
       <xs:annotation><xs:documentation><![CDATA[<script>alert(4)</script> javascript:alert(5) <a href=\"http://evil.example\">x</a>]]></xs:documentation></xs:annotation>\
     </xs:element>\
     <xs:simpleType name='s'><xs:restriction base='xs:string'><xs:enumeration value='&lt;script&gt;e()&lt;/script&gt;'/><xs:pattern value='\"&gt;&lt;script&gt;'/></xs:restriction></xs:simpleType>\
     </xs:schema>"
        .to_owned()
}

fn nothing_active(out: &str) {
    for bad in ["<script", "<img", "onerror=alert(2)>", "<a href=\"http", "</style></svg>"] {
        let found = out.match_indices(bad).count();
        assert_eq!(found, 0, "{bad} in {out}");
    }
}

#[test]
fn hostile_names_and_documentation_are_escaped() {
    let set = set_of(&hostile());
    let ids: Vec<_> = set.components().map(|(id, _)| id).collect();
    for &id in &ids {
        let d = build(&set, &[id], &ViewState::with_depth(3));
        let svg = to_svg(&d, &SvgOptions { title: "\"><script>t()</script>", ..SvgOptions::default() });
        nothing_active(&svg);
    }
    let doc = documentation(&set, &DocOptions { title: Some("</title><script>x()</script>".to_owned()), ..DocOptions::default() });
    nothing_active(&doc.html);
    assert!(doc.html.contains("&lt;script&gt;alert(4)&lt;/script&gt;"), "documentation is kept as text");
    assert!(doc.html.contains("default-src 'none'"));
    assert!(!doc.html.contains("url("), "no references to anything outside");
}

#[test]
fn control_characters_and_long_text_are_cut() {
    assert_eq!(one_line("a\u{0}b\n\tc", 10), "a b c");
    assert!(one_line(&"x".repeat(1_000_000), 100).chars().count() <= 100);
    assert_eq!(escape("\u{1}<&>\"'"), "\u{fffd}&lt;&amp;&gt;&quot;&#39;");
    assert!(paragraphs(&"line\n".repeat(100_000), 50).chars().count() <= 50);
}

#[test]
fn the_svg_has_the_boxes_and_links() {
    let set = set_of(PURCHASE_ORDER);
    let d = whole(&set, 1);
    let svg = to_svg(&d, &SvgOptions { theme: Theme::Dark, ..SvgOptions::default() });
    assert!(svg.starts_with("<svg class=\"xv\" xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(svg.ends_with("</svg>"));
    for name in ["order", "customer", "shipTo", "creditCard", "@currency"] {
        assert!(svg.contains(&format!(">{name}</text>")), "{name}");
    }
    assert!(svg.contains("0..∞") && svg.contains("1..∞"), "occurrences");
    assert!(svg.contains("#16181d"), "the dark background");
    let link = |_: &xmlcraft_schema_view::Node| Some("#x\"y".to_owned());
    let linked = to_svg(&d, &SvgOptions { link: Some(&link), standalone: false, ..SvgOptions::default() });
    assert!(linked.contains("<a href=\"#x&quot;y\">") && !linked.contains("<style>"));
}

#[test]
fn the_documentation_covers_every_component_and_links_them() {
    let set = set_of(PURCHASE_ORDER);
    let doc = documentation(&set, &DocOptions::default());
    assert_eq!(doc.components, set.components().count());
    assert_eq!(doc.omitted, 0);
    assert!(doc.diagrams > 5);
    assert!(doc.html.starts_with("<!DOCTYPE html>"));
    for id in ["element-order", "complexType-ItemType", "simpleType-Currency", "group-Addresses", "attributeGroup-Tracking"] {
        assert!(doc.html.contains(&format!("<article id=\"{id}\">")), "{id}");
        assert!(doc.html.contains(&format!("href=\"#{id}\"")), "a link to {id}");
    }
    assert!(doc.html.contains("Orders a shop sends to its warehouse."));
    assert!(doc.html.contains("EUR | USD"), "the enumeration");
    assert!(!doc.html.contains("<script"));
    // Every link to a fragment leads to something.
    for (at, _) in doc.html.match_indices("href=\"#") {
        let target = doc.html[at + 7..].split('"').next().expect("a target");
        assert!(doc.html.contains(&format!("id=\"{target}\"")), "{target}");
    }
}

#[test]
fn a_huge_schema_gives_a_bounded_document() {
    let mut body = String::new();
    for i in 0..400 {
        body.push_str(&format!(
            "<xs:element name='e{i}'><xs:complexType><xs:sequence><xs:element name='a' type='xs:int'/></xs:sequence></xs:complexType></xs:element>"
        ));
    }
    let set = set_of(&schema(&body));
    let doc = documentation(&set, &DocOptions { max_components: 10, ..DocOptions::default() });
    assert_eq!((doc.components, doc.omitted), (10, 390));
    assert!(doc.html.contains("390 components are not documented"));
    let doc = documentation(&set, &DocOptions { max_bytes: 100_000, ..DocOptions::default() });
    assert!(doc.html.len() < 140_000, "{}", doc.html.len());
    assert!(doc.omitted > 0);
}

#[test]
fn two_components_of_one_name_get_different_anchors() {
    let other = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:b'><xs:element name='x'/></xs:schema>";
    let main = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:a'><xs:import namespace='urn:b' schemaLocation='b.xsd'/><xs:element name='x'/></xs:schema>";
    let doc = documentation(&set_with(main, &[("b.xsd", other)]), &DocOptions::default());
    assert!(doc.html.contains("id=\"element-x\"") && doc.html.contains("id=\"element-x-2\""));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_nesting_of_particles_is_drawn(shape in proptest::collection::vec(0u8..8, 0..60), depth in 0usize..6) {
        let mut body = String::from("<xs:element name='r'><xs:complexType><xs:sequence>");
        let mut open = Vec::new();
        for (i, what) in shape.iter().enumerate() {
            match what {
                0 => { body.push_str("<xs:sequence>"); open.push("sequence"); }
                1 => { body.push_str("<xs:choice minOccurs='0' maxOccurs='unbounded'>"); open.push("choice"); }
                2 => { if let Some(tag) = open.pop() { body.push_str(&format!("</xs:{tag}>")); } }
                3 => body.push_str(&format!("<xs:element name='e{i}' type='xs:int' maxOccurs='3'/>")),
                4 => body.push_str(&format!("<xs:element name='n{i}'><xs:complexType><xs:sequence><xs:element ref='r'/></xs:sequence><xs:attribute name='a'/></xs:complexType></xs:element>")),
                5 => body.push_str("<xs:any namespace='##any'/>"),
                6 => body.push_str("<xs:group ref='g'/>"),
                _ => body.push_str(&format!("<xs:element name='t{i}' type='T'/>")),
            }
        }
        while let Some(tag) = open.pop() {
            body.push_str(&format!("</xs:{tag}>"));
        }
        body.push_str("</xs:sequence></xs:complexType></xs:element>\
                       <xs:group name='g'><xs:choice><xs:element name='x' type='T'/></xs:choice></xs:group>\
                       <xs:complexType name='T'><xs:sequence><xs:group ref='g' minOccurs='0'/></xs:sequence></xs:complexType>");
        let set = set_of(&schema(&body));
        let d = whole(&set, depth);
        prop_assert!(d.nodes.len() <= 1500);
        for (i, n) in d.nodes.iter().enumerate() {
            prop_assert!(n.children.iter().all(|&c| c > i && d.nodes[c].parent == Some(i)));
        }
        check_layout(&d);
        let _ = to_svg(&d, &SvgOptions::default());
    }
}
