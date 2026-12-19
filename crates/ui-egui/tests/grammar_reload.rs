//! A DTD, a schema document or a catalog that changes, on disk or in another tab, is read again: validation, Entry Helpers and
//! completion answer from what it says now.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_text::Edit;
use xmlcraft_ui_egui::XmlCraftApp;

type Shell = Harness<'static, XmlCraftApp>;

fn shell() -> Shell {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(0.02).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h.state_mut().set_validate_delay(Duration::ZERO);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn wait(h: &mut Shell, what: &str, done: impl Fn(&Shell) -> bool) {
    let started = Instant::now();
    while !done(h) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

/// Let the workers answer what they were asked, when nothing is expected to change.
fn settle(h: &mut Shell) {
    for _ in 0..40 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The element `name` is offered by Entry Helpers (and `other` is not).
fn offers(h: &Shell, name: &str, other: &str) -> bool {
    h.query_by_label(name).is_some() && h.query_by_label(other).is_none()
}

/// The document has `errors` validity errors.
fn invalid(h: &Shell, errors: usize) -> bool {
    h.state().validity().is_some_and(|(found, _)| found == errors)
}

/// Open `marked` as `name` with the caret at its `¦`.
fn open_at(h: &mut Shell, dir: &Path, name: &str, marked: &str) {
    let caret = marked.find('¦').expect("a marker");
    let path = file(dir, name, &marked.replacen('¦', "", 1));
    assert!(h.state_mut().open_path(&path));
    wait(h, "the grammar", |h| h.state().has_grammar());
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(6);
}

fn dtd(child: &str) -> String {
    format!("<!ELEMENT r ({child}?)><!ELEMENT {child} EMPTY>")
}

const DOC: &str = "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r>¦</r>";
const WITH_A: &str = "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r>¦<a_el/></r>";

fn schema_main() -> &'static str {
    "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:include schemaLocation=\"part.xsd\"/>\
     <xs:element name=\"r\" type=\"R\"/></xs:schema>"
}

fn schema_part(child: &str) -> String {
    format!(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"R\"><xs:sequence>\
         <xs:element name=\"{child}\" minOccurs=\"0\"/></xs:sequence></xs:complexType></xs:schema>"
    )
}

const BY_SCHEMA: &str = "<r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"main.xsd\">¦<a_el/></r>";

#[test]
fn a_dtd_written_on_disk_is_read_again_when_the_window_gets_the_focus_back() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "r.dtd", &dtd("a_el"));
    let mut h = shell();
    open_at(&mut h, dir.path(), "doc.xml", WITH_A);
    wait(&mut h, "a valid document", |h| invalid(h, 0));
    open_at(&mut h, dir.path(), "empty.xml", DOC);
    wait(&mut h, "a to be offered", |h| offers(h, "a_el", "b_element"));

    file(dir.path(), "r.dtd", &dtd("b_element"));
    h.state_mut().check_disk_changes();
    wait(&mut h, "b to be offered", |h| offers(h, "b_element", "a_el"));
    // The other document, when it is shown again: validated anew and helped from the new DTD.
    assert!(h.state_mut().open_path(&dir.path().join("doc.xml")));
    wait(&mut h, "the old child to be invalid", |h| h.state().validity().is_some_and(|(errors, _)| errors > 0));
}

#[test]
fn an_included_schema_written_on_disk_is_read_again_and_what_is_shown_is_validated_anew() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "main.xsd", schema_main());
    file(dir.path(), "part.xsd", &schema_part("a_el"));
    let mut h = shell();
    open_at(&mut h, dir.path(), "doc.xml", BY_SCHEMA);
    wait(&mut h, "a valid document", |h| invalid(h, 0));
    file(dir.path(), "part.xsd", &schema_part("b_element"));
    h.state_mut().check_disk_changes();
    wait(&mut h, "the old child to be invalid", |h| h.state().validity().is_some_and(|(errors, _)| errors > 0));
    wait(&mut h, "b to be offered", |h| h.query_by_label("b_element").is_some());
}

#[test]
fn files_that_did_not_change_are_not_read_again() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "main.xsd", schema_main());
    file(dir.path(), "part.xsd", &schema_part("a_el"));
    let mut h = shell();
    open_at(&mut h, dir.path(), "doc.xml", BY_SCHEMA);
    wait(&mut h, "a valid document", |h| invalid(h, 0));
    let (schemas, validations) = (h.state().schema_requests(), h.state().validations_requested());
    h.state_mut().check_disk_changes();
    settle(&mut h);
    assert_eq!((h.state().schema_requests(), h.state().validations_requested()), (schemas, validations), "nothing changed");
    // Typing asks for a validation of the new text, not for the schema.
    let editor = h.state_mut().session.active_document_mut().expect("shown").editor_mut();
    let end = editor.buffer().len();
    assert!(editor.apply_edits(&[Edit::insert(end, "\n".to_owned())]));
    settle(&mut h);
    assert_eq!(h.state().schema_requests(), schemas, "typing reads no schema again");
}

#[test]
fn a_validation_that_reads_a_newer_file_brings_the_helpers_up_to_date() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "r.dtd", &dtd("a_el"));
    let mut h = shell();
    open_at(&mut h, dir.path(), "doc.xml", DOC);
    wait(&mut h, "a to be offered", |h| offers(h, "a_el", "b_element"));
    // No focus change: F8 reads the file.
    file(dir.path(), "r.dtd", &dtd("b_element"));
    h.key_press(egui::Key::F8);
    wait(&mut h, "b to be offered", |h| offers(h, "b_element", "a_el"));
}

#[test]
fn a_dtd_edited_in_another_tab_is_used_as_it_is_there_until_the_tab_is_closed() {
    let dir = tempfile::tempdir().expect("dir");
    let grammar = file(dir.path(), "r.dtd", &dtd("a_el"));
    let mut h = shell();
    open_at(&mut h, dir.path(), "doc.xml", DOC);
    wait(&mut h, "a to be offered", |h| offers(h, "a_el", "b_element"));
    let document = h.state().session.active_document().expect("shown").path().expect("saved").to_path_buf();

    // The DTD in a tab of its own, edited and not saved.
    assert!(h.state_mut().open_path(&grammar));
    h.run_steps(3);
    let editor = h.state_mut().session.active_document_mut().expect("shown").editor_mut();
    let all = editor.buffer().len();
    assert!(editor.apply_edits(&[Edit::replace(0..all, dtd("b_element"))]));
    assert!(h.state_mut().open_path(&document));
    wait(&mut h, "what the tab says", |h| offers(h, "b_element", "a_el"));

    // Closed without saving: what the file says.
    let index = h.state().session.documents().iter().position(|d| d.path().is_some_and(|p| p.ends_with("r.dtd"))).expect("its tab");
    h.state_mut().session.close(index);
    assert!(h.state_mut().open_path(&document));
    wait(&mut h, "what the file says", |h| offers(h, "a_el", "b_element"));
}

#[test]
fn a_catalog_written_on_disk_is_read_again() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "a.dtd", &dtd("a_el"));
    file(dir.path(), "b.dtd", &dtd("b_element"));
    let catalog =
        |to: &str| format!("<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\"><system systemId=\"r.dtd\" uri=\"{to}\"/></catalog>");
    let path = file(dir.path(), "catalog.xml", &catalog("a.dtd"));
    let mut h = shell();
    h.state_mut().add_user_catalog(&path.to_string_lossy());
    open_at(&mut h, dir.path(), "doc.xml", DOC);
    wait(&mut h, "a to be offered", |h| offers(h, "a_el", "b_element"));
    file(dir.path(), "catalog.xml", &catalog("b.dtd"));
    h.state_mut().check_disk_changes();
    wait(&mut h, "b to be offered", |h| offers(h, "b_element", "a_el"));
}

#[test]
fn a_module_written_on_disk_is_read_again_when_the_dtd_file_itself_is_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "part.mod", "<!ENTITY % inline \"(#PCDATA)\">");
    let driver = "<!ENTITY % part SYSTEM \"part.mod\">\n%part;\n<!ELEMENT p %inline;>\n";
    let mut h = shell();
    assert!(h.state_mut().open_path(&file(dir.path(), "driver.dtd", driver)));
    wait(&mut h, "the first analysis", |h| h.state().problems().is_some());
    assert!(h.state_mut().execute("xml.validate"));
    wait(&mut h, "a valid DTD", |h| invalid(h, 0));
    let asked = h.state().validations_requested();
    settle(&mut h);
    h.state_mut().check_disk_changes();
    settle(&mut h);
    assert_eq!(h.state().validations_requested(), asked, "nothing changed");

    // The module now declares the element too, which makes it declared twice.
    file(dir.path(), "part.mod", "<!ENTITY % inline \"(#PCDATA)\">\n<!ELEMENT p EMPTY>");
    h.state_mut().check_disk_changes();
    wait(&mut h, "the DTD to be checked again", |h| h.state().validity().is_some_and(|(errors, _)| errors > 0));
}
