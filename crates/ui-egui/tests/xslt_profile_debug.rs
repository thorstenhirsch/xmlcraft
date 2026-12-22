//! The Profile and Debug modes of the Query tool's XSLT tab in the real shell: the template rules and the hot parts of a profile
//! listed and a row selected in the stylesheet, and a debugging session stepped through the stylesheet and stopped.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::XmlCraftApp;

const SHOP: &str = "<shop><item><price>20</price><name>a</name></item><item><price>5</price><name>b</name></item><item><price>30</price><name>c</name></item></shop>";
const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:param name="min" select="10"/>
  <xsl:template match="/">
    <out><xsl:apply-templates select="shop/item[price &gt; $min]"/></out>
  </xsl:template>
  <xsl:template match="item">
    <x><xsl:value-of select="upper-case(name)"/></x>
  </xsl:template>
</xsl:stylesheet>"#;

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

/// The document and the stylesheet opened, the stylesheet shown, the XSLT tab open with the document chosen.
fn open_sheet(h: &mut Harness<'static, XmlCraftApp>, dir: &Path) {
    assert!(h.state_mut().open_path(&file(dir, "shop.xml", SHOP)));
    assert!(h.state_mut().open_path(&file(dir, "shop.xsl", SHEET)));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.state_mut().execute("xml.transform"));
    h.run_steps(3);
}

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, text: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(text).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {text:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let text = doc.editor().text();
    let s = doc.editor().selections()[0];
    text.get(s.start()..s.end()).unwrap_or_default().to_owned()
}

#[test]
fn a_profile_lists_the_template_rules_and_parts_and_a_click_selects_the_place_in_the_stylesheet() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_sheet(&mut h, dir.path());
    h.get_by_label("Profile").click();
    h.run_steps(2);
    h.get_by_label("Profile the transformation").click();
    wait_for(&mut h, "6: match=\"item\"  2 hits");
    assert!(h.query_by_label_contains("3: match=\"/\"  1 hits").is_some(), "the rule for the document, applied once");
    assert!(h.query_by_label_contains("4: price &gt; $min  3 hits").is_some(), "the predicate, tested on each item");
    // The rows are asked to act by themselves: a click at a row's place on screen missed one on a Windows runner.
    h.get_by_label_contains("6: match=\"item\"  2 hits").click_accesskit();
    h.run_steps(3);
    assert_eq!(selected(&h), "<xsl:template match=\"item\">", "the rule's start tag is selected in the stylesheet");
    h.get_by_label_contains("4: price &gt; $min  3 hits").click_accesskit();
    h.run_steps(3);
    assert_eq!(selected(&h), "price &gt; $min");
    h.get_by_label("Instructions").click();
    h.run_steps(2);
    h.get_by_label_contains("7: <x>  2 hits").click_accesskit();
    h.run_steps(3);
    assert_eq!(selected(&h), "<x>", "an instruction is listed and its start tag selected");
    assert!(h.query_by_label_contains("4: xsl:apply-templates select=\"shop/item[price > $min]\"  1 hits").is_some());
    assert!(h.state().session.documents().len() == 2, "a profile opens no result document");
}

#[test]
fn a_debugging_session_follows_the_run_in_the_stylesheet_and_stops() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_sheet(&mut h, dir.path());
    h.get_by_label("Debug").click();
    h.run_steps(2);
    h.get_by_label("Start debugging").click();
    wait_for(&mut h, "Paused, evaluating template match=\"/\"");
    assert!(h.query_by_label_contains("$min = xs:integer   10").is_some(), "the parameter is a variable");
    assert_eq!(selected(&h), "<xsl:template match=\"/\">", "the stop is selected in the stylesheet");
    // The status names the stop by its number, so a step is over when a different "Paused, …" is shown.
    let paused = |h: &Harness<'static, XmlCraftApp>| h.query_by_label_contains("Paused,").and_then(|n| n.accesskit_node().value());
    let started = Instant::now();
    while h.query_by_label_contains("Paused, evaluating upper-case(name)").is_none() {
        assert!(started.elapsed() < Duration::from_secs(20), "stepping to the value-of");
        let before = paused(&h);
        h.get_by_label("Step into (F11)").click();
        let waited = Instant::now();
        loop {
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(5));
            let now = paused(&h);
            if (now.is_some() && now != before) || waited.elapsed() > Duration::from_secs(5) {
                break;
            }
        }
    }
    h.run_steps(2);
    assert_eq!(selected(&h), "upper-case(name)");
    assert!(h.query_by_label_contains("template match=\"item\" on /shop[1]/item[1]").is_some(), "the rule and the node it matched");
    assert!(h.query_by_label_contains("item 1 of 2: element item").is_some(), "the context is the matched node");
    h.get_by_label("Stop").click();
    wait_for(&mut h, "Stopped.");
    assert!(h.query_by_label("Start debugging").is_some(), "a new session can be started");
}
