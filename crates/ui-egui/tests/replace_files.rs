//! Replace in Files in the real shell: the Replace field's hint follows the search mode (for a regular expression, its groups), each hit
//! shows what it becomes, Replace all asks first and then writes the files that are not open and changes the open one in its buffer (one
//! Undo takes it back), and a single hit is replaced without asking.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{Queryable, by};
use xmlcraft_ui_egui::{Network, XmlCraftApp};

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .build_eframe(move |cc| XmlCraftApp::with_saved_preferences(cc, Network::none(), None));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("dirs");
    }
    std::fs::write(&path, text).expect("writes");
    path
}

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    let started = Instant::now();
    while h.query_all_by_label_contains(label).next().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {label:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether a field shows `hint` while it is empty.
fn has_hint(h: &Harness<'static, XmlCraftApp>, hint: &str) -> bool {
    h.query(by().predicate(move |node| node.placeholder() == Some(hint))).is_some()
}

fn type_into(h: &mut Harness<'static, XmlCraftApp>, label: &str, text: &str) {
    h.get_by_label(label).focus();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(1);
    if !text.is_empty() {
        h.get_by_label(label).type_text(text);
    }
    h.run_steps(2);
}

#[test]
fn the_replace_hint_follows_the_search_mode_and_the_groups_of_the_pattern() {
    let dir = tempfile::tempdir().expect("dir");
    let start = file(dir.path(), "start.xml", "<a/>");
    let mut h = shell();
    assert!(h.state_mut().open_path(&start));
    h.run_steps(3);
    assert!(h.state_mut().execute("edit.replace_in_files"));
    h.run_steps(3);
    // The keyboard is in the Replace field.
    h.get_by_label("Replace with").type_text("z");
    h.run_steps(2);
    assert!(h.query_by_label_contains("hits in").is_none());
    type_into(&mut h, "Replace with", "");
    assert!(has_hint(&h, "new text"), "plain text");
    h.get_by_label("Whole word").click();
    h.run_steps(2);
    assert!(has_hint(&h, "new word"));
    h.get_by_label("Whole word").click();
    h.get_by_label("Regular expression").click();
    h.run_steps(2);
    assert!(has_hint(&h, "hello $1"), "a regular expression, not typed yet");
    assert!(h.query_by_label_contains("${name} group").is_some(), "how groups are written, under the field");
    type_into(&mut h, "What to find", r"<(?<tag>\w+)/>");
    assert!(has_hint(&h, "hello ${tag}"), "its first group has a name");
    type_into(&mut h, "What to find", r"<(\w+) (?<attr>\w+)");
    assert!(has_hint(&h, "hello $1"), "its first group has none");
    type_into(&mut h, "What to find", r"\d+");
    assert!(has_hint(&h, "new text"), "no groups");
}

#[test]
fn replace_all_asks_then_writes_closed_files_and_changes_the_open_one_in_its_buffer() {
    let dir = tempfile::tempdir().expect("dir");
    let open = file(dir.path(), "open.xml", "<r>\n  <i>needle</i>\n</r>\n");
    let closed = file(dir.path(), "sub/closed.xml", "<r>\r\n  <i>needle</i> <j>needle</j>\r\n</r>\r\n");
    let mut h = shell();
    assert!(h.state_mut().open_path(&open));
    h.run_steps(3);
    assert!(h.state_mut().execute("edit.replace_in_files"));
    h.run_steps(3);
    h.get_by_label("Regular expression").click();
    h.run_steps(1);
    type_into(&mut h, "What to find", r"<i>(\w+)</i>");
    type_into(&mut h, "Replace with", "<i>pin-$1</i>");
    h.get_by_label("Find").click();
    wait_for(&mut h, "2 hits in 2 files");
    // Each hit shows what it becomes.
    assert_eq!(h.query_all_by_label_contains("<i>needle</i> → <i>pin-needle</i>").count(), 2, "before and after, on each hit");
    h.get_by_label_contains("Replace all (2 in 2 files)").click();
    h.run_steps(3);
    // The question says what happens to which file.
    wait_for(&mut h, "Replace 2 matches in 2 files?");
    assert!(h.query_by_label_contains("Open in the editor (1): changed there, not saved; Undo takes it back. open.xml").is_some());
    assert!(h.query_by_label_contains("Not open (1): written to disk now. This cannot be undone. sub/closed.xml").is_some());
    h.get_by_label("Replace").click();
    wait_for(&mut h, "Replaced 2 in 2 files");
    assert_eq!(std::fs::read_to_string(&closed).expect("reads"), "<r>\r\n  <i>pin-needle</i> <j>needle</j>\r\n</r>\r\n", "written, its CRLFs kept");
    assert_eq!(std::fs::read_to_string(&open).expect("reads"), "<r>\n  <i>needle</i>\n</r>\n", "the open one is not written");
    let doc = h.state().session.active_document().expect("open");
    assert_eq!((doc.editor().text().as_str(), doc.is_dirty()), ("<r>\n  <i>pin-needle</i>\n</r>\n", true), "changed in the buffer");
    // The search ran again (with the buffer as the replace left it): nothing is left.
    wait_for(&mut h, "0 hits in 0 files");
    assert!(h.state_mut().execute("edit.undo"));
    h.run_steps(2);
    assert_eq!(h.state().session.active_document().expect("open").editor().text(), "<r>\n  <i>needle</i>\n</r>\n", "one undo");
    // A new search drops the old list at once (it does not show under the new query while it runs). Enter in the pattern field starts
    // it.
    h.get_by_label("What to find").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(1);
    assert!(h.query_by_label_contains("0 hits in 0 files").is_none(), "the old outcome is gone");
    // The undo put the `needle` back.
    wait_for(&mut h, "1 hits in 1 files");
    // The open document changes while a search runs (Redo puts the replacement back): its answer is out of date, so it runs again and
    // the list shows the buffer as it is now, not the `needle` the search read. The search is started without a frame (a key press
    // runs one for the key down and one for the key up, and the answer could arrive in the second, before the Redo).
    h.state_mut().find_in_files();
    assert!(h.state_mut().execute("edit.redo"));
    wait_for(&mut h, "0 hits in 0 files");
    assert!(h.query_by_label_contains("1 hits in 1 files").is_none());
}

#[test]
fn one_hit_is_replaced_without_asking_and_cancel_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let start = file(dir.path(), "start.xml", "<a/>");
    let other = file(dir.path(), "other.txt", "one x\ntwo x\n");
    let mut h = shell();
    assert!(h.state_mut().open_path(&start));
    h.run_steps(3);
    assert!(h.state_mut().execute("edit.replace_in_files"));
    h.run_steps(3);
    type_into(&mut h, "What to find", "x");
    type_into(&mut h, "Replace with", "y");
    h.key_press(egui::Key::Enter);
    wait_for(&mut h, "2 hits in 1 files");
    // Replace in the file asks (it is not open), and Cancel leaves it.
    h.get_by_label("Replace in other.txt").click();
    wait_for(&mut h, "Replace 2 matches in 1 files?");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(std::fs::read_to_string(&other).expect("reads"), "one x\ntwo x\n");
    h.get_by_label("Replace 2:5 in other.txt").click();
    wait_for(&mut h, "Replaced 1 in 1 files");
    assert_eq!(std::fs::read_to_string(&other).expect("reads"), "one x\ntwo y\n", "only that hit, without a question");
    wait_for(&mut h, "1 hits in 1 files");
    // An empty replacement deletes: each hit shows the match going and nothing in its place.
    type_into(&mut h, "Replace with", "");
    h.run_steps(2);
    assert_eq!(h.query_all_by_label_contains("one x   x → ").count(), 1, "the deletion is shown");
}
