//! View ▸ Split Editor in the real shell: two panes side by side or stacked, edits in both, each with its own caret, folds and view,
//! keys and clicks to move between them, and nothing lost when a split or a document is closed.

use std::sync::{Arc, Mutex};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use xmlcraft_ui_egui::theme::ThemePreference;
use xmlcraft_ui_egui::{ControlClient, ControlReply, XmlCraftApp};

const FIRST: &str = "<a>\n  <b>\n    x\n  </b>\n  <c/>\n</a>\n";
const SECOND: &str = "<second/>\n";

fn shell(size: egui::Vec2) -> (Harness<'static, XmlCraftApp>, ControlClient) {
    let slot: Arc<Mutex<Option<ControlClient>>> = Arc::new(Mutex::new(None));
    let put = slot.clone();
    let mut h = Harness::builder().with_size(size).build_eframe(move |cc| {
        let mut app = XmlCraftApp::new(cc);
        *put.lock().expect("lock") = Some(app.attach_control(&cc.egui_ctx));
        app
    });
    h.state_mut().theme_preference = ThemePreference::Light;
    h.run_steps(4);
    h.state_mut().session.open(Some("/x/first.xml".into()), FIRST.as_bytes(), None).expect("opens");
    h.run_steps(5);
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

fn run(h: &mut Harness<'static, XmlCraftApp>, client: &ControlClient, id: &str) {
    ask(h, client, "ui.command", json!({ "id": id })).unwrap_or_else(|e| panic!("{id}: {e}"));
    h.run_steps(3);
}

fn split(h: &mut Harness<'static, XmlCraftApp>, client: &ControlClient) -> Value {
    ask(h, client, "ui.state", Value::Null).expect("state")["split"].clone()
}

fn key(h: &mut Harness<'static, XmlCraftApp>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn type_text(h: &mut Harness<'static, XmlCraftApp>, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.to_owned()));
    h.run_steps(3);
}

fn text(h: &Harness<'_, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("a document").editor().text()
}

/// The line and column of the caret of a pane, as the control channel says them.
fn caret(split: &Value, pane: usize) -> (u64, u64) {
    let caret = &split["panes"][pane]["caret"];
    (caret["line"].as_u64().expect("line"), caret["column"].as_u64().expect("column"))
}

fn click_in(h: &mut Harness<'static, XmlCraftApp>, pane: usize, line: usize, column: usize) {
    let geometry = h.state().pane_geometry(pane).expect("the pane is drawn");
    let at = geometry.point(line, column);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.input_mut().events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    h.run_steps(2);
}

#[test]
fn edits_show_in_both_panes_and_each_keeps_its_caret_and_folds() {
    let (mut h, c) = shell(egui::vec2(1400.0, 800.0));
    assert_eq!(split(&mut h, &c), Value::Null);
    run(&mut h, &c, "view.split_side_by_side");
    let s = split(&mut h, &c);
    assert_eq!((s["orientation"].as_str(), s["focused"].as_u64(), s["stacked"].as_bool()), (Some("side_by_side"), Some(1), Some(false)), "{s}");
    assert_eq!(h.state().command_checked("view.split_side_by_side"), Some(true));
    h.get_by_label("Left pane: first.xml. Choose a document");
    h.get_by_label("Right pane: first.xml. Choose a document");
    // Typing goes to the focused (right) pane, at its own caret.
    click_in(&mut h, 1, 4, 6);
    type_text(&mut h, "!");
    assert!(text(&h).contains("<c/>!") || text(&h).contains("<c/!>"), "{}", text(&h));
    let s = split(&mut h, &c);
    assert_eq!(caret(&s, 0), (1, 1), "the other pane's caret stays");
    let right = caret(&s, 1);
    assert_eq!(right.0, 5);
    // Keys move between the panes: Ctrl+1 (⌘1) the left, Ctrl+2 the right.
    key(&mut h, Modifiers::COMMAND, Key::Num1);
    assert_eq!(split(&mut h, &c)["focused"], json!(0));
    type_text(&mut h, "<!-- top -->");
    key(&mut h, Modifiers::NONE, Key::Enter);
    let s = split(&mut h, &c);
    assert!(text(&h).starts_with("<!-- top -->"), "{}", text(&h));
    assert_eq!(caret(&s, 1), (right.0 + 1, right.1), "the edit carried the other pane's caret down");
    // Folding in one pane leaves the other unfolded.
    click_in(&mut h, 0, 2, 3);
    run(&mut h, &c, "edit.fold");
    let folds =
        |h: &Harness<'_, XmlCraftApp>, view| h.state().session.active_document().expect("doc").editor().view_folds(view).map_or(0, <[_]>::len);
    // (Folding waits for the analysis of the text as it is now, which a thread makes.)
    let started = std::time::Instant::now();
    while folds(&h, 0) == 0 && started.elapsed() < std::time::Duration::from_secs(20) {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!((folds(&h, 0), folds(&h, 1)), (1, 0));
    key(&mut h, Modifiers::COMMAND, Key::Num2);
    assert_eq!((folds(&h, 0), folds(&h, 1)), (1, 0));
    // Undo in either pane takes back the same history.
    key(&mut h, Modifiers::COMMAND, Key::Z);
    assert!(!text(&h).starts_with("<!-- top -->\n"), "the line break, the last edit, is gone: {}", text(&h));
}

#[test]
fn a_click_moves_the_keyboard_and_a_second_document_can_be_shown_beside_the_first() {
    let (mut h, c) = shell(egui::vec2(1400.0, 800.0));
    h.state_mut().session.open(Some("/x/second.xml".into()), SECOND.as_bytes(), None).expect("opens");
    h.state_mut().session.set_active(Some(0));
    h.run_steps(4);
    run(&mut h, &c, "view.split_side_by_side");
    // A tab (or Show Next Document) changes what the focused pane shows; the other keeps its own.
    run(&mut h, &c, "view.next_document");
    let s = split(&mut h, &c);
    assert_eq!((s["panes"][0]["name"].as_str(), s["panes"][1]["name"].as_str()), (Some("first.xml"), Some("second.xml")), "{s}");
    click_in(&mut h, 0, 0, 0);
    let s = split(&mut h, &c);
    assert_eq!(s["focused"], json!(0));
    assert_eq!(h.state().session.active_document().expect("doc").name(), "first.xml", "the tabs follow the focused pane");
    // The pane's own menu chooses what it shows.
    h.get_by_label("Left pane: first.xml. Choose a document").click();
    h.run_steps(3);
    h.get_all_by_label("second.xml").last().expect("in the menu").click();
    h.run_steps(4);
    let s = split(&mut h, &c);
    assert_eq!((s["panes"][0]["name"].as_str(), s["panes"][1]["name"].as_str()), (Some("second.xml"), Some("second.xml")), "{s}");
}

#[test]
fn closing_the_split_or_a_document_loses_nothing() {
    let (mut h, c) = shell(egui::vec2(1400.0, 800.0));
    h.state_mut().session.open(Some("/x/second.xml".into()), SECOND.as_bytes(), None).expect("opens");
    h.state_mut().session.set_active(Some(0));
    h.run_steps(4);
    run(&mut h, &c, "view.split_stacked");
    click_in(&mut h, 1, 4, 0);
    type_text(&mut h, "y");
    let edited = text(&h);
    // Closing the split keeps the focused pane's caret, and the text.
    run(&mut h, &c, "view.close_split");
    assert_eq!(split(&mut h, &c), Value::Null);
    assert_eq!(text(&h), edited);
    let editor = h.state().session.active_document().expect("doc").editor();
    assert_eq!((editor.views(), editor.buffer().line_of(editor.primary().head())), (vec![0], 4));
    // Split again, show the other document in the second pane, then close it: the pane shows what is left.
    run(&mut h, &c, "view.split_side_by_side");
    run(&mut h, &c, "view.next_document");
    run(&mut h, &c, "file.close");
    let s = split(&mut h, &c);
    assert_eq!((s["panes"][0]["name"].as_str(), s["panes"][1]["name"].as_str()), (Some("first.xml"), Some("first.xml")), "{s}");
    assert_eq!(text(&h), edited);
    // The × over a pane closes that pane; what the other had is left.
    h.get_by_label("Close the right pane").click();
    h.run_steps(4);
    assert_eq!(split(&mut h, &c), Value::Null);
}

#[test]
fn a_narrow_window_stacks_the_panes_and_a_grid_can_stand_beside_the_text() {
    let (mut h, c) = shell(egui::vec2(640.0, 700.0));
    run(&mut h, &c, "view.split_side_by_side");
    assert_eq!(split(&mut h, &c)["stacked"], json!(true));
    h.get_by_label("Top pane: first.xml. Choose a document");
    let (mut h, c) = shell(egui::vec2(1400.0, 800.0));
    run(&mut h, &c, "view.split_side_by_side");
    run(&mut h, &c, "view.grid");
    h.run_steps(4);
    assert!(h.state().pane_geometry(0).is_some(), "the left pane shows the text");
    // Keys go to the grid in the right pane: the text is left alone.
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(text(&h), FIRST);
    key(&mut h, Modifiers::COMMAND, Key::Num1);
    type_text(&mut h, "z");
    assert!(text(&h).starts_with('z'), "{}", text(&h));
}
