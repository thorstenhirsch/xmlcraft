//! What the operating system asks of the app (macOS Apple events): files to open, and a quit. The requests are handed over here as the
//! app binary does it, and the window commands the app answers with are looked at.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use egui::{ViewportCommand, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::{OsRequest, XmlCraftApp};

type Queue = Rc<RefCell<Vec<OsRequest>>>;

fn shell() -> (Harness<'static, XmlCraftApp>, Queue) {
    let queue = Queue::default();
    let source = Rc::clone(&queue);
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_eframe(move |cc| {
        let mut app = XmlCraftApp::new(cc);
        app.set_os_requests(move || std::mem::take(&mut *source.borrow_mut()));
        app
    });
    h.run_steps(4);
    (h, queue)
}

/// Hand over `request` and run the frame that takes it; the commands that frame gave the window.
fn ask(h: &mut Harness<'static, XmlCraftApp>, queue: &Queue, request: OsRequest) -> Vec<ViewportCommand> {
    queue.borrow_mut().push(request);
    h.step();
    let commands = h.output().viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default();
    h.run_steps(3);
    commands
}

/// What the window system does with `ViewportCommand::Close`: the next frame sees a close request. The commands of that frame.
fn close_requested(h: &mut Harness<'static, XmlCraftApp>) -> Vec<ViewportCommand> {
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    h.step();
    let commands = h.output().viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default();
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
    h.run_steps(3);
    commands
}

fn file(dir: &std::path::Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn names(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    h.state().session.documents().iter().map(|d| d.name().to_owned()).collect()
}

#[test]
fn files_the_system_hands_over_open_in_tabs_and_the_window_comes_forward() {
    let dir = tempfile::tempdir().expect("dir");
    let (a, b) = (file(dir.path(), "a.xml", "<a/>"), file(dir.path(), "b.xml", "<b/>"));
    let (mut h, queue) = shell();
    let commands = ask(&mut h, &queue, OsRequest::Open(vec![a.clone(), b]));
    assert_eq!(names(&h), ["a.xml", "b.xml"]);
    assert!(commands.contains(&ViewportCommand::Minimized(false)) && commands.contains(&ViewportCommand::Focus), "{commands:?}");
    // One that is open already is shown, not opened twice.
    ask(&mut h, &queue, OsRequest::Open(vec![a]));
    assert_eq!(names(&h), ["a.xml", "b.xml"]);
    assert_eq!(h.state().session.active_document().map(|d| d.name().to_owned()).as_deref(), Some("a.xml"));
}

#[test]
fn a_file_the_system_hands_over_that_cannot_be_opened_is_reported() {
    let dir = tempfile::tempdir().expect("dir");
    let good = file(dir.path(), "good.xml", "<a/>");
    let (mut h, queue) = shell();
    ask(&mut h, &queue, OsRequest::Open(vec![dir.path().join("missing.xml"), good]));
    assert_eq!(names(&h), ["good.xml"]);
    assert!(h.query_by_label("Couldn't open the file").is_some());
}

#[test]
fn a_quit_from_the_system_asks_about_unsaved_changes() {
    let (mut h, queue) = shell();
    h.state_mut().session.open(Some("/x/a.xml".into()), b"<a/>", None).expect("opens");
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().type_text("x");
    h.run_steps(2);
    // The quit asks the window to close, as ⌘Q and the close button do...
    let commands = ask(&mut h, &queue, OsRequest::Quit);
    assert!(commands.contains(&ViewportCommand::Close), "{commands:?}");
    // ...and the close is stopped, the window shown, and the question asked.
    let commands = close_requested(&mut h);
    assert!(commands.contains(&ViewportCommand::CancelClose), "{commands:?}");
    for shown in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
        assert!(commands.contains(&shown), "{shown:?} in {commands:?}");
    }
    assert!(h.query_by_label("Save changes to a.xml?").is_some());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["a.xml"], "the document and its changes are still there");
    assert!(h.state().session.documents().iter().all(xmlcraft_engine::Document::is_dirty));
}

#[test]
fn a_quit_from_the_system_with_nothing_unsaved_is_not_held_up() {
    let (mut h, queue) = shell();
    h.state_mut().session.open(Some("/x/a.xml".into()), b"<a/>", None).expect("opens");
    // (The close request itself is not fed back here: on macOS the app would then ask the system to end the test process.)
    let commands = ask(&mut h, &queue, OsRequest::Quit);
    assert!(commands.contains(&ViewportCommand::Close), "{commands:?}");
    assert!(h.query_by_label("Save changes to a.xml?").is_none());
}

/// What macOS does to a file each time it is opened from Finder: it writes an attribute, which moves the inode's change time and nothing
/// else. Setting the permissions the file has does the same.
#[cfg(unix)]
fn touch_attributes(path: &std::path::Path) {
    // The inode change time has a coarse clock on some systems: let it tick.
    std::thread::sleep(std::time::Duration::from_millis(30));
    std::fs::set_permissions(path, std::fs::metadata(path).expect("stats").permissions()).expect("sets");
}

#[cfg(unix)]
#[test]
fn a_file_the_system_opens_is_not_taken_to_have_changed() {
    let dir = tempfile::tempdir().expect("dir");
    let a = file(dir.path(), "a.xml", "<a/>");
    let (mut h, queue) = shell();
    ask(&mut h, &queue, OsRequest::Open(vec![a.clone()]));
    // Not reloaded when it has no edits...
    touch_attributes(&a);
    h.state_mut().check_disk_changes();
    h.run_steps(3);
    assert!(!h.state().status.contains("Reloaded"), "{}", h.state().status);
    // ...not asked about when it has, after the same file is opened again...
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().type_text("x ");
    touch_attributes(&a);
    ask(&mut h, &queue, OsRequest::Open(vec![a.clone()]));
    h.state_mut().check_disk_changes();
    h.run_steps(3);
    assert!(h.query_by_label("a.xml changed on disk").is_none());
    // ...and saving does not ask either.
    touch_attributes(&a);
    assert!(h.state_mut().execute("file.save"));
    h.run_steps(3);
    assert!(h.query_by_label("a.xml changed on disk").is_none());
    assert_eq!(std::fs::read_to_string(&a).expect("reads"), "x <a/>");
    // A change of the bytes is still one.
    std::fs::write(&a, "<b/>").expect("writes");
    h.state_mut().check_disk_changes();
    h.run_steps(3);
    assert!(h.state().status.contains("Reloaded"), "{}", h.state().status);
}
