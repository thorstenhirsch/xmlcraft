//! View ▸ Soft Wrap: long lines are drawn on several rows of the editor, nothing scrolls sideways, the keys go by rows, and the text
//! is never changed by it.

use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

/// A long line of words, a long attribute list and wide characters: synthetic, far wider than the window.
fn document() -> String {
    let words = "lorem ipsum dolor sit amet ".repeat(30);
    let attributes: String = (0..40).map(|i| format!(" attribute{i}=\"value {i}\"")).collect();
    let wide = "日本語のテキストを折り返す".repeat(12);
    format!("<doc>\n  <p>{words}</p>\n  <item{attributes}/>\n  <note>{wide}</note>\n</doc>\n")
}

fn shell(text: &str) -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h.state_mut().session.open(Some("/x/wrap.xml".into()), text.as_bytes(), None).expect("opens");
    h.run_steps(4);
    h
}

fn rows(h: &Harness<'static, XmlCraftApp>) -> (bool, usize) {
    h.state().editor_rows().expect("the editor was drawn")
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("a document").editor().text()
}

fn head(h: &Harness<'static, XmlCraftApp>) -> usize {
    h.state().session.active_document().expect("a document").editor().primary().head()
}

fn origin_x(h: &Harness<'static, XmlCraftApp>) -> f32 {
    h.state().editor_geometry().expect("drawn").origin.x
}

#[test]
fn the_command_wraps_long_lines_keys_go_by_rows_and_switching_it_off_restores_the_lines() {
    let doc = document();
    let mut h = shell(&doc);
    assert_eq!(rows(&h), (false, 6), "off by default: one row per line");
    assert_eq!(h.state().command_checked("view.soft_wrap"), Some(false));
    let unscrolled = origin_x(&h);

    assert!(h.state_mut().execute("view.soft_wrap"));
    h.run_steps(4);
    assert_eq!(h.state().command_checked("view.soft_wrap"), Some(true));
    let (wrapping, wrapped_rows) = rows(&h);
    assert!(wrapping && wrapped_rows > 12, "the three long lines take several rows each: {wrapped_rows}");
    assert_eq!(text(&h), doc, "wrapping changes nothing in the text");

    // On the line of words: Down stays on that line (its next row), End goes to the end of the row, a second End to the end of the line.
    h.get_by_label("XML editor").focus();
    h.state_mut().session.active_document_mut().expect("a document").editor_mut().set_selection(10, 10);
    h.run_steps(2);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    let line_of_words = 6..6 + "  <p>".len() + 30 * 27 + "</p>".len();
    assert!(line_of_words.contains(&head(&h)) && head(&h) > 20, "Down went to the next row of the same line: {}", head(&h));
    h.key_press(Key::End);
    h.run_steps(2);
    let row_end = head(&h);
    assert!(row_end < line_of_words.end, "the end of the row, not of the line: {row_end}");
    assert_eq!(origin_x(&h), unscrolled, "nothing scrolls sideways: there is no horizontal scroll bar");
    h.key_press(Key::End);
    h.run_steps(2);
    assert_eq!(head(&h), line_of_words.end, "a second End: the end of the line");
    assert_eq!(origin_x(&h), unscrolled);

    // Typing works as ever.
    h.get_by_label("XML editor").type_text("!");
    h.run_steps(2);
    assert_eq!(text(&h).get(line_of_words.end..line_of_words.end + 1), Some("!"));

    // Off again: one row per line, and End on a long line scrolls the view sideways as before.
    assert!(h.state_mut().execute("view.soft_wrap"));
    h.run_steps(4);
    assert_eq!(rows(&h), (false, 6));
    h.key_press(Key::End);
    h.run_steps(3);
    assert!(origin_x(&h) < unscrolled, "the caret at the end of the long line is scrolled to");
}

#[test]
fn alt_z_switches_soft_wrap_and_types_nothing() {
    let doc = document();
    let mut h = shell(&doc);
    h.get_by_label("XML editor").focus();
    h.run_steps(2);
    // On macOS ⌥Z also types Ω in the same frame: the shortcut takes both. (Queued events would each get a frame of their own.)
    h.input_mut().events.push(Event::ModifiersChanged(Modifiers::ALT));
    h.input_mut().events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: Modifiers::ALT });
    h.input_mut().events.push(Event::Text("Ω".to_owned()));
    h.step();
    h.input_mut().events.push(Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: false, repeat: false, modifiers: Modifiers::ALT });
    h.input_mut().events.push(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
    assert_eq!(h.state().command_checked("view.soft_wrap"), Some(true));
    assert!(rows(&h).0);
    assert_eq!(text(&h), doc, "no Ω in the document");
}
