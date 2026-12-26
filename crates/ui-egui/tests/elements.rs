//! The element the caret is in: rename (both tags), wrap, unwrap, select and copy its path, in the real shell.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

/// Open `text` and wait until it has been read, so that the commands know its elements.
fn open(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, text: &str) {
    assert!(h.state_mut().open_path(&file(dir, "doc.xml", text)));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

fn selection(h: &Harness<'static, XmlCraftApp>) -> (usize, usize) {
    let s = h.state().session.active_document().expect("shown").editor().primary();
    (s.start(), s.end())
}

fn put_caret(h: &mut Harness<'static, XmlCraftApp>, offset: usize) {
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().place_caret(offset, false);
    h.run_steps(2);
}

const DOC: &str = "<a><b>x</b><c/></a>";

#[test]
fn rename_element_renames_both_tags_in_one_undoable_step() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6); // inside <b>
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    h.get_by_label("The new name of the element").type_text("item");
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(text(&h), "<a><item>x</item><c/></a>");
    assert!(h.state_mut().execute("edit.undo"));
    assert_eq!(text(&h), DOC, "one step undoes both tags");
}

#[test]
fn rename_element_refuses_a_name_that_is_not_one_and_leaves_the_text() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    h.get_by_label("The new name of the element").type_text("1 bad");
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(text(&h), DOC);
    assert!(h.query_by_label_contains("not an element name").is_some(), "the reason is shown in the dialog");
}

#[test]
fn wrap_in_tag_wraps_the_selection_and_links_the_names() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(6, 7); // the x
    assert!(h.state_mut().execute("xml.wrap_in_tag"));
    h.run_steps(2);
    assert_eq!(text(&h), "<a><b><element>x</element></b><c/></a>");
    assert_eq!(selection(&h), (7, 14), "the new name is selected");
    // After a frame has been drawn the link is still there: typing the name renames both tags.
    h.run_steps(3);
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().type_input("item");
    assert_eq!(text(&h), "<a><b><item>x</item></b><c/></a>");
    assert!(h.state_mut().execute("edit.undo"));
    assert!(h.state_mut().execute("edit.undo"));
    assert_eq!(text(&h), DOC);
}

#[test]
fn unwrap_element_keeps_what_is_inside() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6);
    assert!(h.state_mut().execute("xml.unwrap_element"));
    h.run_steps(2);
    assert_eq!(text(&h), "<a>x<c/></a>");
}

#[test]
fn select_element_selects_it_and_again_the_one_around_it() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6);
    assert!(h.state_mut().execute("xml.select_element"));
    h.run_steps(2);
    assert_eq!(selection(&h), (3, 11), "<b>x</b>");
    assert!(h.state_mut().execute("xml.select_element"));
    h.run_steps(2);
    assert_eq!(selection(&h), (0, DOC.len()), "then <a>…</a>");
}

#[test]
fn copy_xpath_says_which_path_was_copied() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6);
    assert!(h.state_mut().execute("xml.copy_xpath"));
    h.run_steps(2);
    assert!(h.state().status.contains("/a/b"), "{}", h.state().status);
}

#[test]
fn the_commands_say_so_when_the_caret_is_in_no_element() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), "<?xml version=\"1.0\"?>\n<a/>\n");
    put_caret(&mut h, 2); // inside the declaration
    assert!(h.state_mut().execute("xml.unwrap_element"));
    h.run_steps(2);
    assert_eq!(text(&h), "<?xml version=\"1.0\"?>\n<a/>\n");
    assert!(h.state().status.contains("not in an element"), "{}", h.state().status);
}

#[test]
fn rename_element_does_not_replace_a_question_that_is_being_asked() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), DOC);
    put_caret(&mut h, 6);
    assert!(h.state_mut().execute("edit.go_to_line"));
    h.run_steps(3);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    assert!(h.query_by_label("The new name of the element").is_none(), "the question that was asked is still the one on the screen");
}

#[test]
fn in_a_dtd_file_rename_and_select_all_follow_the_name_and_not_the_word() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let dtd = "<!-- note -->\n<!ELEMENT note (#PCDATA)>\n<!ELEMENT pad (note*)>\n";
    assert!(h.state_mut().open_path(&file(dir.path(), "pad.dtd", dtd)));
    h.run_steps(6);
    let at = dtd.find("ELEMENT note").expect("there") + 8;
    put_caret(&mut h, at);
    assert!(h.state_mut().execute("edit.select_all_occurrences"));
    h.run_steps(2);
    assert_eq!(h.state().session.active_document().expect("shown").editor().carets().len(), 2, "not the word of the comment");
    put_caret(&mut h, at);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    h.get_by_label("The new name").type_text("memo");
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(text(&h), "<!-- note -->\n<!ELEMENT memo (#PCDATA)>\n<!ELEMENT pad (memo*)>\n");
}

const XS: &str = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";

#[test]
fn in_a_schema_rename_changes_every_file_that_writes_the_name_and_saves_none() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let main = format!("<xs:schema {XS}>\n  <xs:include schemaLocation=\"types.xsd\"/>\n  <xs:element name=\"a\" type=\"Code\"/>\n</xs:schema>\n");
    let types = format!("<xs:schema {XS}>\n  <xs:simpleType name=\"Code\"><xs:restriction base=\"xs:string\"/></xs:simpleType>\n</xs:schema>\n");
    let other = file(dir.path(), "types.xsd", &types);
    assert!(h.state_mut().open_path(&file(dir.path(), "main.xsd", &main)));
    h.run_steps(6);
    put_caret(&mut h, main.find("type=\"Code\"").expect("there") + 8);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    assert!(h.query_by_label_contains("2 places in 2 files").is_some(), "the question says what changes");
    assert!(h.query_by_label_contains("Files: main.xsd, types.xsd").is_some());
    h.get_by_label("The new name").type_text("Sku");
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(4);
    assert_eq!(text(&h), main.replace("\"Code\"", "\"Sku\""), "the document it was asked on stays in front");
    let changed = h.state().session.documents().iter().find(|d| d.name() == "types.xsd").expect("opened");
    assert_eq!(changed.editor().text(), types.replace("\"Code\"", "\"Sku\""));
    assert!(changed.is_dirty());
    assert_eq!(std::fs::read_to_string(&other).expect("reads"), types, "nothing is written");
}

#[test]
fn in_a_schema_a_taken_name_is_refused_and_a_built_in_one_cannot_be_renamed() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let xsd = format!(
        "<xs:schema {XS}>\n  <xs:complexType name=\"A\"/>\n  <xs:complexType name=\"B\"/>\n  <xs:element name=\"e\" type=\"xs:string\"/>\n</xs:schema>\n"
    );
    assert!(h.state_mut().open_path(&file(dir.path(), "two.xsd", &xsd)));
    h.run_steps(6);
    put_caret(&mut h, xsd.find("xs:string").expect("there") + 4);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    assert!(h.query_by_label("The new name").is_none(), "there is nothing to ask");
    // On the tag of a declaration, what it declares.
    put_caret(&mut h, xsd.find("<xs:complexType name=\"A\"").expect("there") + 5);
    assert!(h.state_mut().execute("xml.rename_element"));
    h.run_steps(3);
    assert!(h.query_by_label("Rename Type").is_some());
    h.get_by_label("The new name").type_text("B");
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("already").is_some(), "and the question stays up");
    assert_eq!(text(&h), xsd);
}
