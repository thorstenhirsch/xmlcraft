//! Edit ▸ Bookmarks in the real shell: the menu and the keys mark lines, the gutter shows it, the list jumps to and removes them, and
//! the control channel sees them.

use std::sync::{Arc, Mutex};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use xmlcraft_ui_egui::theme::ThemePreference;
use xmlcraft_ui_egui::{ControlClient, ControlReply, XmlCraftApp};

const DOCUMENT: &str = "<a>\n  <b/>\n  <c/>\n  <d/>\n</a>\n";

fn shell() -> (Harness<'static, XmlCraftApp>, ControlClient) {
    let slot: Arc<Mutex<Option<ControlClient>>> = Arc::new(Mutex::new(None));
    let put = slot.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(move |cc| {
        let mut app = XmlCraftApp::new(cc);
        *put.lock().expect("lock") = Some(app.attach_control(&cc.egui_ctx));
        app
    });
    h.state_mut().theme_preference = ThemePreference::Light;
    h.run_steps(4);
    h.state_mut().session.open(Some("/x/marks.xml".into()), DOCUMENT.as_bytes(), None).expect("opens");
    h.run_steps(4);
    let client = slot.lock().expect("lock").take().expect("the app attached the control channel");
    (h, client)
}

fn ask(h: &mut Harness<'static, XmlCraftApp>, client: &ControlClient, method: &str, params: Value) -> ControlReply {
    let rx = client.send(method, params);
    for _ in 0..30 {
        h.run_steps(1);
        if let Ok(reply) = rx.try_recv() {
            return reply;
        }
    }
    Err(format!("{method}: no answer after 30 frames"))
}

fn key(h: &mut Harness<'static, XmlCraftApp>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// The bookmarks of the document and the line and column of its caret, as the control channel says them.
fn state(h: &mut Harness<'static, XmlCraftApp>, client: &ControlClient) -> (Value, u64) {
    let state = ask(h, client, "ui.state", Value::Null).expect("state");
    let document = &state["documents"][0];
    (document["bookmarks"].clone(), document["caret"]["line"].as_u64().expect("a line"))
}

/// The ribbons drawn in the gutter.
fn ribbons(h: &Harness<'_, XmlCraftApp>) -> usize {
    fn walk(shape: &egui::Shape, out: &mut usize) {
        match shape {
            egui::Shape::Rect(r) if (r.rect.width() - 6.0).abs() < 0.01 && r.rect.height() > 4.0 => *out += 1,
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = 0;
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut out));
    out
}

fn put_caret(h: &mut Harness<'static, XmlCraftApp>, line: usize) {
    let editor = h.state_mut().session.active_document_mut().expect("a document").editor_mut();
    let at = editor.buffer().line_start(line - 1).expect("the line");
    editor.set_selection(at, at);
    h.run_steps(2);
}

#[test]
fn lines_are_marked_from_the_menu_and_the_keys_and_stepped_through() {
    let (mut h, c) = shell();
    assert_eq!(ribbons(&h), 0);
    put_caret(&mut h, 2);
    h.get_by_label("Menu").click();
    h.run_steps(3);
    h.get_by_label("Edit").click();
    h.run_steps(3);
    h.get_by_label("Bookmarks").click();
    h.run_steps(3);
    h.get_by_label_contains("Toggle Bookmark").click();
    h.run_steps(4);
    assert_eq!(state(&mut h, &c).0, json!([2]));
    put_caret(&mut h, 4);
    key(&mut h, Modifiers::COMMAND, Key::F2);
    assert_eq!(state(&mut h, &c).0, json!([2, 4]));
    assert_eq!(ribbons(&h), 2);
    // Shift+F2 goes on and round; with Ctrl (⌘) too it goes back.
    key(&mut h, Modifiers::SHIFT, Key::F2);
    assert_eq!(state(&mut h, &c).1, 2, "round to the first");
    key(&mut h, Modifiers::SHIFT, Key::F2);
    assert_eq!(state(&mut h, &c).1, 4);
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::F2);
    assert_eq!(state(&mut h, &c).1, 2);
    // The marks follow a line added above them, and the text is what it was plus what was typed.
    put_caret(&mut h, 1);
    h.state_mut().session.active_document_mut().expect("a document").editor_mut().paste("<!-- x -->\n");
    h.run_steps(3);
    assert_eq!(state(&mut h, &c).0, json!([3, 5]));
    key(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(state(&mut h, &c).0, json!([2, 4]));
    assert_eq!(h.state().session.active_document().expect("a document").editor().text(), DOCUMENT);
    assert!(h.state_mut().execute("edit.clear_bookmarks"));
    h.run_steps(3);
    assert_eq!(state(&mut h, &c).0, json!([]));
    assert_eq!(ribbons(&h), 0);
}

#[test]
fn the_list_jumps_to_a_bookmark_and_removes_it() {
    let (mut h, c) = shell();
    for line in [2, 3, 4] {
        put_caret(&mut h, line);
        ask(&mut h, &c, "ui.command", json!({ "id": "edit.toggle_bookmark" })).expect("runs");
    }
    put_caret(&mut h, 1);
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::B);
    h.get_by_label("<b/> (Ln 2, marks.xml)");
    h.get_by_label("<d/> (Ln 4, marks.xml)");
    // The first after the caret is selected: down once and Enter goes to line 3.
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(state(&mut h, &c).1, 3);
    assert!(h.query_by_label("<b/> (Ln 2, marks.xml)").is_none(), "the list closed");
    // Delete removes the selected one (the caret's), and the list stays open.
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::B);
    key(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(state(&mut h, &c).0, json!([2, 4]));
    h.get_by_label("Remove bookmark of line 2 of marks.xml").click();
    h.run_steps(3);
    assert_eq!(state(&mut h, &c).0, json!([4]));
    h.get_by_label("<d/> (Ln 4, marks.xml)").click();
    h.run_steps(3);
    assert_eq!(state(&mut h, &c).1, 4);
}

#[test]
fn an_empty_list_says_how_to_make_a_bookmark() {
    let (mut h, c) = shell();
    ask(&mut h, &c, "ui.command", json!({ "id": "edit.bookmarks" })).expect("runs");
    h.run_steps(3);
    h.get_by_label("No bookmarks yet");
    h.get_by_label("Done").click();
    h.run_steps(3);
    assert!(h.query_by_label("No bookmarks yet").is_none());
    assert!(h.state_mut().execute("edit.next_bookmark"));
}
