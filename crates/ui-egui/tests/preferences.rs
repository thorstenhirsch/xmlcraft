//! The Preferences window: the settings the app keeps, changed in one place. The network is a mock.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_resolve::{Conditions, FetchError, FetchLimits, FetchOutcome, Fetched, FixedClock, MemoryCache};
use xmlcraft_ui_egui::theme::ThemePreference;
use xmlcraft_ui_egui::{Network, XmlCraftApp};

const SCHEMA: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"n\" type=\"xs:int\"/></xs:schema>";
const DOCUMENT: &str = "<n xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"http://schemas.test/n.xsd\">7</n>";

#[derive(Default)]
struct Web {
    asked: Mutex<usize>,
}

impl xmlcraft_resolve::Fetcher for Web {
    fn fetch(&self, url: &str, _: &Conditions, _: &FetchLimits) -> Result<FetchOutcome, FetchError> {
        *self.asked.lock().expect("lock") += 1;
        if url.ends_with("schemas.test/n.xsd") {
            Ok(FetchOutcome::Fresh(Fetched { body: SCHEMA.as_bytes().to_vec(), final_url: url.to_owned(), etag: None, last_modified: None }))
        } else {
            Err(FetchError::Status(404))
        }
    }
}

fn shell(web: &Arc<Web>) -> Harness<'static, XmlCraftApp> {
    let network = Network::new(Some(web.clone()), Some(Arc::new(MemoryCache::new())), Arc::new(FixedClock(1_000)));
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(move |cc| XmlCraftApp::with_network(cc, network.clone()));
    h.run_steps(4);
    h
}

fn open_preferences(h: &mut Harness<'static, XmlCraftApp>) {
    assert!(h.state_mut().execute("app.preferences"));
    h.run_steps(3);
}

fn page_of(h: &mut Harness<'static, XmlCraftApp>, page: &str) {
    h.get_by_label(page).click();
    h.run_steps(3);
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

#[test]
fn the_window_opens_from_the_edit_menu_command_and_done_closes_it() {
    let mut h = shell(&Arc::new(Web::default()));
    open_preferences(&mut h);
    assert!(h.query_by_label("Preferences").is_some());
    for (page, shows) in [("Appearance", "Theme"), ("Editing", "Validate while typing"), ("Schemas", "Add Catalog\u{2026}")] {
        page_of(&mut h, page);
        // (The label of a row is painted, not a widget: its control is what is looked for.)
        let shown = if shows == "Theme" { "Dark" } else { shows };
        assert!(h.query_by_label(shown).is_some(), "{page}: {shows}");
    }
    h.get_by_label("Done").click();
    h.run_steps(3);
    assert!(h.query_by_label("Schemas").is_none(), "closed");
}

#[test]
fn the_theme_the_size_and_the_switches_change_at_once() {
    let mut h = shell(&Arc::new(Web::default()));
    open_preferences(&mut h);
    h.get_by_label("Dark").click();
    h.run_steps(2);
    assert_eq!(h.state().theme_preference, ThemePreference::Dark);
    h.get_by_label("Zoom In").click();
    h.run_steps(2);
    assert!((h.state().editor_zoom() - 1.1).abs() < 1e-4);
    h.get_by_label("Actual Size").click();
    h.run_steps(2);
    assert_eq!(h.state().editor_zoom(), 1.0);
    assert_eq!(h.state().command_checked("xml.validate_typing"), Some(true));
    page_of(&mut h, "Editing");
    h.get_by_label("Validate while typing").click();
    h.run_steps(2);
    assert_eq!(h.state().command_checked("xml.validate_typing"), Some(false));
    assert!(h.query_by_label("Downloads").is_none(), "there is no switch for downloading");
}

#[test]
fn the_downloads_are_counted_and_can_be_deleted() {
    let dir = tempfile::tempdir().expect("dir");
    let web = Arc::new(Web::default());
    let mut h = shell(&web);
    open_preferences(&mut h);
    page_of(&mut h, "Schemas");
    assert!(h.query_by_label_contains("0 files").is_some());
    assert!(h.get_by_label("Clear Cache").accesskit_node().is_disabled(), "nothing to delete");
    h.state_mut().session.open(Some(file(dir.path(), "n.xml", DOCUMENT)), DOCUMENT.as_bytes(), None).expect("opens");
    // The cache is written by the worker after the fetch: wait for the window to say so, not for the fetch to start.
    let started = Instant::now();
    while h.query_by_label_contains("1 file,").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the cache to hold the schema");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.get_by_label("Clear Cache").click();
    h.run_steps(3);
    // (The document asks for its schema again, so the cache may hold it again by now: the message is what says it was cleared.)
    assert!(h.state().status.contains("Deleted 1 downloaded file"), "{}", h.state().status);
}

#[test]
fn the_size_of_the_download_cache_is_chosen_here_and_kept_with_it() {
    use xmlcraft_platform::disk_cache::DiskCache;
    use xmlcraft_resolve::ResourceCache;

    let dir = tempfile::tempdir().expect("dir");
    let network = Network::new(None, Some(Arc::new(DiskCache::new(dir.path()))), Arc::new(FixedClock(1_000)));
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(move |cc| XmlCraftApp::with_network(cc, network.clone()));
    h.run_steps(4);
    open_preferences(&mut h);
    page_of(&mut h, "Schemas");
    h.get_by_label("1 GB").click();
    h.run_steps(3);
    assert_eq!(DiskCache::new(dir.path()).max_bytes(), Some(1024 * 1024 * 1024));
}

#[test]
fn a_catalog_is_added_listed_kept_once_and_removed() {
    let mut h = shell(&Arc::new(Web::default()));
    h.state_mut().add_user_catalog("/x/catalog.xml");
    h.state_mut().add_user_catalog("/x/catalog.xml");
    h.state_mut().add_user_catalog("  ");
    assert_eq!(h.state().user_catalogs(), ["/x/catalog.xml"], "twice is once, nothing is nothing");
    open_preferences(&mut h);
    page_of(&mut h, "Schemas");
    assert!(h.query_by_label("/x/catalog.xml").is_some(), "the path is listed");
    h.get_by_label("Remove /x/catalog.xml").click();
    h.run_steps(3);
    assert!(h.state().user_catalogs().is_empty());
    h.state_mut().remove_user_catalog(5);
    assert!(h.query_by_label("Add Catalog…").is_some());
}

#[test]
fn a_catalog_path_is_kept_exactly_as_it_was_chosen() {
    let mut h = shell(&Arc::new(Web::default()));
    h.state_mut().add_user_catalog(" /x/c.xml ");
    h.state_mut().add_user_catalog("/x/c.xml");
    assert_eq!(h.state().user_catalogs(), [" /x/c.xml ", "/x/c.xml"], "a file name may begin or end with a space");
    h.state_mut().add_user_catalog("   ");
    assert_eq!(h.state().user_catalogs().len(), 2, "but nothing is not a path");
}

#[test]
fn the_editors_preferences_are_chosen_here_kept_and_followed() {
    let mut h = shell(&Arc::new(Web::default()));
    open_preferences(&mut h);
    page_of(&mut h, "Editing");
    for choice in ["4 spaces", "8 columns", "CRLF", "Write end tags", "After 2 s"] {
        h.get_by_label(choice).click();
        h.run_steps(2);
    }
    page_of(&mut h, "Schemas");
    h.get_by_label("Download schemas from this computer and the local network").click();
    h.run_steps(2);
    let chosen = h.state().session.editor_preferences().clone();
    assert_eq!((chosen.use_tabs, chosen.indent_size, chosen.tab_width, chosen.auto_close, chosen.auto_pair), (false, 4, 8, false, true));
    h.get_by_label("Done").click();
    h.run_steps(3);
    // A new document is written and indented that way; typing writes no end tag.
    assert!(h.state_mut().execute("file.new"));
    h.run_steps(2);
    let doc = h.state_mut().session.active_document_mut().expect("shown");
    doc.editor_mut().type_input("<");
    doc.editor_mut().paste("a");
    doc.editor_mut().type_input(">");
    doc.editor_mut().insert_newline();
    assert_eq!(doc.to_bytes().expect("encodes"), b"<a>\r\n    ", "CRLF, one level of four spaces, no end tag");
    assert_eq!(doc.editor().settings().indent_size, 4);
}

#[test]
fn a_shortcut_is_chosen_on_the_keyboard_page_and_works() {
    let web = Arc::new(Web::default());
    let mut h = shell(&web);
    assert!(h.state_mut().execute("app.keyboard_shortcuts"));
    h.run_steps(4);
    h.get_by_label("Filter commands").focus();
    h.run_steps(2);
    h.get_by_label("Filter commands").type_text("New");
    h.run_steps(4);
    let new = h.get_by_label_contains("Shortcut of New:");
    new.click();
    h.run_steps(3);
    // A letter by itself is refused, with the reason; the recording goes on.
    h.key_press(egui::Key::U);
    h.run_steps(3);
    assert!(h.query_by_label_contains("the key alone types").is_some());
    let chord = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    h.key_press_modifiers(chord, egui::Key::U);
    h.run_steps(3);
    h.get_by_label("Done").click();
    h.run_steps(3);
    let before = h.state().tabs().len();
    h.key_press_modifiers(chord, egui::Key::U);
    h.run_steps(3);
    assert_eq!(h.state().tabs().len(), before + 1, "the new keys make a new document");
}
