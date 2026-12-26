//! Small windows and narrow panes in the real shell: nothing is cut off or out of reach.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

const INVOICE: &str = r#"<Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2" xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"><cbc:CustomizationID>urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0</cbc:CustomizationID><cbc:ID>1</cbc:ID></Invoice>"#;
/// The three chips of the invoice's header, from the left.
const CHIPS: [&str; 3] = ["XSD · UBL 2.1 Invoice", "XRechnung 3.0 · Invoice", "Well-formed"];

/// A window of `size`; the smallest the app allows is 820 × 520.
fn shell(width: f32, height: f32) -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(width, height)).with_step_dt(0.05).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn open(h: &mut Harness<'static, XmlCraftApp>, dir: &std::path::Path, name: &str, text: &str, ready: impl Fn(&XmlCraftApp) -> bool) {
    std::fs::write(dir.join(name), text).expect("writes");
    assert!(h.state_mut().open_path(&dir.join(name)));
    let started = Instant::now();
    while !ready(h.state()) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {name}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(4);
}

fn invoice(width: f32, height: f32, dir: &std::path::Path) -> Harness<'static, XmlCraftApp> {
    let mut h = shell(width, height);
    open(&mut h, dir, "invoice.xml", INVOICE, |app| app.has_grammar() && app.problems().is_some());
    h.state_mut().set_panel_visible(Panel::EInvoice, true);
    h.run_steps(8);
    h
}

#[test]
fn the_header_chips_are_shortened_in_a_narrow_editor_and_never_cut_off() {
    let dir = tempfile::tempdir().expect("dir");
    let wide = invoice(1440.0, 900.0, dir.path());
    let full = CHIPS.map(|chip| wide.get_by_label(chip).rect().width());
    let mut h = invoice(820.0, 520.0, dir.path());
    // The editor column lies between the left panes and the E-Rechnung tool window.
    let left = h.get_by_label("Close Outline").rect().right();
    let right = h.get_by_label("Close E-Rechnung").rect().right();
    let narrow = CHIPS.map(|chip| h.get_by_label(chip).rect());
    for (chip, rect) in CHIPS.iter().zip(narrow) {
        assert!(rect.left() >= left && rect.right() <= right, "{chip} at {rect:?} leaves the editor column {left}..{right}");
    }
    assert!(narrow[0].width() < full[0] && narrow[1].width() < full[1], "shortened: {narrow:?} of {full:?}");
    // What is cut off is read on hover.
    h.get_by_label(CHIPS[1]).hover();
    h.run_steps(30);
    assert!(h.query_by_label_contains("XRechnung 3.0 · Invoice\n").is_some(), "the whole label is in the tooltip");
}

#[test]
fn a_dialog_never_reaches_past_a_low_window_and_its_footer_follows_its_content() {
    for (width, height) in [(820.0, 520.0), (1440.0, 900.0)] {
        let mut h = shell(width, height);
        assert!(h.state_mut().execute("app.preferences"));
        h.run_steps(8);
        let title = h.get_by_label("Preferences").rect();
        let done = h.get_by_label("Done").rect();
        assert!(title.top() >= 0.0 && done.bottom() <= height, "{width}x{height}: title {title:?}, Done {done:?}");
        if height > 800.0 {
            let last = h.get_by_label("Soft wrap long lines").rect();
            assert!(done.top() - last.bottom() < 120.0, "Done follows the last setting: {last:?}, {done:?}");
        }
    }
}

#[test]
fn a_dialog_stays_where_it_is_when_what_is_in_it_gets_shorter() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(1440.0, 900.0);
    open(&mut h, dir.path(), "a.xml", "<a/>", |app| app.problems().is_some());
    assert!(h.state_mut().execute("xml.assign_schema"));
    h.run_steps(8);
    h.get_by_label("Browse bundled schemas…").click();
    h.run_steps(8);
    let at = |h: &Harness<'static, XmlCraftApp>| (h.get_by_label("Assign Schema").rect().top(), h.get_by_label("Assign").rect().top());
    let before = at(&h);
    // Filtering leaves one row of the list.
    h.get_by_label("Filter the bundled schemas").focus();
    h.run_steps(1);
    h.get_by_label("Filter the bundled schemas").type_text("xhtml1-strict");
    h.run_steps(8);
    assert_eq!(at(&h), before, "neither the dialog nor its button moved");
    // Opened again it is as high as what is in it: nothing is kept from the last time.
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.state_mut().execute("xml.assign_schema"));
    h.run_steps(8);
    assert!(at(&h).0 > before.0, "a shorter dialog starts lower: {:?} against {before:?}", at(&h));
}

#[test]
fn every_tool_on_the_rail_can_be_reached_in_a_low_window() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(820.0, 520.0);
    open(&mut h, dir.path(), "a.xml", "<a/>", |app| app.problems().is_some());
    // A plain document has no use for XBRL: the rail keeps it behind More.
    assert!(h.query_by_label("Toggle XBRL").is_none());
    h.get_by_label("Show More Tools").scroll_to_me();
    h.run_steps(30);
    h.get_by_label("Show More Tools").click();
    h.run_steps(6);
    h.get_by_label("Toggle XBRL").scroll_to_me();
    h.run_steps(30);
    let tool = h.get_by_label("Toggle XBRL").rect();
    let foot = h.get_by_label("Open Preferences").rect();
    assert!(tool.bottom() <= foot.top(), "the last tool {tool:?} is under the foot {foot:?}");
    h.get_by_label("Toggle XBRL").click();
    h.run_steps(6);
    assert_eq!(h.get_by_label("Toggle XBRL").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "and can be opened");
}

#[test]
fn a_file_with_no_place_for_a_schema_offers_no_button_for_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(1280.0, 800.0);
    open(&mut h, dir.path(), "log.jsonl", "{\"a\": 1}\n{\"a\": 2}\n", |app| app.problems().is_some());
    assert_eq!(h.get_by_label("No schema").accesskit_node().role(), egui::accesskit::Role::Label);
    // A page and a query have no schema at all, and `<!DOCTYPE html>` is no DTD.
    for (name, text) in [("p.html", "<!DOCTYPE html>\n<html><body/></html>"), ("q.xq", "1 + 1")] {
        open(&mut h, dir.path(), name, text, |app| app.problems().is_some());
        assert!(h.query_by_label("No schema").is_none(), "{name}");
        assert!(h.query_by_label_contains("DTD · ").is_none(), "{name}");
    }
}
