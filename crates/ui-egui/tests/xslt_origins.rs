//! XSLT back-mapping in the real shell: a mapped transformation, the card of the XSLT tab and the places marked in the result, the
//! stylesheet and the source.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::XmlCraftApp;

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

const XSL: &str = "<xsl:stylesheet version=\"3.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\">\n<xsl:template match=\"/doc\"><out>\n<xsl:for-each select=\"item\"><i><xsl:value-of select=\".\"/></i></xsl:for-each>\n</out></xsl:template>\n</xsl:stylesheet>\n";
const DOC: &str = "<doc><item>a</item><item>b</item></doc>";

fn text(h: &Harness<'static, XmlCraftApp>) -> (String, String) {
    let doc = h.state().session.active_document().expect("shown");
    (doc.name().to_owned(), doc.editor().text())
}

fn show(h: &mut Harness<'static, XmlCraftApp>, name: &str) {
    let index = h.state().session.documents().iter().position(|d| d.name() == name).expect("open");
    h.state_mut().session.set_active(Some(index));
    h.run_steps(3);
}

fn caret(h: &mut Harness<'static, XmlCraftApp>, at: usize) {
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(at, at);
    h.run_steps(3);
}

fn marked(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    let (_, text) = text(h);
    h.state().marked_origins().into_iter().map(|r: Range<usize>| text[r].to_owned()).collect()
}

fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let s = doc.editor().selections()[doc.editor().primary_index()];
    doc.editor().text()[s.anchor.min(s.head)..s.anchor.max(s.head)].to_owned()
}

#[test]
fn a_click_in_the_result_shows_the_instruction_and_the_source_and_back() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "style.xsl", XSL));
    open(&mut h, &file(dir.path(), "d.xml", DOC));
    assert!(h.state_mut().execute("xml.transform"));
    h.run_steps(3);
    h.get_by_label("Keep where the result came from").click();
    h.run_steps(2);
    h.get_by_label("Transform").click();
    let started = Instant::now();
    while text(&h).0 != "d-result.xml" {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the result: {}", h.state().status);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
    assert!(h.query_by_label("Where it came from").is_some(), "the card is up");
    let result = text(&h).1;
    assert!(marked(&h).is_empty(), "nothing is looked at yet");

    // The caret in the `b` of the result.
    caret(&mut h, result.find(">b<").expect("b") + 1);
    assert_eq!(marked(&h), ["b"]);
    assert!(h.query_by_label("xsl:value-of select=\".\"").is_some(), "the instruction is said");

    // The instruction: its start tag, in the stylesheet.
    h.get_by_label("Show the instruction").click();
    h.run_steps(4);
    assert_eq!(text(&h).0, "style.xsl");
    assert_eq!(selected(&h), "<xsl:value-of select=\".\"/>");
    assert_eq!(marked(&h), ["<xsl:value-of select=\".\"/>"]);

    // The source node: the second item.
    h.get_by_label("Show the source node").click();
    h.run_steps(4);
    assert_eq!(text(&h).0, "d.xml");
    assert_eq!(selected(&h), "<item>");
    assert_eq!(marked(&h), ["<item>b</item>"]);

    // The reverse: the caret in the first item of the source, then its places in the result.
    caret(&mut h, DOC.find(">a<").expect("a") + 1);
    assert_eq!(marked(&h), ["<item>a</item>"]);
    assert!(h.query_by_label("Places written: 2").is_some(), "the <i> and its text");
    show(&mut h, "d-result.xml");
    assert_eq!(marked(&h), ["<i>a</i>"]);

    // And from the stylesheet: the for-each and what is in it.
    show(&mut h, "style.xsl");
    caret(&mut h, XSL.find("xsl:for-each").expect("for-each") + 2);
    assert_eq!(marked(&h), ["<xsl:for-each select=\"item\">"]);
    show(&mut h, "d-result.xml");
    assert_eq!(marked(&h), ["<i>a</i>", "<i>b</i>"]);

    // An edited result is not followed any more.
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().load("<changed/>");
    h.run_steps(3);
    assert!(marked(&h).is_empty());
    assert!(h.query_by_label_contains("was changed since the transformation").is_some());

    // Forgotten: no card.
    h.get_by_label("Forget where the result came from").click();
    h.run_steps(3);
    assert!(h.query_by_label("Where it came from").is_none());
}

#[test]
fn an_html_result_is_followed_too() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let sheet = XSL
        .replace("<xsl:template", "<xsl:output method=\"html\"/><xsl:template")
        .replace("<out>", "<html><body>")
        .replace("</out>", "</body></html>");
    open(&mut h, &file(dir.path(), "style.xsl", &sheet));
    open(&mut h, &file(dir.path(), "d.xml", DOC));
    assert!(h.state_mut().execute("xml.transform"));
    h.run_steps(3);
    h.get_by_label("Keep where the result came from").click();
    h.run_steps(2);
    h.get_by_label("Transform").click();
    let started = Instant::now();
    while text(&h).0 != "d-result.html" {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the result: {}", h.state().status);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
    let result = text(&h).1;
    caret(&mut h, result.find(">a<").expect("a") + 1);
    assert_eq!(marked(&h), ["a"], "{result}");
    assert!(h.query_by_label("Where it came from").is_some());
}
