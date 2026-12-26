//! The status bar's encoding, line ending and indentation menus, in the real shell.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell_with(text: &[u8]) -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h.state_mut().session.open(Some("/x/s.xml".into()), text, None).expect("opens");
    h.run_steps(4);
    h
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("a document").editor().text()
}

#[test]
fn the_line_ending_menu_converts_the_file_in_one_undoable_step() {
    let mut h = shell_with(b"<a>\n  <b/>\n</a>");
    h.get_by_label("LF").click();
    h.run_steps(3);
    h.get_by_label("Convert to CRLF").click();
    h.run_steps(3);
    assert_eq!(text(&h), "<a>\r\n  <b/>\r\n</a>");
    assert!(h.query_by_label("CRLF").is_some(), "the status bar says so");
    assert!(h.state().status.contains("Converted 2 line breaks to CRLF"), "{}", h.state().status);
    assert!(h.state_mut().execute("edit.undo"));
    assert_eq!(text(&h), "<a>\n  <b/>\n</a>");
}

#[test]
fn the_indentation_menu_changes_how_new_lines_are_indented_and_not_the_text() {
    let mut h = shell_with(b"<a>\n  <b/>\n</a>");
    let before = text(&h);
    h.get_by_label("Spaces: 2").click();
    h.run_steps(3);
    h.get_by_label("Tabs").click();
    h.run_steps(3);
    assert_eq!(text(&h), before, "the text is as it was");
    let settings = h.state().session.active_document().expect("a document").editor().settings().clone();
    assert!(settings.use_tabs);
    assert!(h.query_by_label("Tabs").is_some());
}

#[test]
fn the_encoding_menu_changes_how_the_file_is_written() {
    let mut h = shell_with(b"<a/>");
    h.get_by_label("UTF-8").click();
    h.run_steps(3);
    h.get_by_label("UTF-8 BOM").click();
    h.run_steps(3);
    let doc = h.state().session.active_document().expect("a document");
    assert!(doc.encoding().bom, "a byte-order mark is written");
    assert!(h.query_by_label("UTF-8 BOM").is_some());
    assert_eq!(text(&h), "<a/>", "the text is not touched by a mark");
}

/// Run frames until `done`, for what is worked out in the background.
fn until(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&Harness<'static, XmlCraftApp>) -> bool) {
    let started = std::time::Instant::now();
    while !done(h) {
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_status_bar_says_which_grammar_a_document_follows_and_how_it_stands() {
    let mut h = shell_with(b"<!DOCTYPE a [<!ELEMENT a (b)><!ELEMENT b EMPTY>]>\n<a/>");
    until(&mut h, "the validation", |h| h.query_by_label("Validity: 1 validity error").is_some());
    assert!(h.query_by_label("Schema: DTD \u{b7} declared in the document").is_some(), "the grammar is named");
    // A click on how it stands shows the problems; a second click leaves them shown.
    for _ in 0..2 {
        h.get_by_label("Validity: 1 validity error").click();
        h.run_steps(3);
        assert!(h.state().panel_visible(xmlcraft_ui_egui::Panel::Problems));
    }
    h.get_by_label("Schema: DTD \u{b7} declared in the document").click();
    h.run_steps(3);
    h.get_by_label("Assign Schema\u{2026}").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Assign Schema").is_some(), "the dialog is open");
}
