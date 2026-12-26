//! Catalogs in the real shell: Map to a File… writes the entry into a catalog that the validation then uses, and Preferences says what
//! each catalog maps or why it cannot be used.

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

fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&mut Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !done(h) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait(h, "the first analysis", |h| h.state().problems().is_some());
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().map(|d| d.editor().text()).unwrap_or_default()
}

fn type_into(h: &mut Harness<'static, XmlCraftApp>, field: &str, text: &str) {
    h.get_by_label(field).focus();
    h.run_steps(1);
    h.get_by_label(field).type_text(text);
    h.run_steps(2);
}

const TARGET: &str = "The file it leads to";

/// A document of the namespace `urn:o`, which says where no schema is, and the schema beside it under another name.
const DOCUMENT: &str =
    "<o:order xmlns:o=\"urn:o\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"urn:o nowhere.xsd\">x</o:order>\n";
const SCHEMA: &str =
    "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:o\"><xs:element name=\"order\" type=\"xs:int\"/></xs:schema>";
const CATALOG: &str = "<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\">\n</catalog>\n";

#[test]
fn a_namespace_is_mapped_to_a_file_and_the_document_is_then_checked_against_it() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "my orders.xsd", SCHEMA);
    let catalog = file(dir.path(), "catalog.xml", CATALOG);
    let mut h = shell();
    h.state_mut().add_user_catalog(catalog.to_str().expect("utf-8"));
    open(&mut h, &file(dir.path(), "order.xml", DOCUMENT));
    assert!(h.state_mut().execute("xml.map_schema"));
    h.run_steps(3);
    // The namespace the document names is filled in; only the file is to be said.
    type_into(&mut h, TARGET, "my orders.xsd");
    h.get_by_label("Add").click();
    h.run_steps(3);
    assert!(h.query_by_label("Map to a File").is_none(), "the form is gone: {}", h.state().status);
    assert!(h.state().status.contains("urn:o now leads to my orders.xsd"), "{}", h.state().status);
    assert_eq!(
        std::fs::read_to_string(&catalog).expect("reads"),
        CATALOG.replace("</catalog>", "  <uri name=\"urn:o\" uri=\"my%20orders.xsd\"/>\n</catalog>")
    );
    h.state_mut().execute("xml.validate");
    wait(&mut h, "the validation", |h| h.state().validity().is_some());
    assert_eq!(h.state().validity(), Some((1, 0)), "x is not an int, which only the mapped schema says");
}

#[test]
fn a_catalog_that_is_open_is_edited_in_its_tab_and_what_is_wrong_is_said_in_the_form() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "o.xsd", SCHEMA);
    let catalog = file(dir.path(), "catalog.xml", CATALOG);
    let mut h = shell();
    h.state_mut().add_user_catalog(catalog.to_str().expect("utf-8"));
    open(&mut h, &catalog);
    open(&mut h, &file(dir.path(), "order.xml", DOCUMENT));
    assert!(h.state_mut().execute("xml.map_schema"));
    h.run_steps(3);
    h.get_by_label("Add").click();
    h.run_steps(3);
    assert!(h.query_by_label("Choose the file it leads to.").is_some(), "the form stays and says what is missing");
    type_into(&mut h, TARGET, "missing.xsd");
    h.get_by_label("Add").click();
    h.run_steps(3);
    assert!(h.query_by_label("Map to a File").is_some(), "a file that is not there is not mapped");
    assert_eq!(std::fs::read_to_string(&catalog).expect("reads"), CATALOG);
    h.get_by_label(TARGET).focus();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    type_into(&mut h, TARGET, "o.xsd");
    h.get_by_label("Add").click();
    h.run_steps(5);
    // The tab had nothing unsaved: it was edited and saved, and can undo it.
    let written = CATALOG.replace("</catalog>", "  <uri name=\"urn:o\" uri=\"o.xsd\"/>\n</catalog>");
    assert_eq!(std::fs::read_to_string(&catalog).expect("reads"), written);
    open(&mut h, &catalog);
    assert_eq!(text(&h), written);
}

#[test]
fn without_a_catalog_of_ones_own_the_form_starts_with_a_new_one_beside_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "o.xsd", SCHEMA);
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xml", DOCUMENT));
    assert!(h.state_mut().execute("xml.map_schema"));
    h.run_steps(3);
    type_into(&mut h, TARGET, "o.xsd");
    h.get_by_label("Add").click();
    h.run_steps(3);
    let written = std::fs::read_to_string(dir.path().join("catalog.xml")).expect("the catalog is made");
    assert!(written.contains("<uri name=\"urn:o\" uri=\"o.xsd\"/>"), "{written}");

    // A `catalog.xml` that is something else is left alone: the catalog is then to be chosen.
    let other = tempfile::tempdir().expect("dir");
    file(other.path(), "o.xsd", SCHEMA);
    let products = file(other.path(), "catalog.xml", "<products/>");
    let mut h = shell();
    open(&mut h, &file(other.path(), "order.xml", DOCUMENT));
    assert!(h.state_mut().execute("xml.map_schema"));
    h.run_steps(3);
    type_into(&mut h, TARGET, "o.xsd");
    h.get_by_label("Add").click();
    h.run_steps(3);
    assert!(h.query_by_label("Choose the catalog, or make a new one.").is_some());
    assert_eq!(std::fs::read_to_string(&products).expect("reads"), "<products/>");
}

#[test]
fn preferences_say_how_much_a_catalog_maps_and_why_one_is_not_used() {
    let dir = tempfile::tempdir().expect("dir");
    let good = file(dir.path(), "good.xml", &CATALOG.replace("</catalog>", "<uri name=\"a\" uri=\"b\"/></catalog>"));
    let bad = file(dir.path(), "bad.xml", "<not-a-catalog/>");
    let mut h = shell();
    h.state_mut().add_user_catalog(good.to_str().expect("utf-8"));
    h.state_mut().add_user_catalog(bad.to_str().expect("utf-8"));
    assert!(h.state_mut().execute("app.preferences"));
    h.run_steps(4);
    h.get_by_label("Schemas").click();
    h.run_steps(3);
    assert!(h.query_by_label("1 entry").is_some());
    assert!(h.query_by_label_contains("Not used: the root element is not a `catalog`").is_some());
}
