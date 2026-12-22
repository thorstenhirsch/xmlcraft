//! The Schema tool window in the real shell: the diagram of a schema, opening and selecting nodes, the jump to a declaration, the
//! diagram of the schema a document names with the element at the caret selected, and the exports. Schemas are read on a thread, so
//! they are waited for by polling, never by counting frames.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

const SCHEMA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="customer" type="Customer"/>
        <xs:element name="item" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:attribute name="id" type="xs:ID" use="required"/>
    </xs:complexType>
  </xs:element>
  <xs:complexType name="Customer">
    <xs:annotation><xs:documentation>Who buys.</xs:documentation></xs:annotation>
    <xs:sequence>
      <xs:element name="street" type="xs:string"/>
    </xs:sequence>
  </xs:complexType>
</xs:schema>
"#;

const DOCUMENT: &str = r#"<order id="a" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="order.xsd">
  <customer>
    <street>Elm Street</street>
  </customer>
  <item>Book</item>
</order>
"#;

const CUSTOMER: &str = "element customer, type Customer, collapsed";

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn files(dir: &Path) -> (PathBuf, PathBuf) {
    let schema = dir.join("order.xsd");
    let document = dir.join("order.xml");
    std::fs::write(&schema, SCHEMA).expect("writes");
    std::fs::write(&document, DOCUMENT).expect("writes");
    (schema, document)
}

/// Step the shell until `done` holds (or fail after `secs` seconds).
fn wait_for(h: &mut Harness<'static, XmlCraftApp>, secs: u64, what: &str, mut done: impl FnMut(&mut Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !done(h) {
        if started.elapsed() >= Duration::from_secs(secs) {
            let mut labels = String::new();
            for node in h.query_all_by(|_| true) {
                if let Some(label) = node.accesskit_node().label() {
                    labels.push_str(&format!("{:?} {label}\n", node.accesskit_node().role()));
                }
            }
            panic!("waiting for {what}:\n{labels}\nstatus: {}", h.state().status);
        }
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait_for(h, 20, "the first analysis", |h| h.state().problems().is_some());
    h.run_steps(2);
}

fn node(h: &Harness<'static, XmlCraftApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn show_diagram(h: &mut Harness<'static, XmlCraftApp>) {
    assert!(h.state_mut().execute("xml.schema_diagram"));
    wait_for(h, 30, "the diagram", |h| node(h, "element order, expanded"));
    h.run_steps(2);
}

/// Whether the diagram says the node is the selected one.
fn is_chosen(h: &Harness<'static, XmlCraftApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// The selected text of the document being shown.
fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let text = doc.editor().text();
    let s = doc.editor().selections()[0];
    let (start, end) = (s.start().min(s.end()), s.start().max(s.end()));
    text.get(start..end).unwrap_or_default().to_owned()
}

fn click(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    // (A pointer is over what it clicks for a frame first, as a hand is.)
    h.get_by_label(label).hover();
    h.run_steps(2);
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn a_schema_is_drawn_nodes_open_and_a_click_goes_to_the_declaration() {
    let dir = tempfile::tempdir().expect("dir");
    let (schema, _) = files(dir.path());
    let mut h = shell();
    open(&mut h, &schema);
    assert!(!h.state().panel_visible(Panel::Schema), "hidden by default");
    assert!(h.state_mut().panel_relevant(Panel::Schema), "the rail icon is lit for a schema");
    show_diagram(&mut h);
    assert!(h.state().panel_visible(Panel::Schema));
    for label in ["sequence, expanded", CUSTOMER, "element item, type xs:string, 1 to unbounded", "attribute id, type xs:ID, required"] {
        assert!(node(&h, label), "{label}");
    }
    assert!(!node(&h, "element street, type xs:string"), "the next level is closed");
    click(&mut h, "Expand customer");
    assert!(node(&h, "element street, type xs:string"), "opened");
    click(&mut h, "Collapse customer");
    assert!(!node(&h, "element street, type xs:string"), "closed");

    click(&mut h, "element item, type xs:string, 1 to unbounded");
    assert_eq!(selected(&h), "item", "the declaration is selected in the schema");
    assert!(h.query_by_label("Go to declaration").is_some(), "and said under the diagram");

    // Another component from the picker, and back.
    click(&mut h, "Component shown: order");
    click(&mut h, "Customer");
    assert!(node(&h, "complex type Customer, expanded"));
    click(&mut h, "Back to the component shown before");
    assert!(node(&h, "element order, expanded"));
}

#[test]
fn a_document_shows_its_schema_and_follows_the_caret_and_stays_while_the_schema_is_read() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, document) = files(dir.path());
    let mut h = shell();
    open(&mut h, &document);
    show_diagram(&mut h);
    let at = DOCUMENT.find("Elm Street").expect("text");
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.editor_mut().place_caret(at, false);
    }
    wait_for(&mut h, 10, "the diagram to follow", |h| node(h, "element street, type xs:string"));
    h.run_steps(3);
    assert!(is_chosen(&h, "element street, type xs:string"), "selected");

    click(&mut h, "element street, type xs:string");
    assert_eq!(h.state().session.active_document().expect("shown").name(), "order.xsd", "the schema is opened");
    assert_eq!(selected(&h), "street");
    assert!(node(&h, "element order, expanded") && h.query_by_label("of order.xml").is_some(), "the diagram stays on the document's schema");
}

#[test]
fn the_keyboard_walks_the_tree() {
    let dir = tempfile::tempdir().expect("dir");
    let (schema, _) = files(dir.path());
    let mut h = shell();
    open(&mut h, &schema);
    show_diagram(&mut h);
    click(&mut h, "element order, expanded");
    for key in [egui::Key::ArrowRight, egui::Key::ArrowRight, egui::Key::ArrowDown] {
        h.key_press(key);
        h.run_steps(2);
    }
    assert!(is_chosen(&h, "element item, type xs:string, 1 to unbounded"));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(selected(&h), "item");
}

#[test]
fn the_diagram_and_the_documentation_are_written_to_the_chosen_files() {
    let dir = tempfile::tempdir().expect("dir");
    let (schema, _) = files(dir.path());
    let mut h = shell();
    open(&mut h, &schema);
    show_diagram(&mut h);
    let svg = dir.path().join("order.svg");
    h.state_mut().pick_override = Some(vec![svg.clone()]);
    click(&mut h, "Export SVG…");
    wait_for(&mut h, 30, "the picture", |_| svg.is_file());
    let text = std::fs::read_to_string(&svg).expect("read");
    assert!(text.starts_with("<svg") && text.contains(">customer</text>"), "{text}");
    let html = dir.path().join("docs.html");
    h.state_mut().pick_override = Some(vec![html.clone()]);
    assert!(h.state_mut().execute("xml.schema_documentation"));
    wait_for(&mut h, 30, "the documentation", |_| html.is_file());
    let text = std::fs::read_to_string(&html).expect("read");
    assert!(text.contains("id=\"element-order\"") && text.contains("Who buys."), "{text}");
}

#[test]
fn a_schema_of_a_few_global_elements_opens_with_all_of_them() {
    let dir = tempfile::tempdir().expect("dir");
    let schema = dir.path().join("two.xsd");
    let two =
        SCHEMA.replace("<xs:complexType name=\"Customer\">", "<xs:element name=\"note\" type=\"xs:string\"/>\n  <xs:complexType name=\"Customer\">");
    std::fs::write(&schema, two).expect("writes");
    let mut h = shell();
    open(&mut h, &schema);
    show_diagram(&mut h);
    assert!(node(&h, "element note, type xs:string"), "the other global element is drawn too");
    click(&mut h, "Component shown: All global elements");
    click(&mut h, "note");
    assert!(node(&h, "element note, type xs:string") && !node(&h, "element order, expanded"), "one alone");
    click(&mut h, "Component shown: note");
    click(&mut h, "All global elements");
    assert!(node(&h, "element order, expanded") && node(&h, "element note, type xs:string"));
}

#[test]
fn what_cannot_be_drawn_says_why() {
    let dir = tempfile::tempdir().expect("dir");
    let plain = dir.path().join("plain.xml");
    std::fs::write(&plain, "<library/>").expect("writes");
    let mut h = shell();
    open(&mut h, &plain);
    assert!(h.state_mut().execute("xml.schema_diagram"));
    wait_for(&mut h, 30, "the reason", |h| h.query_all_by_label_contains("names no XML Schema").next().is_some());
    assert!(h.query_by_label("Assign Schema…").is_some());
}
