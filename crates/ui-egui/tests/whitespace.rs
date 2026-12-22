//! View ▸ Show Whitespace and View ▸ Indentation Guides in the real shell: they are switched from the menu, the Preferences window and the
//! control channel, mark what the text has, and never change it.

use std::sync::{Arc, Mutex};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use xmlcraft_code_editor::EditorColors;
use xmlcraft_ui_egui::theme::ThemePreference;
use xmlcraft_ui_egui::{ControlClient, ControlReply, XmlCraftApp};

/// A tab, a trailing no-break space, a CRLF and a space.
const DOCUMENT: &str = "<a>\r\n\t<b c=\"1 2\"/>\u{a0}\r\n</a>\n";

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

/// How many space dots and indentation guides were painted in the last frame.
fn painted(h: &Harness<'_, XmlCraftApp>) -> (usize, usize) {
    fn walk(shape: &egui::Shape, colors: &EditorColors, out: &mut (usize, usize)) {
        match shape {
            egui::Shape::Circle(c) if c.fill == colors.whitespace => out.0 += 1,
            egui::Shape::Rect(r) if r.fill == colors.indent_guide || r.fill == colors.indent_guide_active => out.1 += 1,
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, colors, out)),
            _ => {}
        }
    }
    let (colors, mut out) = (EditorColors::light(), (0, 0));
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &colors, &mut out));
    out
}

fn text(h: &Harness<'_, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("a document").editor().text()
}

#[test]
fn the_view_menu_turns_the_marks_and_the_guides_on_and_off_and_the_text_stays() {
    let (mut h, c) = shell();
    assert_eq!(painted(&h), (0, 0), "both are off until asked for");
    for label in ["Show Whitespace", "Indentation Guides"] {
        h.get_by_label("Menu").click();
        h.run_steps(3);
        h.get_by_label("View").click();
        h.run_steps(3);
        h.get_by_label(label).click();
        h.run_steps(4);
    }
    let (dots, guides) = painted(&h);
    assert_eq!(dots, 2, "two spaces: in the tag and in the value (the tab is an arrow, the no-break space a ring)");
    assert_eq!(guides, 1, "one level: the line inside <a>");
    assert_eq!(h.state().command_checked("view.show_whitespace"), Some(true));
    assert_eq!(h.state().command_checked("view.indent_guides"), Some(true));
    let state = ask(&mut h, &c, "ui.state", Value::Null).expect("state");
    assert_eq!(state["editor"], json!({ "soft_wrap": false, "show_whitespace": true, "indent_guides": true }));
    assert_eq!(text(&h), DOCUMENT, "marking changes nothing");

    ask(&mut h, &c, "ui.command", json!({ "id": "view.show_whitespace" })).expect("runs");
    ask(&mut h, &c, "ui.command", json!({ "id": "view.indent_guides" })).expect("runs");
    h.run_steps(3);
    assert_eq!(painted(&h), (0, 0));
    let state = ask(&mut h, &c, "ui.state", Value::Null).expect("state");
    assert_eq!(state["editor"]["show_whitespace"], false);
}

#[test]
fn preferences_have_the_switches_too() {
    let (mut h, _c) = shell();
    assert!(h.state_mut().execute("app.preferences"));
    h.run_steps(4);
    h.get_by_label("Show whitespace and line endings").click();
    h.run_steps(3);
    h.get_by_label("Indentation guides").click();
    h.run_steps(3);
    assert_eq!(h.state().command_checked("view.show_whitespace"), Some(true));
    assert_eq!(h.state().command_checked("view.indent_guides"), Some(true));
    h.get_by_label("Done").click();
    h.run_steps(4);
    let (dots, guides) = painted(&h);
    assert!(dots > 0 && guides > 0, "{dots} {guides}");
}
