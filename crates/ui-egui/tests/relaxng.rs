//! RELAX NG in the real shell: F8 lists what a document's schema expects, Assign Schema writes the `xml-model` instruction, and a
//! schema in the compact syntax is checked as a schema. The schemas are written for these tests.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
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
        assert!(started.elapsed() < Duration::from_secs(20), "waiting for {what}: {}", h.state().status);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait(h, "the first analysis", |app| app.problems().is_some());
}

/// Press F8 and wait for the validation.
fn validate(h: &mut Harness<'static, XmlCraftApp>) {
    assert!(h.state_mut().execute("xml.validate"));
    wait(h, "the validation", |app| app.validity().is_some() && !app.status.starts_with("Validating"));
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().map(|d| d.editor().text()).unwrap_or_default()
}

const SCHEMA: &str = "start = element list { item+ }\nitem = element item { attribute n { xsd:positiveInteger }, text }\n";

#[test]
fn a_schema_is_assigned_and_f8_says_what_it_expects() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "list.rnc", SCHEMA);
    let mut h = shell();
    open(&mut h, &file(dir.path(), "list.xml", "<list>\n  <item n=\"0\">a</item>\n</list>\n"));
    assert!(h.state_mut().execute("xml.assign_schema"));
    h.run_steps(3);
    h.get_by_label("The location of the schema or the DTD").focus();
    h.run_steps(1);
    h.get_by_label("The location of the schema or the DTD").type_text("list.rnc");
    h.run_steps(2);
    h.get_by_label("Assign").click();
    h.run_steps(3);
    assert_eq!(text(&h), "<?xml-model href=\"list.rnc\" type=\"application/relax-ng-compact-syntax\"?>\n<list>\n  <item n=\"0\">a</item>\n</list>\n");
    wait(&mut h, "the analysis of the new text", |app| app.problems().is_some());
    validate(&mut h);
    assert_eq!(h.state().validity(), Some((1, 0)), "{}", h.state().status);
    let found = h.state().problem_messages_at(text(&h).find("n=\"0\"").expect("the attribute") + 1);
    assert!(found.iter().any(|m| m.starts_with("the value '0' of the attribute 'n' is not valid; expected a positive whole number")), "{found:?}");
    assert!(h.query_by_label_contains("RELAX NG · list.rnc").is_some(), "the chip names the schema");
}

#[test]
fn a_compact_schema_is_checked_as_a_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let schema = "start = element a { b }\n";
    open(&mut h, &file(dir.path(), "wrong.rnc", schema));
    assert_eq!(h.state().problems(), Some((0, 0)), "the text is fine as text");
    validate(&mut h);
    assert_eq!(h.state().validity(), Some((1, 0)));
    assert_eq!(h.state().problem_messages_at(schema.find('b').expect("b")), ["there is no definition of 'b'"]);
}

#[test]
fn what_is_wrong_with_the_text_of_a_compact_schema_is_listed_while_it_is_typed() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "typo.rnc", "element a { text \n"));
    wait(&mut h, "the problem", |app| app.problems() == Some((1, 0)));
    assert!(h.query_by_label_contains("expected '}', not the end of the schema").is_some() || !h.state().problem_messages_at(17).is_empty());
}

#[test]
fn a_schema_in_the_xml_syntax_is_checked_as_a_schema_by_f8() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let good = "<element name=\"a\" xmlns=\"http://relaxng.org/ns/structure/1.0\">\n  <empty/>\n</element>\n";
    open(&mut h, &file(dir.path(), "good.rng", good));
    validate(&mut h);
    assert_eq!(h.state().validity(), Some((0, 0)), "it has a grammar (RELAX NG itself): no DTD is not said; {}", h.state().status);
    let bad = good.replace("<empty/>", "<ref name=\"b\"/>");
    open(&mut h, &file(dir.path(), "bad.rng", &bad));
    validate(&mut h);
    assert_eq!(h.state().validity(), Some((1, 0)), "{}", h.state().status);
}
