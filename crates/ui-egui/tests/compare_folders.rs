//! The Folders tab of the Compare tool window in the real shell: two folders compared, and a file of both opened as a comparison.

use std::path::Path;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

fn shell(size: egui::Vec2) -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(size).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn put(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, text).expect("writes");
}

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    let started = Instant::now();
    while h.query_by_label(label).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {label:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn choose(h: &mut Harness<'static, XmlCraftApp>, button: &str, folder: &Path) {
    h.state_mut().pick_override = Some(vec![folder.to_path_buf()]);
    h.get_by_label(button).click();
    h.run_steps(4);
}

#[test]
fn folders_are_compared_and_a_file_of_both_opens_as_a_comparison() {
    let dir = tempfile::tempdir().expect("dir");
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    put(&old, "changed.xml", "<r><i>1</i></r>");
    put(&new, "changed.xml", "<r><i>2</i></r>");
    put(&old, "same.xml", "<r/>");
    put(&new, "same.xml", "<r/>");
    put(&old, "gone.xml", "<r/>");
    put(&new, "added.xml", "<r/>");
    for size in [egui::vec2(1280.0, 900.0), egui::vec2(900.0, 600.0)] {
        let mut h = shell(size);
        // No document is needed.
        assert!(h.state_mut().execute("file.compare_folders"));
        h.run_steps(3);
        choose(&mut h, "Choose the first folder", &old);
        choose(&mut h, "Choose the second folder", &new);
        h.get_by_label("Compare Folders").click();
        wait_for(&mut h, "≠  changed.xml  —  1 difference");
        assert!(h.query_by_label("−  gone.xml  —  only in the first folder").is_some());
        assert!(h.query_by_label("+  added.xml  —  only in the second folder").is_some());
        assert!(h.query_by_label("=  same.xml  —  identical").is_none(), "identical files are left out until asked for");
        assert!(h.query_by_label("1 different, 1 only in the first, 1 only in the second, 0 equivalent, 1 identical.").is_some());
        h.get_by_label("Show identical files").click();
        h.run_steps(3);
        assert!(h.query_by_label("=  same.xml  —  identical").is_some());

        // A file of both folders: the two are opened and compared, the first in front.
        h.get_by_label("≠  changed.xml  —  1 difference").click();
        wait_for(&mut h, "Compare Documents");
        let app = h.state();
        assert_eq!(app.session.documents().len(), 2);
        let shown = app.session.active_document().expect("shown");
        assert_eq!(shown.editor().text(), "<r><i>1</i></r>");
        let started = Instant::now();
        while h.query_by_label_contains("1 differences").is_none() {
            assert!(started.elapsed() < Duration::from_secs(10), "waiting for the comparison of the two files");
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_folder_that_is_not_there_is_said_and_a_file_of_one_folder_is_opened() {
    let dir = tempfile::tempdir().expect("dir");
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    put(&old, "gone.xml", "<gone/>");
    std::fs::create_dir_all(&new).expect("dirs");
    let mut h = shell(egui::vec2(1280.0, 900.0));
    assert!(h.state_mut().execute("file.compare_folders"));
    h.run_steps(3);
    choose(&mut h, "Choose the first folder", &old);
    choose(&mut h, "Choose the second folder", &dir.path().join("nothing"));
    h.get_by_label("Compare Folders").click();
    let started = Instant::now();
    while h.query_by_label_contains("nothing").is_none() || h.query_by_label("Comparing…").is_some() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    choose(&mut h, "Choose the second folder", &new);
    h.get_by_label("Compare Folders").click();
    wait_for(&mut h, "−  gone.xml  —  only in the first folder");
    h.get_by_label("−  gone.xml  —  only in the first folder").click();
    h.run_steps(3);
    assert_eq!(h.state().session.active_document().expect("shown").editor().text(), "<gone/>");
}
