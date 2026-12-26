//! Insert Snippet in the real shell: the list and its filter, filling in the fields with the keyboard, and the user's own file.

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

fn open(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, name: &str, marked: &str) -> PathBuf {
    let caret = marked.find('¦').expect("a marker");
    let path = dir.join(name);
    std::fs::write(&path, marked.replacen('¦', "", 1)).expect("writes");
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(3);
    path
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

fn type_text(h: &mut Harness<'static, XmlCraftApp>, typed: &str) {
    h.get_by_label("XML editor").type_text(typed);
    h.run_steps(4);
}

fn press(h: &mut Harness<'static, XmlCraftApp>, key: egui::Key) {
    h.key_press(key);
    h.run_steps(4);
}

#[test]
fn a_snippet_is_filtered_for_put_in_with_enter_and_filled_in_with_tab() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), "a.xml", "<list>\n  ¦\n</list>\n");
    assert!(h.state_mut().execute("edit.insert_snippet"));
    h.run_steps(3);
    assert!(h.query_by_label("Element").is_some() && h.query_by_label("CDATA section").is_some(), "the XML snippets");
    h.get_by_label("Filter snippets").type_text("elem");
    h.run_steps(3);
    assert!(h.query_by_label("CDATA section").is_none(), "the others are filtered out");
    press(&mut h, egui::Key::Enter);
    assert_eq!(text(&h), "<list>\n  <name></name>\n</list>\n");
    assert!(h.query_by_label("Filter snippets").is_none(), "the dialog closed");
    assert!(h.state().status.contains("Tab"), "{}", h.state().status);
    // The name is typed once and stands in both tags; Tab goes inside.
    type_text(&mut h, "item");
    assert_eq!(text(&h), "<list>\n  <item></item>\n</list>\n");
    press(&mut h, egui::Key::Tab);
    type_text(&mut h, "Tea");
    assert_eq!(text(&h), "<list>\n  <item>Tea</item>\n</list>\n");
}

#[test]
fn the_arrows_choose_and_escape_leaves_the_document_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), "a.json", "{\n  ¦\n}\n");
    assert!(h.state_mut().execute("edit.insert_snippet"));
    h.run_steps(3);
    assert!(h.query_by_label("Member").is_some() && h.query_by_label("Element").is_none(), "the JSON snippets");
    press(&mut h, egui::Key::Escape);
    assert_eq!(text(&h), "{\n  \n}\n");
    assert!(h.query_by_label("Filter snippets").is_none());
    // The second of the list.
    assert!(h.state_mut().execute("edit.insert_snippet"));
    h.run_steps(3);
    press(&mut h, egui::Key::ArrowDown);
    press(&mut h, egui::Key::Enter);
    assert!(text(&h).contains("\"type\": \"object\""), "{}", text(&h));
}

#[test]
fn my_snippets_are_written_to_a_file_of_their_own_and_offered() {
    let dir = tempfile::tempdir().expect("dir");
    let own = dir.path().join("config").join("snippets.jsonc");
    let mut h = shell();
    h.state_mut().set_snippets_file(Some(own.clone()));
    open(&mut h, dir.path(), "b.xml", "<b>¦</b>\n");
    assert!(h.state_mut().execute("edit.my_snippets"));
    h.run_steps(3);
    assert!(text(&h).contains("\"snippets\"") && own.is_file(), "made with an example and opened");

    open(&mut h, dir.path(), "a.xml", "<a>¦</a>\n");
    assert!(h.state_mut().execute("edit.insert_snippet"));
    h.run_steps(3);
    h.get_by_label("Note with a date").click();
    h.run_steps(2);
    h.get_by_label("Insert").click();
    h.run_steps(4);
    assert_eq!(text(&h), "<a><note date=\"2026-01-31\"></note></a>\n");

    // A file that cannot be read as snippets is said, and the built-in ones are still there.
    std::fs::write(&own, "{ nonsense").expect("writes");
    assert!(h.state_mut().execute("edit.insert_snippet"));
    h.run_steps(3);
    assert!(h.query_by_label_contains("Your snippet file").is_some());
    assert!(h.query_by_label("Element").is_some());
}

#[test]
fn the_editor_has_the_keyboard_again_when_a_dialog_closes() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, dir.path(), "a.xml", "<a>\n¦\n</a>\n");
    assert!(h.state_mut().execute("edit.go_to_line"));
    h.run_steps(3);
    h.get_by_label("Line or line:column").type_text("1:4");
    h.run_steps(2);
    press(&mut h, egui::Key::Enter);
    type_text(&mut h, "x");
    assert_eq!(text(&h), "<a>x\n\n</a>\n");
}
