//! From a validity problem to where its rule is declared, in the real shell: the button of a problem's row, the context menu, the
//! command and its keys.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Modifiers, PointerButton};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.state_mut().set_validate_delay(Duration::from_secs(3600));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&XmlCraftApp) -> bool) {
    let started = Instant::now();
    while !done(h.state()) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait(h, "the first analysis", |app| app.problems().is_some());
}

fn validate(h: &mut Harness<'static, XmlCraftApp>) {
    assert!(h.state_mut().execute("xml.validate"));
    wait(h, "the validation", |app| app.validity().is_some());
}

/// The name of the document shown and what is selected in it.
fn shown(h: &Harness<'static, XmlCraftApp>) -> (String, String) {
    let doc = h.state().session.active_document().expect("a document");
    let selection = doc.editor().primary();
    (doc.name().to_owned(), doc.editor().text()[selection.start()..selection.end()].to_owned())
}

fn click(h: &mut Harness<'static, XmlCraftApp>, at: egui::Pos2, button: PointerButton) {
    h.hover_at(at);
    h.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

const XS: &str = "http://www.w3.org/2001/XMLSchema";

fn schema() -> String {
    format!(
        "<xs:schema xmlns:xs=\"{XS}\">\n  <xs:element name=\"order\">\n    <xs:complexType>\n      <xs:sequence>\n        <xs:element name=\"qty\">\n          <xs:simpleType>\n            <xs:restriction base=\"xs:int\">\n              <xs:maxInclusive value=\"9\"/>\n            </xs:restriction>\n          </xs:simpleType>\n        </xs:element>\n      </xs:sequence>\n    </xs:complexType>\n  </xs:element>\n</xs:schema>\n"
    )
}

const ORDER: &str =
    "<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\">\n  <qty>10</qty>\n</order>\n";

fn invalid_order(dir: &Path) -> Harness<'static, XmlCraftApp> {
    file(dir, "order.xsd", &schema());
    let mut h = shell();
    open(&mut h, &file(dir, "order.xml", ORDER));
    validate(&mut h);
    assert_eq!(h.state().validity(), Some((1, 0)));
    h
}

#[test]
fn the_button_of_a_problem_opens_the_schema_at_the_facet() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = invalid_order(dir.path());
    let button = h.get_by_label_contains("Go to declaration (").rect().center();
    click(&mut h, button, PointerButton::Primary);
    assert_eq!(shown(&h), ("order.xsd".to_owned(), "<xs:maxInclusive value=\"9\"/>".to_owned()), "{}", h.state().status);
    assert_eq!(h.state().status, "Went to the declaration in order.xsd, line 8");
    // The caret was left on the problem.
    let order = h.state().session.documents().iter().find(|d| d.name() == "order.xml").expect("open");
    let selection = order.editor().primary();
    assert_eq!(&order.editor().text()[selection.start()..selection.end()], "qty");
}

#[test]
fn the_context_menu_of_a_problem_goes_there_too() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = invalid_order(dir.path());
    let row = h.get_by_label_contains("cvc-maxInclusive-valid").rect().left_center() + egui::vec2(60.0, 0.0);
    click(&mut h, row, PointerButton::Secondary);
    let item = h.get_by_label("Go to declaration").rect().center();
    click(&mut h, item, PointerButton::Primary);
    assert_eq!(shown(&h).0, "order.xsd", "{}", h.state().status);
}

#[test]
fn the_keys_go_from_the_problem_at_the_caret() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = invalid_order(dir.path());
    assert!(h.state_mut().execute("xml.next_problem"));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::F12);
    h.run_steps(3);
    assert_eq!(shown(&h), ("order.xsd".to_owned(), "<xs:maxInclusive value=\"9\"/>".to_owned()), "{}", h.state().status);
}

#[test]
fn a_schema_that_changed_since_the_validation_is_not_selected_blindly() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = invalid_order(dir.path());
    // The schema is changed on disk after the document was validated, and nothing has looked at it since. (A schema changed in a tab
    // makes the app validate the document again, and the link follows.)
    file(dir.path(), "order.xsd", &format!("<!-- a comment -->\n{}", schema()));
    assert!(h.state_mut().execute("xml.next_problem"));
    assert!(h.state_mut().execute("xml.go_to_declaration"));
    h.run_steps(3);
    assert_eq!(h.state().status, "The declaration has moved: validate again (F8)");
    assert_eq!(shown(&h), ("order.xsd".to_owned(), String::new()), "nothing is selected");
}

#[test]
fn a_declaration_of_the_internal_subset_is_in_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let text = "<!DOCTYPE a [<!ELEMENT a (b)><!ELEMENT b EMPTY>]>\n<a><b>x</b></a>\n";
    open(&mut h, &file(dir.path(), "internal.xml", text));
    validate(&mut h);
    assert!(h.state_mut().execute("xml.next_problem"));
    assert!(h.state_mut().execute("xml.go_to_declaration"));
    h.run_steps(2);
    assert_eq!(shown(&h), ("internal.xml".to_owned(), "<!ELEMENT b EMPTY>".to_owned()), "{}", h.state().status);
}

#[test]
fn without_a_validation_or_a_declaration_it_says_why() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "plain.xml", "<a/>"));
    assert!(h.state_mut().execute("xml.go_to_declaration"));
    assert!(h.state().status.starts_with("Validate the document first"), "{}", h.state().status);
    open(&mut h, &file(dir.path(), "none.xml", "<!DOCTYPE a [<!ELEMENT b EMPTY>]><a/>"));
    validate(&mut h);
    assert!(h.state_mut().execute("xml.go_to_declaration"));
    assert_eq!(h.state().status, "No declaration is known for a problem here");
    assert!(h.query_by_label_contains("Go to declaration (").is_none(), "no button either");
}
