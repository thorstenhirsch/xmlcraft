//! F8 on a document too large to be held as a tree: validated as it is read on a worker thread, with progress and Stop, and the
//! problems listed at their lines.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&XmlCraftApp) -> bool) {
    let started = Instant::now();
    while !done(h.state()) {
        assert!(started.elapsed() < Duration::from_secs(120), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

#[test]
fn a_large_document_is_validated_and_the_validation_can_be_stopped() {
    // More than the 32 MiB a tree is built for; the one mistake is near the end.
    let items = (33 << 20) / 15;
    let text = format!("<!DOCTYPE r [<!ELEMENT r (a*)><!ELEMENT a (#PCDATA)>]>\n<r>\n{}<b/>\n</r>\n", "<a>1234567</a>\n".repeat(items));
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("large.xml");
    std::fs::write(&path, text).expect("writes");

    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    assert!(h.state_mut().open_path(&path));
    wait(&mut h, "the first analysis", |app| app.problems().is_some());
    assert!(h.state().validation_progress().is_none(), "nothing is validated unasked");

    // Stopped before it ends: that it was not checked is said, and it is not taken for valid.
    assert!(h.state_mut().execute("xml.validate"));
    assert!(h.state().validation_progress().is_some());
    assert!(h.state_mut().execute("xml.stop_validation"));
    wait(&mut h, "the stopped validation", |app| app.validation_progress().is_none() && app.status.contains("stopped"));
    assert!(h.state().status.contains("not checked"), "{}", h.state().status);
    assert!(!h.state_mut().execute("xml.stop_validation"), "there is nothing to stop");

    // To its end.
    assert!(h.state_mut().execute("xml.validate"));
    h.run_steps(1);
    assert!(h.query_by_label("Validation progress").is_some(), "the panel shows how far it has come");
    assert!(h.query_by_label("Stop").is_some());
    wait(&mut h, "the validation", |app| app.validation_progress().is_none() && app.status.contains("large.xml"));
    assert!(!h.state().status.contains("is valid"), "{}", h.state().status);
    let line = items + 3;
    assert!(h.query_all_by_label_contains(&format!("(Ln {line}, Col")).next().is_some(), "the problem is listed at line {line}");
}
