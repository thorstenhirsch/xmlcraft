//! Completion, hover and Go to Definition in an XQuery document in the real shell: functions of an imported module with their
//! signatures, built-ins with what they do, variables after `$`, and F12 into the module file.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(0.02).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    std::fs::write(&path, text).expect("writes");
    path
}

/// Open `marked` (the caret at `¦`) once it has been analysed.
fn open_at(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, name: &str, marked: &str) {
    let caret = marked.find('¦').unwrap_or(0);
    assert!(h.state_mut().open_path(&file(dir, name, &marked.replacen('¦', "", 1))));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(4);
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

fn type_text(h: &mut Harness<'static, XmlCraftApp>, typed: &str) {
    h.get_by_label("XML editor").type_text(typed);
    h.run_steps(4);
}

const LIB: &str = "module namespace m = 'urn:m';\ndeclare function m:greet($who as xs:string) as xs:string { 'hi ' || $who };\ndeclare %private function m:hidden() { 1 };\n";

#[test]
fn an_imported_function_and_a_built_in_are_offered_with_what_they_are_and_f12_opens_the_module() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "lib/m.xqm", LIB);
    let mut h = shell();
    open_at(&mut h, dir.path(), "main.xq", "import module namespace g = 'urn:m' at 'lib/m.xqm';\nlet $name := 'x'\nreturn (¦)");
    type_text(&mut h, "g:");
    assert!(h.query_by_label("Complete g:greet").is_some(), "the module's public function");
    assert!(h.query_by_label("Complete g:hidden").is_none(), "not its private one");
    assert!(h.query_by_label_contains("g:greet($who as xs:string) as xs:string").is_some(), "its signature under the list");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(text(&h).ends_with("return (g:greet())"), "{}", text(&h));
    // The caret is inside the parentheses: a variable.
    type_text(&mut h, "$na");
    assert!(h.query_by_label("Complete $name").is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(text(&h).ends_with("g:greet($name))"), "{}", text(&h));
    // A built-in, with what it does.
    let end = text(&h).len() - 1;
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(end, end);
    h.run_steps(2);
    type_text(&mut h, ", upper-c");
    assert!(h.query_by_label("Complete upper-case").is_some());
    assert!(h.query_by_label_contains("The string in upper case.").is_some(), "what it does");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    // F12 on the call opens the module with the function's name selected.
    let at = text(&h).find("g:greet").expect("there") + 3;
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(at, at);
    h.run_steps(2);
    assert!(h.state_mut().execute("xml.go_to_definition"));
    let started = Instant::now();
    while h.state().session.active_document().is_none_or(|d| d.name() != "m.xqm") {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the module to open");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
    let doc = h.state().session.active_document().expect("shown");
    let s = doc.editor().selections()[0];
    assert_eq!(doc.editor().text().get(s.start().min(s.end())..s.start().max(s.end())), Some("m:greet"));
}
