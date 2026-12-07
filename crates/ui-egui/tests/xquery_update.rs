//! An updating XQuery in the Query tool's XQuery tab, in the real shell: Run becomes Preview changes, the changes are listed with
//! their places and excerpts (a click selects the place), Apply makes them as one edit of the document, and one Undo takes them
//! all back.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

const DOC: &str = "<shop>\n  <item n=\"2\">Pear</item>\n  <item n=\"1\">Apple</item>\n</shop>\n";

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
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

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, text: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(text).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {text:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let text = doc.editor().text();
    let s = doc.editor().selections()[0];
    text.get(s.start().min(s.end())..s.start().max(s.end())).unwrap_or_default().to_owned()
}

#[test]
fn an_updating_query_is_previewed_applied_in_one_step_and_undone_in_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "shop.xml", DOC));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query")
        .type_text("for $i in //item return rename node $i as 'fruit', insert node <item n=\"3\">Fig</item> after //item[last()]");
    h.run_steps(3);
    // Run is Preview changes for an updating query
    assert!(h.query_by_label("Run").is_none(), "an updating query is not run");
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "3 changes.");
    assert!(h.query_by_label_contains("rename  /shop[1]/item[1]  item n=\"2\">Pear</item  →  fruit n=\"2\">Pear</fruit").is_some());
    assert!(h.query_by_label_contains("insertAfter  /shop[1]/item[2]  ∅  →  ⏎  <item n=\"3\">Fig</item>").is_some());
    assert_eq!(text(&h), DOC, "a preview changes nothing");
    // a click selects the place of a change
    h.get_by_label_contains("rename  /shop[1]/item[2]").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "item n=\"1\">Apple</item");
    // Apply: one edit
    h.get_by_label("Apply changes").click();
    h.run_steps(3);
    let after = "<shop>\n  <fruit n=\"2\">Pear</fruit>\n  <fruit n=\"1\">Apple</fruit>\n  <item n=\"3\">Fig</item>\n</shop>\n";
    assert_eq!(text(&h), after);
    assert!(h.query_all_by_label_contains("Applied 3 changes to shop.xml").next().is_some(), "it says what it did");
    // one Undo takes it all back
    assert!(h.state_mut().execute("edit.undo"));
    h.run_steps(2);
    assert_eq!(text(&h), DOC, "one undo step");
    assert!(h.state_mut().execute("edit.redo"));
    h.run_steps(2);
    assert_eq!(text(&h), after, "and one redo step");
}

#[test]
fn a_stale_preview_is_not_applied_and_errors_are_said() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "shop.xml", DOC));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text("delete node //item[1]");
    h.run_steps(3);
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "1 change.");
    // the document changes: the preview is stale, Apply does nothing
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.editor_mut().apply_edits(&[xmlcraft_text::Edit::insert(0, "<!--x-->")]);
    }
    h.run_steps(3);
    wait_for(&mut h, "The query, its variables or the document changed");
    h.get_by_label("Apply changes").click();
    h.run_steps(2);
    assert!(text(&h).contains("Pear"), "nothing deleted");
    // so is one whose query changed since: Apply does nothing
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "1 change.");
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text(" ");
    h.run_steps(3);
    wait_for(&mut h, "The query, its variables or the document changed");
    h.get_by_label("Apply changes").click();
    h.run_steps(2);
    assert!(text(&h).contains("Pear"), "nothing deleted");
    // an error of the Update Facility is said with its code
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text(", rename node //item[1] as 'a', rename node //item[1] as 'b'");
    h.run_steps(3);
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "XUDY0015");
}

#[test]
fn a_query_is_read_with_the_prefixes_of_the_documents_root() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "p.xml", "<r xmlns:p=\"urn:p\"><p:a/></r>\n"));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text("rename node /r/p:a as 'b'");
    h.run_steps(3);
    // (`p` is bound only by the document's root: the run has it, and so has the reading that makes Run Preview changes.)
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "1 change.");
    h.get_by_label("Apply changes").click();
    h.run_steps(3);
    assert_eq!(text(&h), "<r xmlns:p=\"urn:p\"><b/></r>\n");
}

#[test]
fn a_preview_is_not_applied_to_a_document_that_is_no_longer_xml() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "shop.xml", DOC));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text("delete node //item[1]");
    h.run_steps(3);
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "1 change.");
    // saved as an XQuery file, its text and version unchanged: it is a query now, not the document previewed
    let version = h.state().session.active_document().expect("shown").editor().version();
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.mark_saved(dir.path().join("shop.xq"), None);
    }
    assert_eq!(h.state().session.active_document().expect("shown").editor().version(), version);
    h.run_steps(3);
    if let Some(apply) = h.query_by_label("Apply changes") {
        apply.click();
    }
    h.run_steps(2);
    assert_eq!(text(&h), DOC, "nothing deleted");
}

#[test]
fn a_long_excerpt_is_elided_and_given_in_full_on_hover() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let doc = format!("<r><a v=\"{}TAIL\"/></r>\n", "a".repeat(100));
    open(&mut h, &file(dir.path(), "long.xml", &doc));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text("replace value of node /r/a/@v with 'x'");
    h.run_steps(3);
    h.get_by_label("Preview changes").click();
    wait_for(&mut h, "1 change.");
    // (wider than the panel: the row is elided, and the tooltip, on hover, gives the excerpt whole, before above after)
    h.get_by_label_contains("replaceValue").hover();
    let started = Instant::now();
    let tail = || egui_kittest::kittest::by().include_labels().predicate(|n| n.value().is_some_and(|v| v.contains("aaaaTAIL\n→\nx")));
    while h.query(tail()).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the tooltip");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}
