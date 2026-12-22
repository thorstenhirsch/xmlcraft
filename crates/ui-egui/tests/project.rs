//! The Project panel in the real shell: a folder opened through the command, its tree browsed with the pointer and the keyboard, filtered,
//! validated on a thread with the problems listed and clicked, a declaration found in its schemas, and the folder remembered across a
//! restart.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::Value;
use xmlcraft_ui_egui::{ControlClient, Network, Panel, Place, XmlCraftApp};

const XS: &str = "http://www.w3.org/2001/XMLSchema";

fn shell(saved: Option<String>) -> (Harness<'static, XmlCraftApp>, ControlClient) {
    let slot: Arc<Mutex<Option<ControlClient>>> = Arc::new(Mutex::new(None));
    let put = slot.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(move |cc| {
        let mut app = XmlCraftApp::with_saved_preferences(cc, Network::none(), saved.as_deref());
        *put.lock().expect("lock") = Some(app.attach_control(&cc.egui_ctx));
        app
    });
    h.run_steps(4);
    let client = slot.lock().expect("lock").take().expect("the app attached the control channel");
    (h, client)
}

fn layout(h: &mut Harness<'static, XmlCraftApp>, client: &ControlClient) -> Value {
    let rx = client.send("ui.state", Value::Null);
    for _ in 0..30 {
        h.run_steps(1);
        if let Ok(reply) = rx.try_recv() {
            return reply.expect("ui.state answers")["layout"].clone();
        }
    }
    panic!("ui.state: no answer after 30 frames")
}

fn write(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
    fs_create(path.parent().expect("parent"));
    std::fs::write(&path, text).expect("writes");
    path
}

fn fs_create(folder: &Path) {
    std::fs::create_dir_all(folder).expect("dirs");
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    write(
        root,
        "schema/order.xsd",
        &format!(
            "<xs:schema xmlns:xs=\"{XS}\">\n  <xs:element name=\"order\">\n    <xs:complexType>\n      <xs:sequence><xs:element name=\"quantity\" type=\"xs:int\"/></xs:sequence>\n    </xs:complexType>\n  </xs:element>\n</xs:schema>\n"
        ),
    );
    let xsi = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
    write(root, "orders/good.xml", &format!("<order {xsi} xsi:noNamespaceSchemaLocation=\"../schema/order.xsd\"><quantity>1</quantity></order>\n"));
    write(
        root,
        "orders/bad.xml",
        &format!("<order {xsi} xsi:noNamespaceSchemaLocation=\"../schema/order.xsd\">\n  <quantity>many</quantity>\n</order>\n"),
    );
    write(root, "readme.txt", "hello");
    dir
}

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    let started = Instant::now();
    while h.query_all_by_label_contains(label).next().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {label:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A click as a hand makes it: the pointer is over the thing for a frame first.
fn click(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    h.get_by_label(label).hover();
    h.run_steps(2);
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn active_name(h: &Harness<'static, XmlCraftApp>) -> Option<String> {
    h.state().session.active_document().map(|d| d.name().to_owned())
}

#[test]
fn a_folder_is_browsed_filtered_validated_and_searched() {
    let dir = project();
    let (mut h, c) = shell(None);
    assert!(!h.state().panel_visible(Panel::Project), "hidden until a folder is opened");
    // The command asks for a folder (the test answers the picker).
    h.state_mut().pick_override = Some(vec![dir.path().to_path_buf()]);
    assert!(h.state_mut().execute("file.open_folder"));
    h.run_steps(4);
    assert_eq!(h.state().panel_place(Panel::Project), Some(Place::Left));
    assert_eq!(layout(&mut h, &c)["project"], "left");
    wait_for(&mut h, "Folder orders");
    assert!(h.query_by_label("File readme.txt").is_some() && h.query_by_label("Folder schema").is_some());
    assert!(h.query_by_label("File bad.xml").is_none(), "folders are closed at first");

    // Open a folder and a file in it.
    click(&mut h, "Folder orders");
    click(&mut h, "File good.xml");
    assert_eq!(active_name(&h).as_deref(), Some("good.xml"));
    // A second click shows the same tab again.
    click(&mut h, "File good.xml");
    assert_eq!(h.state().session.documents().len(), 1);

    // The keyboard: from the folder row, Right goes into it, Down to the next file, Enter opens it.
    h.get_by_label("Folder orders").click();
    h.run_steps(3);
    // (The click closed it; Right opens it again.)
    assert!(h.query_by_label("File good.xml").is_none());
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(4);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(active_name(&h).as_deref(), Some("bad.xml"), "the first file of the folder");

    // The filter lists matching files of the whole folder.
    h.get_by_label("Filter files").focus();
    h.run_steps(1);
    h.get_by_label("Filter files").type_text("order");
    wait_for(&mut h, "File order.xsd in schema");
    assert!(h.query_by_label("File readme.txt").is_none());
    click(&mut h, "Clear Filter");
    wait_for(&mut h, "File readme.txt");

    // Validate Project: on a thread, then the Problems view with the files grouped.
    click(&mut h, "Validate Project");
    wait_for(&mut h, "Problems of orders/bad.xml");
    assert!(h.query_all_by_label_contains("1 error").next().is_some());
    // The tree carries the error on the file and on its folder.
    click(&mut h, "Files");
    wait_for(&mut h, "Folder orders, 1 error");
    wait_for(&mut h, "File bad.xml, 1 error");
    click(&mut h, "Problems 1");
    let message = h.query_all_by_label_contains("many").next().expect("the problem");
    message.hover();
    h.run_steps(2);
    let message = h.query_all_by_label_contains("many").next().expect("the problem");
    message.click();
    h.run_steps(4);
    let doc = h.state().session.active_document().expect("shown");
    assert_eq!(doc.name(), "bad.xml");
    let caret = doc.editor().selections()[0].head;
    assert_eq!(doc.editor().text().get(..caret).map(|t| t.matches('\n').count()), Some(1), "the caret is on line 2");

    // Find in Schemas: the element the caret is in is looked for.
    assert!(h.state_mut().execute("project.find_in_schemas"));
    h.run_steps(2);
    wait_for(&mut h, "element quantity schema/order.xsd");
    let hit = h.query_all_by_label_contains("element quantity schema/order.xsd").next().expect("a hit");
    hit.click();
    h.run_steps(4);
    let doc = h.state().session.active_document().expect("shown");
    assert_eq!(doc.name(), "order.xsd");
    let selection = doc.editor().selections()[0];
    assert_eq!(doc.editor().text().get(selection.start()..selection.end()), Some("quantity"), "the name is selected");

    // Close the folder: the panel says so.
    assert!(h.state_mut().execute("file.close_folder"));
    h.run_steps(3);
    assert!(h.query_by_label("Open Folder…").is_some() && h.state().project_folder().is_none());
}

#[test]
fn the_folder_is_remembered_and_a_dropped_folder_opens_as_the_project() {
    let dir = project();
    let (mut h, _c) = shell(None);
    // A folder given to open_paths (a drop, the command line) is the project, not a file.
    h.state_mut().open_paths([dir.path()]);
    h.run_steps(3);
    assert!(h.state().panel_visible(Panel::Project));
    assert!(h.state().session.documents().is_empty());
    let real = std::fs::canonicalize(dir.path()).expect("real");
    assert_eq!(h.state().project_folder(), Some(real.as_path()));
    let saved = serde_json::json!({ "project_folder": real }).to_string();

    // A restart reads it back; the tree is there when the panel is shown.
    let (mut again, _c) = shell(Some(saved));
    assert_eq!(again.state().project_folder(), Some(real.as_path()));
    assert!(again.state_mut().execute("view.project"));
    again.run_steps(3);
    wait_for(&mut again, "Folder schema");

    // A folder that has gone is said, not an error.
    let gone = serde_json::json!({ "project_folder": real.join("nothing-here") }).to_string();
    let (mut h, _c) = shell(Some(gone));
    assert!(h.state_mut().execute("view.project"));
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Cannot read this folder").next().is_some());
}

#[test]
fn without_a_folder_the_project_commands_show_the_panel_that_offers_one() {
    let (mut h, _c) = shell(None);
    assert!(!h.state_mut().execute("file.close_folder"), "nothing to close");
    for command in ["project.validate", "project.find_in_schemas"] {
        h.state_mut().set_panel_visible(Panel::Project, false);
        assert!(h.state_mut().execute(command));
        h.run_steps(3);
        assert!(h.state().panel_visible(Panel::Project) && h.query_by_label("Open Folder…").is_some(), "{command}");
        assert!(h.state().status.contains("Open a folder first"), "{command}");
    }
}
