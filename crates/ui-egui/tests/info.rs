//! The Info window in the real shell: it follows the caret through a document and its schema, says when there is nothing to say, and
//! leads to declarations and to the diagram.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Modifiers, PointerButton};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.state_mut().set_validate_delay(Duration::from_secs(3600));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    until(h, "the first analysis", |h| h.state().problems().is_some());
}

fn until(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !done(h) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}: {}", h.state().status);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

/// Whether something on screen is named `label` (the Outline and the Entry Helpers name elements too).
fn shows(h: &Harness<'static, XmlCraftApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn says(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    until(h, label, |h| shows(h, label));
}

/// Put the caret after the first `before` of the document shown.
fn caret_after(h: &mut Harness<'static, XmlCraftApp>, before: &str) {
    let doc = h.state_mut().session.active_document_mut().expect("shown");
    let at = doc.editor().text().find(before).expect("in the text") + before.len();
    doc.editor_mut().place_caret(at, false);
    h.run_steps(2);
}

fn click_on(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    let at = h.get_by_label(label).rect().center();
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

fn selected(h: &Harness<'static, XmlCraftApp>) -> (String, String) {
    let doc = h.state().session.active_document().expect("a document");
    let selection = doc.editor().primary();
    (doc.name().to_owned(), doc.editor().text()[selection.start()..selection.end()].to_owned())
}

const SCHEMA: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">
  <xs:element name=\"order\">
    <xs:complexType>
      <xs:sequence>
        <xs:element name=\"qty\" type=\"Qty\" default=\"1\">
          <xs:annotation><xs:documentation>How many are wanted.</xs:documentation></xs:annotation>
        </xs:element>
      </xs:sequence>
      <xs:attribute name=\"currency\">
        <xs:simpleType>
          <xs:restriction base=\"xs:string\"><xs:enumeration value=\"EUR\"/><xs:enumeration value=\"USD\"/></xs:restriction>
        </xs:simpleType>
      </xs:attribute>
    </xs:complexType>
  </xs:element>
  <xs:simpleType name=\"Qty\">
    <xs:restriction base=\"xs:int\">
      <xs:maxInclusive value=\"9\"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>
";

const ORDER: &str = "<?xml version=\"1.0\"?>
<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\" currency=\"EUR\">
  <qty>1</qty>
</order>
";

fn order(dir: &Path) -> Harness<'static, XmlCraftApp> {
    file(dir, "order.xsd", SCHEMA);
    let mut h = shell();
    open(&mut h, &file(dir, "order.xml", ORDER));
    caret_after(&mut h, "<qty>");
    assert!(h.state_mut().execute("view.tool.info"));
    assert!(h.state().panel_visible(Panel::Info));
    says(&mut h, "How many are wanted.");
    h
}

#[test]
fn it_says_what_the_element_at_the_caret_is_and_follows_it() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = order(dir.path());
    for label in ["qty", "element", "no namespace", "Go to the declaration of Qty", "Go to the declaration of maxInclusive", "from Qty", "9"] {
        assert!(shows(&h, label), "{label}");
    }
    // An attribute, with the values it may have.
    caret_after(&mut h, "curr");
    says(&mut h, "@currency");
    for label in ["attribute", "of <order>", "EUR", "USD", "optional"] {
        assert!(shows(&h, label), "{label}");
    }
    // Where there is nothing to say, it says why.
    caret_after(&mut h, "<?xml ");
    says(&mut h, "No element here");
}

#[test]
fn a_rule_leads_to_its_declaration_and_the_schema_is_described_too() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = order(dir.path());
    click_on(&mut h, "Go to the declaration of maxInclusive");
    assert_eq!(selected(&h), ("order.xsd".to_owned(), "<xs:maxInclusive value=\"9\"/>".to_owned()), "{}", h.state().status);
    // In the schema itself it describes the declaration at the caret: here the simple type.
    says(&mut h, "simple type");
    assert!(shows(&h, "Qty"));
    assert!(h.query_all_by_label_contains("(schema of order.xml)").next().is_some());
    caret_after(&mut h, "name=\"cur");
    says(&mut h, "@currency");
}

#[test]
fn the_diagram_opens_with_the_element_selected() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = order(dir.path());
    assert!(!h.state().panel_visible(Panel::Schema));
    click_on(&mut h, "Diagram");
    assert!(h.state().panel_visible(Panel::Schema));
    until(&mut h, "the diagram", |h| h.query_all_by_label_contains("element qty, type Qty").next().is_some());
}

#[test]
fn without_a_schema_it_says_so_and_offers_to_assign_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "plain.xml", "<a/>"));
    assert!(h.state_mut().execute("view.tool.info"));
    until(&mut h, "the reason", |h| h.query_all_by_label_contains("names no XML Schema").next().is_some());
    assert!(shows(&h, "Assign Schema…"));
}

#[test]
fn in_a_schema_file_it_gives_the_documentation_of_the_declaration_at_the_caret() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
               <xs:complexType name=\"Book\"><xs:annotation><xs:documentation>A bound volume.</xs:documentation></xs:annotation></xs:complexType>\
               </xs:schema>";
    open(&mut h, &file(dir.path(), "shelf.xsd", xsd));
    h.state_mut().execute("view.tool.info");
    caret_after(&mut h, "name=\"Bo");
    says(&mut h, "complex type");
    says(&mut h, "A bound volume.");
}
