//! A YAML document in the real shell: read by YAML's rules, not by the XML ones.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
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

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

#[test]
fn yaml_is_checked_as_yaml_outlined_and_offered_the_data_tools() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "ok.yaml", "alpha:\n  beta: 1\n"));
    assert_eq!(h.state().problems(), Some((0, 0)));
    assert!(h.query_by_label("alpha").is_some() && h.query_by_label("beta 1").is_some(), "the outline names the keys");
    assert!(h.query_by_label("XPath").is_none() && h.query_by_label("Sample XML").is_none(), "no XML tools");
    assert!(h.query_by_label("Schema…").is_some() && h.query_by_label("Convert").is_some(), "the data tools");
    // YAML is re-indented: Format is there.
    assert!(!h.get_by_label("Format").accesskit_node().is_disabled());
    open(&mut h, &file(dir.path(), "bad.yml", "a: [1, 2\nb: 3\n"));
    assert!(h.state().problems().is_some_and(|(errors, _)| errors > 0));
    // The same text as a file the XML way is not YAML.
    open(&mut h, &file(dir.path(), "a.xml", "<a/>"));
    assert_eq!(h.state().problems(), Some((0, 0)));
    assert!(h.query_by_label("Schema…").is_some());
}

#[test]
fn f8_on_yaml_checks_the_syntax_and_says_so() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "f.yaml", "a: 1\na: 2\n"));
    h.state_mut().status = String::new();
    assert!(h.state_mut().execute("xml.validate"));
    let started = Instant::now();
    while h.state().status.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(h.state().status, "f.yaml has no syntax errors", "the syntax was checked (a repeated key is only a warning)");
    assert_eq!(h.state().problems(), Some((0, 1)));
    // And an error is counted.
    open(&mut h, &file(dir.path(), "g.yaml", "a: [1\n"));
    h.state_mut().status = String::new();
    h.state_mut().execute("xml.validate");
    let started = Instant::now();
    while h.state().status.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.state().status.starts_with("g.yaml: "), "{}", h.state().status);
}

#[test]
fn format_re_indents_yaml_as_one_undoable_step_and_keeps_the_comments() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let before = "# top\nservice:\n        name: web   \n        ports:\n                - 80  # http\n                - 443\n";
    open(&mut h, &file(dir.path(), "svc.yaml", before));
    // (The indent unit is the document's setting: it was read from the text, whose steps are 8; the person has chosen 2.)
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        let mut settings = doc.editor().settings().clone();
        settings.indent_size = 2;
        doc.editor_mut().set_settings(settings);
    }
    assert!(h.state_mut().execute("xml.pretty_print"));
    h.run_steps(2);
    let text = |h: &Harness<'static, XmlCraftApp>| h.state().session.active_document().map(|d| d.editor().text()).unwrap_or_default();
    assert_eq!(text(&h), "# top\nservice:\n  name: web\n  ports:\n    - 80  # http\n    - 443\n");
    assert!(h.state().status.starts_with("Pretty-printed"), "{}", h.state().status);
    // One undo brings the text back.
    assert!(h.state_mut().execute("edit.undo"));
    h.run_steps(2);
    assert_eq!(text(&h), before);
    // Strip White Space is not for YAML: it says why (in a message) and changes nothing.
    assert!(h.state_mut().execute("xml.minify"));
    h.run_steps(2);
    assert_eq!(text(&h), before);
}

#[test]
fn sort_keys_sorts_the_mapping_at_the_caret_or_all_as_one_undoable_step_and_refuses_what_would_change_the_meaning() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let before = "# top\n\nzeta: 1\n# about b\nb:\n  y: 1\n  x: 2\nalpha: [1]\n";
    open(&mut h, &file(dir.path(), "s.yaml", before));
    let text = |h: &Harness<'static, XmlCraftApp>| h.state().session.active_document().map(|d| d.editor().text()).unwrap_or_default();
    // The caret in b's mapping: only that one.
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        let at = before.find("y: 1").unwrap_or(0);
        doc.editor_mut().set_selection(at, at);
    }
    assert!(h.state_mut().execute("file.sort_keys"));
    h.run_steps(2);
    assert_eq!(text(&h), "# top\n\nzeta: 1\n# about b\nb:\n  x: 2\n  y: 1\nalpha: [1]\n");
    assert!(h.state().status.starts_with("Sorted the keys"), "{}", h.state().status);
    assert!(h.state_mut().execute("edit.undo"));
    h.run_steps(2);
    assert_eq!(text(&h), before);
    // At the top, recursively: everything, the comment with its key.
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.editor_mut().set_selection(0, 0);
    }
    assert!(h.state_mut().execute("file.sort_keys_recursive"));
    h.run_steps(2);
    assert_eq!(text(&h), "# top\n\nalpha: [1]\n# about b\nb:\n  x: 2\n  y: 1\nzeta: 1\n");
    assert!(h.state_mut().execute("file.sort_keys_recursive"));
    h.run_steps(2);
    assert_eq!(h.state().status, "The keys are sorted already");
    // An alias that would come before its anchor: nothing changes.
    let alias = "z: &x 1\na: *x\n";
    open(&mut h, &file(dir.path(), "alias.yaml", alias));
    assert!(h.state_mut().execute("file.sort_keys"));
    h.run_steps(2);
    assert_eq!(text(&h), alias);
}

#[test]
fn sort_keys_by_is_a_submenu_of_the_document_menu_with_the_other_orders() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "o.yaml", "item10: 1\nItem3: 2\nitem2: 3\n"));
    h.get_by_label("Menu").click();
    h.run_steps(3);
    // (A button that opens a submenu has an arrow after its name.)
    for label in ["Document", "Sort Keys By"] {
        h.get_by_label_contains(label).click();
        h.run_steps(3);
    }
    // (An item without a shortcut has a space after its name.)
    h.get_by_label("Sort Keys in Natural Order ").click();
    h.run_steps(3);
    let text = |h: &Harness<'static, XmlCraftApp>| h.state().session.active_document().map(|d| d.editor().text()).unwrap_or_default();
    assert_eq!(text(&h), "Item3: 2\nitem2: 3\nitem10: 1\n");
    assert!(h.state_mut().execute("file.sort_keys_ignoring_case"));
    h.run_steps(2);
    assert_eq!(text(&h), "item10: 1\nitem2: 3\nItem3: 2\n");
}
