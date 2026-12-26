//! Problems, the outline, F7 and Go to Line in the real shell: the analysis runs on a worker thread, so these tests wait for it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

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

/// Run frames until `done` holds, or fail after a few seconds.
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

#[test]
fn a_well_formed_document_says_so() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "ok.xml", "<a><b/></a>"));
    assert_eq!(h.state().problems(), Some((0, 0)));
    assert!(h.query_by_label("Well-formed").is_some(), "the status bar says so");
    assert!(h.query_by_label("No problems").is_some(), "and so does Messages");
}

#[test]
fn problems_are_listed_and_a_click_goes_to_them() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "bad.xml", "<a>\n  <b></c>\n</a>\n"));
    assert_eq!(h.state().problems(), Some((1, 0)));
    assert!(h.query_by_label("1 error").is_some());
    let row = h.get_by_label("The end tag </c> does not match the start tag <b>. (Ln 2, Col 6)");
    // A pointer delivers the press and the release in frames of their own (egui drops the focus at a press that is not on the focused
    // widget; the click that follows is what hands the keyboard to the editor).
    let at = row.rect().center();
    h.hover_at(at);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    let doc = h.state().session.active_document().expect("shown");
    let sel = doc.editor().primary().sel;
    assert_eq!(&doc.editor().text()[sel.start()..sel.end()], "</c", "the problem is selected");
    assert!(h.get_by_label("XML editor").is_focused(), "and the editor has the keyboard");
}

#[test]
fn the_analysis_follows_the_typing() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<a></a>"));
    assert_eq!(h.state().problems(), Some((0, 0)));
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(3, 3);
    h.get_by_label("XML editor").focus();
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("<b>");
    wait(&mut h, "the unclosed element to be noticed", |app| app.problems() == Some((1, 0)));
    h.get_by_label("XML editor").type_text("</b>");
    wait(&mut h, "the problem to go away", |app| app.problems() == Some((0, 0)));
}

#[test]
fn the_outline_lists_elements_filters_and_jumps() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lib.xml", "<library>\n  <book id=\"b1\"/>\n  <magazine name=\"m\"/>\n  <book id=\"b2\"/>\n</library>\n"));
    for label in ["library", "book b1", "magazine m", "book b2"] {
        assert!(h.query_by_label(label).is_some(), "the outline lists {label}");
    }
    h.get_by_label("book b2").click();
    h.run_steps(3);
    let doc = h.state().session.active_document().expect("shown");
    let caret = doc.editor().primary().head();
    assert_eq!(&doc.editor().text()[caret..caret + 4], "book");
    assert_eq!(doc.editor().buffer().line_of(caret), 3);
    // The filter keeps what matches.
    h.get_by_label("Filter elements").focus();
    h.run_steps(2);
    h.get_by_label("Filter elements").type_text("maga");
    h.run_steps(3);
    assert!(h.query_by_label("magazine m").is_some() && h.query_by_label("book b1").is_none());
}

const LIBRARY: &str = "<library>\n  <book id=\"b1\">\n    <title>One</title>\n    <year>2019</year>\n  </book>\n  <book id=\"b2\">\n    \
                       <title>Two</title>\n  </book>\n</library>\n";

/// The labels of the Outline's rows at the last frame.
fn rows(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    h.state().outline_rows().into_iter().map(|r| r.label).collect()
}

#[test]
fn an_outline_row_collapses_by_its_chevron_and_the_rows_after_it_still_work() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lib.xml", LIBRARY));
    assert_eq!(rows(&h), ["library", "book b1", "title", "year", "book b2", "title"]);
    h.get_by_label("Collapse book b1").click();
    h.run_steps(3);
    assert_eq!(rows(&h), ["library", "book b1", "book b2", "title"], "the first book's title and year are gone");
    assert!(h.state().outline_rows().iter().any(|r| r.label == "book b1" && r.collapsed));
    assert_eq!(h.query_all_by_label("title").count(), 1, "one title row is left");
    h.get_by_label("book b2").click();
    h.run_steps(3);
    let doc = h.state().session.active_document().expect("shown");
    assert_eq!(doc.editor().buffer().line_of(doc.editor().primary().head()), 5, "the second book is gone to");
    // And it opens again.
    h.get_by_label("Expand book b1").click();
    h.run_steps(3);
    assert_eq!(rows(&h).len(), 6);
    // Collapse All, then the caret moved into a hidden element (by the editor, not the outline) opens what hides it.
    h.get_by_label("Collapse All").click();
    h.run_steps(3);
    assert_eq!(rows(&h), ["library"]);
    let year = LIBRARY.find("2019").expect("year");
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(year, year);
    h.run_steps(3);
    assert_eq!(rows(&h), ["library", "book b1", "title", "year", "book b2"], "the caret's element is shown, the second book stays closed");
    h.get_by_label("Expand All").click();
    h.run_steps(3);
    assert_eq!(rows(&h).len(), 6);
}

#[test]
fn the_outline_is_worked_with_the_arrow_keys() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lib.xml", LIBRARY));
    h.get_by_label("book b1").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowLeft);
    h.run_steps(3);
    assert_eq!(rows(&h), ["library", "book b1", "book b2", "title"], "Left closes");
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert!(h.get_by_label("book b2").is_focused(), "Down goes to the next row");
    h.key_press(Key::ArrowLeft);
    h.run_steps(3);
    assert_eq!(rows(&h), ["library", "book b1", "book b2"]);
    h.key_press(Key::ArrowLeft);
    h.run_steps(3);
    assert!(h.get_by_label("library").is_focused(), "Left on a closed row goes to its parent");
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    assert!(h.get_by_label("book b1").is_focused(), "Right on an open row goes to its first child");
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    assert_eq!(rows(&h).len(), 5, "Right opens");
    h.key_press(Key::Enter);
    h.run_steps(4);
    let doc = h.state().session.active_document().expect("shown");
    let head = doc.editor().primary().head();
    assert_eq!(doc.editor().buffer().line_of(head), 1, "Enter goes to the element: {:?}", &doc.editor().text()[head.saturating_sub(10)..head + 10]);
    assert!(h.get_by_label("XML editor").is_focused(), "and gives the editor the keyboard");
}

#[test]
fn the_outline_s_context_menu_selects_the_element() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lib.xml", LIBRARY));
    h.get_by_label("book b2").click_secondary();
    h.run_steps(3);
    h.get_by_label("Select Element").click();
    h.run_steps(4);
    let doc = h.state().session.active_document().expect("shown");
    let sel = doc.editor().primary().sel;
    assert_eq!(&doc.editor().text()[sel.start()..sel.end()], "<book id=\"b2\">\n    <title>Two</title>\n  </book>");
}

#[test]
fn a_problem_inside_a_collapsed_element_marks_its_row() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // An unknown entity in the first book's year: an error inside it.
    open(&mut h, &file(dir.path(), "bad.xml", &LIBRARY.replace("2019", "20&x;19")));
    assert_eq!(h.state().problems().map(|(errors, _)| errors > 0), Some(true));
    let marker = |h: &Harness<'static, XmlCraftApp>, label: &str| h.state().outline_rows().into_iter().find(|r| r.label == label).map(|r| r.marker);
    assert_eq!(marker(&h, "year"), Some(Some("error")));
    assert_eq!(marker(&h, "book b1"), Some(None), "an open element does not repeat its rows' dots");
    h.get_by_label("Collapse book b1").click();
    h.run_steps(3);
    assert_eq!(marker(&h, "book b1"), Some(Some("error")), "collapsed, it carries the dot of what it hides");
    assert_eq!(marker(&h, "book b2"), Some(None));
}

#[test]
fn f7_checks_now_and_opens_messages() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "bad.xml", "<a><b></a>"));
    assert!(h.state_mut().execute("view.messages"), "close Messages");
    h.run_steps(2);
    h.key_press(Key::F7);
    h.run_steps(3);
    assert!(h.state().panel_visible(Panel::Problems), "F7 shows the messages");
    assert!(h.query_by_label("bad.xml: 1 error").is_some());
}

#[test]
fn go_to_line_moves_the_caret() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lines.xml", "<a>\n  <b>\n    <c/>\n  </b>\n</a>\n"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    h.run_steps(3);
    assert!(h.query_by_label("Go to Line").is_some());
    h.get_by_label("Line or line:column").type_text("3:5");
    h.run_steps(2);
    h.get_by_label("Go").click();
    h.run_steps(3);
    let doc = h.state().session.active_document().expect("shown");
    let pos = doc.editor().buffer().position(doc.editor().primary().head());
    assert_eq!((pos.line + 1, pos.col + 1), (3, 5));
    // Not a number: the dialog closes and the status says so.
    h.state_mut().execute("edit.go_to_line");
    h.run_steps(3);
    h.get_by_label("Line or line:column").type_text("abc");
    h.run_steps(2);
    h.get_by_label("Go").click();
    h.run_steps(3);
    assert!(h.query_by_label("'abc' is not a line number").is_some());
}

#[test]
fn a_reloaded_file_gets_the_outline_and_problems_of_its_new_text() {
    let dir = tempfile::tempdir().expect("dir");
    let path = file(dir.path(), "a.xml", "<a><b/></a>");
    let mut h = shell();
    open(&mut h, &path);
    assert!(h.query_by_label("b").is_some() && h.query_by_label("c").is_none());
    // Some history first, so that the text's version is well past what a freshly read one starts at (and the document is clean again).
    h.get_by_label("XML editor").type_text("x");
    h.run_steps(2);
    h.state_mut().execute("edit.undo");
    h.run_steps(2);
    assert!(!h.state().tabs()[0].dirty);
    std::fs::write(&path, "<c><d></c>").expect("writes");
    h.state_mut().check_disk_changes(); // the document has no edits: it is reloaded
    wait(&mut h, "the outline of the new text", |app| app.problems() == Some((1, 0)));
    assert!(h.query_by_label("c").is_some() && h.query_by_label("d").is_some(), "the new elements");
    assert!(h.query_by_label("b").is_none(), "and not the old one");
}

#[test]
fn go_to_line_leaves_a_question_that_is_being_asked_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<a/>"));
    assert!(!h.state_mut().open_path(&dir.path().join("missing.xml")));
    h.run_steps(3);
    assert!(h.query_by_label("Couldn't open the file").is_some());
    h.state_mut().execute("edit.go_to_line");
    h.run_steps(3);
    assert!(h.query_by_label("Couldn't open the file").is_some(), "the question is still there");
    assert!(h.query_by_label("Go to Line").is_none(), "and Go to Line did not replace it");
}

#[test]
fn tab_leaves_the_go_to_line_field_for_its_buttons() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<a>\n</a>\n"));
    h.state_mut().execute("edit.go_to_line");
    h.run_steps(3);
    assert!(h.get_by_label("Line or line:column").is_focused(), "the field has the keyboard when the dialog opens");
    h.key_press(Key::Tab);
    h.run_steps(4);
    assert!(!h.get_by_label("Line or line:column").is_focused(), "Tab moved on, and the field did not take the keyboard back");
}

#[test]
fn a_quit_waiting_for_go_to_line_goes_on_when_it_is_answered() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<a/>"));
    h.get_by_label("XML editor").focus();
    h.get_by_label("XML editor").type_text("x");
    h.run_steps(2);
    h.state_mut().execute("edit.go_to_line");
    h.run_steps(3);
    h.state_mut().execute("file.quit");
    h.run_steps(2);
    h.get_by_label("Line or line:column").type_text("1");
    h.run_steps(2);
    h.get_by_label("Go").click();
    h.run_steps(3);
    assert!(h.query_by_label("Save changes to a.xml?").is_some(), "the quit was not forgotten");
}

#[test]
fn f7_reports_the_text_as_it_is_now_without_waiting_on_the_window() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<a>"));
    assert_eq!(h.state().problems(), Some((1, 0)));
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(3, 3);
    h.get_by_label("XML editor").focus();
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("</a>");
    h.key_press(Key::F7);
    wait(&mut h, "the check of the new text", |app| app.status == "a.xml is well-formed");
    assert!(h.state().panel_visible(Panel::Problems));
}

#[test]
fn underlines_and_problems_stay_on_their_text_before_it_is_read_again() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "bad.xml", "<a>\n  <b></c>\n</a>\n"));
    let underlined = |app: &XmlCraftApp| {
        let text = app.session.active_document().expect("shown").editor().text();
        app.underlined().iter().filter_map(|(range, _)| text.get(range.clone()).map(str::to_owned)).collect::<Vec<_>>()
    };
    assert_eq!(underlined(h.state()), ["</c"]);
    // No frame runs between the edit and what is asked, so the analysis is still the one of the old text.
    let editor = h.state_mut().session.active_document_mut().expect("shown").editor_mut();
    editor.place_caret(0, false);
    editor.paste("<!-- é -->\n\n");
    assert_eq!(underlined(h.state()), ["</c"]);
    assert!(h.state_mut().execute("xml.next_problem"));
    let editor = h.state().session.active_document().expect("shown").editor();
    let selected = editor.primary().sel;
    assert_eq!(editor.text().get(selected.start()..selected.end()), Some("</c"), "the jump goes where the problem is now");
}

#[test]
fn resting_on_a_name_says_what_the_dtd_declares() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "tip.xml", "<!DOCTYPE a [<!ELEMENT a (b+)><!ELEMENT b EMPTY>]>\n<a><b/></a>\n"));
    let geometry = h.state().editor_geometry().expect("the editor was drawn");
    // Line 2: the pointer goes to the name of the root element.
    let at = egui::pos2(geometry.text_x + geometry.column_width * 1.5, geometry.origin.y + geometry.row_height * 1.5);
    h.hover_at(at);
    let started = std::time::Instant::now();
    while h.query_by_label_contains("content: (b+)").is_none() {
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "waiting for the tip");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
