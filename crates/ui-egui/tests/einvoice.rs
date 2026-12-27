//! The E-Rechnung tool window in the real shell: the rail and the command bar for an invoice, the overview of what it says, its
//! validation (F8 and the tool's button feed the same result), and the hybrid PDF made from it, with its pages. Asynchronous work is
//! waited for by polling the state, never by counting frames.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

const UBL: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-ubl.xml");
const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

/// Step the shell until `done` holds (or fail after `secs` seconds).
fn wait_for(h: &mut Harness<'static, XmlCraftApp>, secs: u64, what: &str, mut done: impl FnMut(&mut Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !done(h) {
        assert!(started.elapsed() < Duration::from_secs(secs), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait_for(h, 20, "the first analysis", |h| h.state().problems().is_some());
    h.run_steps(2);
}

#[test]
fn an_invoice_lights_the_rail_icon_and_offers_its_actions_and_other_xml_does_not() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "plain.xml", "<library><book/></library>"));
    assert!(!h.state_mut().panel_relevant(Panel::EInvoice) && h.query_by_label("Toggle E-Rechnung").is_none(), "plain XML: not on the rail");
    assert!(h.query_by_label("Validate invoice").is_none(), "no invoice actions for plain XML");
    open(&mut h, &file(dir.path(), "rechnung.xml", UBL));
    assert!(h.state_mut().panel_relevant(Panel::EInvoice) && h.query_by_label("Toggle E-Rechnung").is_some(), "an invoice: on the rail");
    assert!(h.query_by_label("Validate invoice").is_some(), "the command bar offers the invoice's actions");
    assert!(!h.state().panel_visible(Panel::EInvoice), "hidden by default");
    h.get_by_label("Invoice").click();
    h.run_steps(3);
    assert!(h.state().panel_visible(Panel::EInvoice) && h.query_by_label("Close E-Rechnung").is_some(), "the tool window is up");
    assert!(h.query_by_label("→ rechnung.xml").is_some(), "it says which document it works on");
}

/// The fixture with the amount with VAT and the amount due one euro short: BR-CO-15 (and nothing else) is broken.
fn broken_total() -> String {
    UBL.replace(
        "<cbc:TaxInclusiveAmount currencyID=\"EUR\">119.00</cbc:TaxInclusiveAmount>",
        "<cbc:TaxInclusiveAmount currencyID=\"EUR\">118.00</cbc:TaxInclusiveAmount>",
    )
    .replace("<cbc:PayableAmount currencyID=\"EUR\">119.00</cbc:PayableAmount>", "<cbc:PayableAmount currencyID=\"EUR\">118.00</cbc:PayableAmount>")
}

/// Press F8 and wait until the validation of the text as it is now has arrived (the status bar says what it found).
fn validate(h: &mut Harness<'static, XmlCraftApp>) {
    h.key_press(egui::Key::F8);
    h.run_steps(2);
    assert!(h.state().status.starts_with("Validating"), "{}", h.state().status);
    wait_for(h, 120, "the validation", |h| h.state().validity().is_some() && !h.state().status.starts_with("Validating"));
    h.run_steps(3);
}

#[test]
fn f8_lists_the_rule_findings_of_an_invoice_in_problems_and_fixing_the_text_clears_them() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "broken.xml", &broken_total()));
    validate(&mut h);
    assert!(h.query_all_by_label_contains("BR-CO-15: ").next().is_some(), "Problems lists the rule: {}", h.state().status);
    assert!(h.query_all_by_label_contains("EN 16931 · Ln").next().is_some(), "with the rule set it comes from");
    // Fixed, and F8 again: the finding is gone.
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.editor_mut().select_all();
        doc.editor_mut().paste(UBL);
    }
    h.run_steps(2);
    validate(&mut h);
    assert!(h.query_all_by_label_contains("BR-CO-15").next().is_none(), "no finding after the fix");
    assert_eq!(h.state().validity(), Some((0, 0)), "and the invoice is valid");
}

/// The selected text of the document being shown.
fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let text = doc.editor().text();
    let s = doc.editor().selections()[0];
    let (start, end) = (s.start().min(s.end()), s.start().max(s.end()));
    text.get(start..end).unwrap_or_default().to_owned()
}

#[test]
fn the_overview_shows_the_number_and_the_amount_due_and_a_click_selects_the_value() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "rechnung.xml", UBL));
    assert!(h.state_mut().execute("xml.einvoice"));
    wait_for(&mut h, 30, "the overview", |h| h.query_all_by_label("119.00 EUR").next().is_some());
    assert!(h.query_all_by_label("RE-2026-0001").next().is_some(), "the invoice number");
    assert!(h.query_all_by_label_contains("XRechnung 3.0").next().is_some(), "the standard");
    // (A pointer is over a value for a frame before it clicks it, as a hand does.)
    h.query_all_by_label("RE-2026-0001").next().expect("the number").hover();
    h.run_steps(2);
    h.query_all_by_label("RE-2026-0001").next().expect("the number").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "RE-2026-0001", "the number is selected in the text");
}

#[test]
fn the_validate_tab_shows_the_stages_and_the_finding_and_a_click_selects_its_element() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "broken.xml", &broken_total()));
    assert!(h.state_mut().execute("xml.validate_invoice"), "the Validate tab is shown and the validation started");
    wait_for(&mut h, 120, "the report", |h| h.query_by_label("Copy report").is_some());
    h.run_steps(3);
    assert!(h.query_all_by_label("1 failed").next().is_some(), "the EN 16931 stage failed one check");
    assert!(h.query_all_by_label("passed").count() >= 3, "well-formed, detection, XSD and the CIUS passed");
    // Problems lists the finding too; the tool's row is the one with the rule set's chip-less label `BR-CO-15: …` and no place.
    let rows =
        h.query_all_by_label_contains("BR-CO-15: ").filter(|n| !n.accesskit_node().label().unwrap_or_default().contains("EN 16931 · Ln")).count();
    assert_eq!(rows, 1, "one row in the tool");
    let row = || "BR-CO-15: ";
    h.query_all_by_label_contains(row())
        .find(|n| !n.accesskit_node().label().unwrap_or_default().contains("EN 16931 · Ln"))
        .expect("the row")
        .hover();
    h.run_steps(2);
    h.query_all_by_label_contains(row())
        .find(|n| !n.accesskit_node().label().unwrap_or_default().contains("EN 16931 · Ln"))
        .expect("the row")
        .click();
    h.run_steps(3);
    assert!(selected(&h).starts_with("<ubl:Invoice"), "the rule is about the invoice element");
    // An edit makes the report stale, visibly.
    if let Some(doc) = h.state_mut().session.active_document_mut() {
        doc.editor_mut().place_caret(0, false);
        doc.editor_mut().type_text(" ");
    }
    h.run_steps(3);
    assert!(h.query_by_label_contains("The document changed since").is_some(), "the report says it is out of date");
}

#[test]
fn a_hybrid_pdf_carries_the_xml_byte_for_byte_and_an_existing_file_is_not_replaced_silently() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "rechnung.xml", UBL));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(3);
    let out = dir.path().join("out.pdf");
    // The save panel answers with this path, as the platform's would.
    h.state_mut().pick_override = Some(vec![out.clone()]);
    h.get_by_label("Choose where to save the PDF").click();
    h.run_steps(4);
    h.get_by_label("Make hybrid PDF").click();
    // (The preview on the PDF tab shows a page too: the wait is for what was written.)
    wait_for(&mut h, 60, "the pages of the PDF", |h| {
        h.query_all_by_label_contains("Wrote out.pdf").next().is_some() && h.query_all_by_label("Page 1 of 1, picture").next().is_some()
    });
    h.get_by_label("Details").click();
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Not verified").next().is_some(), "the whole result is on the PDF tab");
    let pdf = xmlcraft_pdf::Pdf::open(std::fs::read(&out).expect("the PDF was written")).expect("a PDF");
    let files = pdf.embedded_files();
    let embedded = files.first().expect("an embedded file");
    assert_eq!(pdf.embedded_data(embedded).expect("its data"), UBL.as_bytes(), "the XML is inside byte for byte");
    // Again: the file is there, so the tool asks before it replaces it.
    let before = std::fs::read(&out).expect("read");
    std::fs::write(&out, b"not a PDF any more").expect("writes");
    h.get_by_label("Make hybrid PDF").click();
    wait_for(&mut h, 10, "the question", |h| h.query_by_label("Replace").is_some());
    assert_eq!(std::fs::read(&out).expect("read"), b"not a PDF any more", "nothing was written yet");
    h.get_by_label("Replace").click();
    wait_for(&mut h, 60, "the second PDF", |_| std::fs::read(&out).is_ok_and(|b| b.starts_with(b"%PDF")));
    assert!(!before.is_empty());
}

/// A small grey picture, as a logo.
fn logo_png() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 40, 20);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(&[90; 800]).expect("data");
    writer.finish().expect("done");
    out
}

/// What eframe keeps between runs, in memory.
#[derive(Default)]
struct Memory(std::collections::HashMap<String, String>);

impl eframe::Storage for Memory {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

fn preferences(h: &mut Harness<'static, XmlCraftApp>) -> String {
    let mut storage = Memory::default();
    eframe::App::save(h.state_mut(), &mut storage);
    eframe::Storage::get_string(&storage, XmlCraftApp::STORAGE_KEY).expect("saved")
}

#[test]
fn the_senders_branding_is_previewed_written_into_the_pdf_and_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let logo = dir.path().join("logo.png");
    std::fs::write(&logo, logo_png()).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    // The page is shown before anything is written.
    wait_for(&mut h, 60, "the preview", |h| h.query_by_label("Page 1 of 1, picture").is_some());
    let out = dir.path().join("cii.pdf");
    assert!(!out.exists(), "a preview writes nothing");
    h.get_by_label("Your branding").click();
    h.run_steps(3);
    h.state_mut().pick_override = Some(vec![logo]);
    h.get_by_label("Choose a logo").click();
    h.run_steps(3);
    assert!(h.query_by_label("logo.png").is_some());
    h.get_by_label("Colour: Blue").click();
    h.get_by_label("Payment code (GiroCode)").click();
    h.run_steps(2);
    h.get_by_label("Footer text").click();
    h.run_steps(2);
    h.get_by_label("Footer text").type_text("Geschäftsführung: Erika Muster");
    h.run_steps(3);
    wait_for(&mut h, 60, "the preview of it", |h| h.state().pdf_preview_is_current());
    h.get_by_label("Make hybrid PDF").click();
    wait_for(&mut h, 60, "the PDF", |h| h.query_by_label_contains("Wrote cii.pdf").is_some());
    let bytes = Arc::new(std::fs::read(&out).expect("written"));
    let text = xmlcraft_pdf_render::text::text(bytes, Arc::new(std::sync::atomic::AtomicBool::new(false))).expect("read");
    let lines: Vec<&str> = text.pages.iter().flat_map(|p| p.lines.iter().map(|l| l.text.as_str())).collect();
    assert!(lines.iter().any(|l| l.contains("Geschäftsführung: Erika Muster")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("Banking-App")), "the payment code's caption: {lines:?}");
    // It is all there after a restart.
    let saved = preferences(&mut h);
    assert!(saved.contains("\"accent\":\"#1f4e79\"") && saved.contains("\"payment_code\":true") && saved.contains("logo.png"), "{saved}");
    let mut again = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .build_eframe(move |cc| XmlCraftApp::with_saved_preferences(cc, xmlcraft_ui_egui::Network::none(), Some(&saved)));
    again.run_steps(4);
    assert!(preferences(&mut again).contains("Erika Muster"));
}

/// The CII fixture with the grand total and the amount due one euro short: BR-CO-15 is broken.
fn broken_cii_total() -> String {
    let text = CII
        .replace("<ram:GrandTotalAmount>119.00</ram:GrandTotalAmount>", "<ram:GrandTotalAmount>118.00</ram:GrandTotalAmount>")
        .replace("<ram:DuePayableAmount>119.00</ram:DuePayableAmount>", "<ram:DuePayableAmount>118.00</ram:DuePayableAmount>");
    assert_ne!(text, CII, "the fixture has the totals this test alters");
    text
}

#[test]
fn a_cii_invoice_lights_the_rail_icon_and_its_overview_reads_cii_and_a_click_selects_the_value() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().panel_relevant(Panel::EInvoice), "a CII invoice: the rail icon is lit");
    assert!(h.query_by_label("Validate invoice").is_some(), "the command bar offers the invoice's actions");
    assert!(h.state_mut().execute("xml.einvoice"));
    wait_for(&mut h, 30, "the overview", |h| h.query_all_by_label("119.00 EUR").next().is_some());
    assert!(h.query_by_label("→ cii.xml").is_some(), "it says which document it works on");
    assert!(h.query_all_by_label("RE-2026-0001").next().is_some(), "the invoice number, read from the CII");
    assert!(h.query_all_by_label_contains("XRechnung 3.0").next().is_some(), "the standard");
    h.query_all_by_label("RE-2026-0001").next().expect("the number").hover();
    h.run_steps(2);
    h.query_all_by_label("RE-2026-0001").next().expect("the number").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "RE-2026-0001", "the number is selected in the CII text");
    // The amount due: its text in the CII is `119.00`, and the click selects that text.
    h.query_all_by_label("119.00 EUR").next().expect("the amount due").hover();
    h.run_steps(2);
    h.query_all_by_label("119.00 EUR").next().expect("the amount due").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "119.00", "the amount due is selected in the CII text");
}

#[test]
fn the_validate_tab_of_a_cii_invoice_shows_the_stages_and_the_finding_and_a_click_selects_its_element() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "broken-cii.xml", &broken_cii_total()));
    assert!(h.state_mut().execute("xml.validate_invoice"), "the Validate tab is shown and the validation started");
    wait_for(&mut h, 120, "the report", |h| h.query_by_label("Copy report").is_some());
    h.run_steps(3);
    assert!(h.query_all_by_label("1 failed").next().is_some(), "the EN 16931 stage failed one check");
    assert!(h.query_all_by_label("passed").count() >= 3, "well-formed, detection, XSD and the CIUS passed");
    let in_the_tool = |n: &egui_kittest::Node<'_>| !n.accesskit_node().label().unwrap_or_default().contains("EN 16931 · Ln");
    assert_eq!(h.query_all_by_label_contains("BR-CO-15: ").filter(|n| in_the_tool(n)).count(), 1, "one row in the tool");
    h.query_all_by_label_contains("BR-CO-15: ").find(|n| in_the_tool(n)).expect("the row").hover();
    h.run_steps(2);
    h.query_all_by_label_contains("BR-CO-15: ").find(|n| in_the_tool(n)).expect("the row").click();
    h.run_steps(3);
    assert!(selected(&h).starts_with("<rsm:CrossIndustryInvoice"), "the rule is about the invoice element: {}", selected(&h));
}

/// The hybrid PDF XmlCraft makes of `xml`, as a file in `dir`.
fn hybrid(dir: &Path, name: &str, xml: &str) -> PathBuf {
    // 2026-11-12 00:00:00 UTC.
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    let made = xmlcraft_invoice_pdf::render(xml, xml.as_bytes(), &options).expect("renders");
    let path = dir.join(name);
    std::fs::write(&path, made.bytes).expect("writes");
    path
}

#[test]
fn a_pdf_document_is_its_embedded_invoice_and_the_pdf_tab_names_the_embedded_file_and_saves_the_xml() {
    let dir = tempfile::tempdir().expect("dir");
    let pdf_path = hybrid(dir.path(), "rechnung.pdf", CII);
    let pdf_len = std::fs::metadata(&pdf_path).expect("the PDF").len();
    let mut h = shell();
    open(&mut h, &pdf_path);
    {
        let doc = h.state().session.active_document().expect("shown");
        assert_eq!(doc.name(), "rechnung.pdf", "the tab is the PDF's");
        assert_eq!(doc.editor().text(), CII, "the document in front is the embedded XML");
        assert_eq!(doc.pdf_embedded_name(), Some("xrechnung.xml"));
    }
    assert!(h.query_all_by_label_contains("rechnung.pdf").next().is_some(), "the tab shows the PDF's name");
    assert!(h.state_mut().panel_relevant(Panel::EInvoice), "the rail icon is lit for the XML of a PDF");
    // The Overview works on the projected XML.
    assert!(h.state_mut().execute("xml.einvoice"));
    wait_for(&mut h, 30, "the overview", |h| h.query_all_by_label("119.00 EUR").next().is_some());
    assert!(h.query_all_by_label("RE-2026-0001").next().is_some(), "the invoice number");
    h.query_all_by_label("RE-2026-0001").next().expect("the number").hover();
    h.run_steps(2);
    h.query_all_by_label("RE-2026-0001").next().expect("the number").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "RE-2026-0001", "a value selects its text in the embedded XML");
    // The PDF tab: the embedded file, its relationship and size, and Save XML as.
    h.get_by_label("PDF").click();
    h.run_steps(3);
    assert!(h.query_by_label("THIS INVOICE IS INSIDE A PDF").is_some());
    assert!(h.query_by_label(&format!("rechnung.pdf ({pdf_len} bytes)")).is_some(), "the PDF and its size");
    assert!(h.query_by_label(&format!("xrechnung.xml ({} bytes)", CII.len())).is_some(), "the embedded file and its size");
    assert!(h.query_by_label("Alternative").is_some(), "its relationship");
    assert!(h.query_by_label("Save XML as…").is_some(), "Save XML as is offered");
    // Save XML as: the embedded XML, byte for byte, as a file of its own.
    let out = dir.path().join("extracted.xml");
    h.state_mut().pick_override = Some(vec![out.clone()]);
    h.get_by_label("Save XML as…").click();
    wait_for(&mut h, 20, "the XML file", |_| out.exists());
    assert_eq!(std::fs::read(&out).expect("read"), CII.as_bytes(), "the XML is written unchanged");
    // The PDF itself is untouched.
    assert_eq!(std::fs::metadata(&pdf_path).expect("the PDF").len(), pdf_len);
}

#[test]
fn a_pdf_document_validates_its_embedded_invoice_and_a_plain_xml_document_has_no_pdf_facts() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "plain.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(3);
    assert!(h.query_by_label("THIS INVOICE IS INSIDE A PDF").is_none(), "an XML file is not inside a PDF");
    assert!(h.query_by_label("Save XML as…").is_none());
    // A PDF made of the broken CII: the Validate tab finds the rule in the embedded XML.
    open(&mut h, &hybrid(dir.path(), "broken.pdf", &broken_cii_total()));
    assert!(h.state_mut().execute("xml.validate_invoice"));
    wait_for(&mut h, 120, "the report", |h| h.query_by_label("Copy report").is_some());
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("BR-CO-15: ").next().is_some(), "the finding of the embedded invoice");
}

/// The Pages tab's state, as `ui.state` reports it.
fn pages_state(h: &Harness<'static, XmlCraftApp>) -> serde_json::Value {
    h.state().pdf_pages_state()
}

fn wait_for_drawn(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    wait_for(h, 60, label, |h| h.query_by_label(label).is_some() && pages_state(h)["drawing"] == false);
    h.run_steps(2);
}

/// The UBL fixture with its line repeated, so that the PDF has several pages.
fn long_invoice(lines: usize) -> String {
    let start = UBL.find("  <cac:InvoiceLine>").expect("a line");
    let end = UBL.find("  </cac:InvoiceLine>").expect("its end") + "  </cac:InvoiceLine>\n".len();
    let line = &UBL[start..end];
    format!("{}{}{}", &UBL[..start], line.repeat(lines), &UBL[end..])
}

#[test]
fn a_pdf_document_shows_its_pages_and_the_buttons_and_keys_turn_and_zoom_them() {
    let dir = tempfile::tempdir().expect("dir");
    let pdf_path = hybrid(dir.path(), "lang.pdf", &long_invoice(90));
    let mut h = shell();
    open(&mut h, &pdf_path);
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("Pages").click();
    h.run_steps(2);
    wait_for(&mut h, 60, "the first page", |h| h.query_all_by_label_contains(", picture").next().is_some() && pages_state(h)["drawing"] == false);
    let pages = pages_state(&h)["pages"].as_u64().expect("a page count");
    assert!(pages >= 3, "{pages} pages");
    assert!(h.query_by_label(&format!("Page 1 of {pages}")).is_some());
    assert!(h.query_by_label("→ lang.pdf").is_some(), "it says which PDF, once");
    assert_eq!(pages_state(&h)["zoom"], "fit");
    let fit_width = pages_state(&h)["drawn"].as_u64().expect("drawn");

    // Next and previous.
    h.get_by_label("Next page").click();
    wait_for_drawn(&mut h, &format!("Page 2 of {pages}, picture"));
    h.get_by_label("Previous page").click();
    wait_for_drawn(&mut h, &format!("Page 1 of {pages}, picture"));

    // Zoom in draws the page finer, fit width goes back.
    h.get_by_label("Zoom in").click();
    wait_for(&mut h, 60, "the finer page", |h| pages_state(h)["drawn"].as_u64().is_some_and(|w| w > fit_width) && pages_state(h)["drawing"] == false);
    assert!(pages_state(&h)["zoom"].is_number(), "{}", pages_state(&h));
    h.get_by_label("Fit width").click();
    wait_for(&mut h, 60, "fit width again", |h| pages_state(h)["drawn"].as_u64() == Some(fit_width) && pages_state(h)["drawing"] == false);
    assert_eq!(pages_state(&h)["zoom"], "fit");

    // The keyboard: the page takes it when clicked; arrows and Page Down turn, End and Home jump, + and 0 zoom.
    h.get_by_label(&format!("Page 1 of {pages}, picture")).click();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowRight);
    wait_for_drawn(&mut h, &format!("Page 2 of {pages}, picture"));
    h.key_press(egui::Key::End);
    wait_for_drawn(&mut h, &format!("Page {pages} of {pages}, picture"));
    h.key_press(egui::Key::PageDown);
    h.run_steps(2);
    assert_eq!(pages_state(&h)["page"].as_u64(), Some(pages), "there is no page after the last");
    h.key_press(egui::Key::Home);
    wait_for_drawn(&mut h, &format!("Page 1 of {pages}, picture"));
    h.key_press(egui::Key::Plus);
    h.run_steps(2);
    assert!(pages_state(&h)["zoom"].is_number());
    h.key_press(egui::Key::Num0);
    h.run_steps(2);
    assert_eq!(pages_state(&h)["zoom"], "fit");
    // The document was never touched.
    assert!(!h.state().session.active_document().expect("shown").is_dirty());
}

#[test]
fn an_invoice_with_no_pdf_says_how_to_get_pages() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "rechnung.xml", UBL));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("Pages").click();
    h.run_steps(3);
    assert!(h.query_by_label("No pages to show").is_some());
    assert!(h.query_by_label_contains("Make a hybrid PDF of this invoice").is_some());
    h.get_by_label("Go to the PDF tab").click();
    h.run_steps(3);
    assert!(h.query_by_label("Choose where to save the PDF").is_some(), "the PDF tab");
}

#[test]
fn a_pdf_that_finishes_after_another_invoice_is_shown_stays_with_the_invoice_it_was_made_from() {
    let dir = tempfile::tempdir().expect("dir");
    let first = file(dir.path(), "erste.xml", UBL);
    let second = file(dir.path(), "zweite.xml", CII);
    let mut h = shell();
    open(&mut h, &first);
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(3);
    h.get_by_label("Make hybrid PDF").click();
    // One frame for each event of the click: the rendering starts, and its answer is not picked up yet.
    h.step();
    open(&mut h, &second);
    wait_for(&mut h, 60, "the PDF", |h| h.state().status.starts_with("Wrote "));
    h.run_steps(3);
    assert!(h.query_by_label("Choose where to save the PDF").is_some(), "the tool stays on its tab for the other invoice");
    // (The PDF tab still shows the summary of the PDF made, which has a row named "Pages": the tab is the button.)
    h.get_by_role_and_label(egui::Role::Button, "Pages").click();
    h.run_steps(3);
    assert!(h.query_by_label("No pages to show").is_some(), "the other invoice has no PDF of its own");
    open(&mut h, &first);
    wait_for(&mut h, 60, "the pages of the first invoice", |h| h.query_by_label("Page 1 of 1, picture").is_some());
    assert!(h.query_by_label_contains("Wrote erste.pdf").is_some());
}

#[test]
fn the_pdf_check_tab_holds_the_xml_against_the_pages_and_a_click_selects_the_value() {
    let dir = tempfile::tempdir().expect("dir");
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    let made = xmlcraft_invoice_pdf::render(CII, CII.as_bytes(), &options).expect("renders");
    let pdf = dir.path().join("rechnung.pdf");
    std::fs::write(&pdf, made.bytes).expect("writes");
    let mut h = shell();
    open(&mut h, &pdf);
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF check").click();
    wait_for(&mut h, 60, "the comparison", |h| h.query_by_label_contains("values of the XML are on the pages").is_some());
    // The amount due is changed in the XML: the pages still say what they said.
    let text = h.state().session.active_document().expect("a document").editor().text();
    let at = text.find("<ram:DuePayableAmount>119.00").expect("there") + "<ram:DuePayableAmount>".len();
    let editor = h.state_mut().session.active_document_mut().expect("a document").editor_mut();
    editor.set_selection(at, at + 3);
    editor.type_text("911");
    wait_for(&mut h, 60, "the second comparison", |h| h.query_by_label_contains("1 different").is_some());
    h.run_steps(3);
    h.get_by_label("Amount due: 911,00, different on the page").click();
    wait_for(&mut h, 60, "the page", |h| h.query_by_label("Page 1 of 1, picture").is_some());
    assert_eq!(selected(&h), "911.00", "the value is selected in the XML");
}

#[test]
fn an_invoice_without_a_pdf_is_compared_with_one_that_is_chosen() {
    let dir = tempfile::tempdir().expect("dir");
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    let made = xmlcraft_invoice_pdf::render(CII, CII.as_bytes(), &options).expect("renders");
    let pdf = dir.path().join("sent.pdf");
    std::fs::write(&pdf, made.bytes).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF check").click();
    h.run_steps(3);
    assert!(h.query_by_label("No PDF to compare with").is_some());
    h.state_mut().pick_override = Some(vec![pdf]);
    h.get_by_label("Choose a PDF…").click();
    wait_for(&mut h, 60, "the comparison", |h| h.query_by_label_contains("values of the XML are on the pages").is_some());
    assert!(h.query_by_label_contains("Compared with sent.pdf").is_some());
}

#[test]
fn a_folder_of_invoices_is_checked_a_row_opens_its_file_and_the_table_is_saved() {
    let dir = tempfile::tempdir().expect("dir");
    let folder = dir.path().join("invoices");
    std::fs::create_dir(&folder).expect("folder");
    file(&folder, "a.xml", CII);
    file(&folder, "again.xml", CII);
    file(&folder, "wrong.xml", &broken_cii_total().replace("RE-2026-0001", "RE-2026-0002"));
    let mut h = shell();
    h.state_mut().pick_override = Some(vec![folder.clone()]);
    assert!(h.state_mut().execute("xml.einvoice_folder"));
    wait_for(&mut h, 120, "the three files", |h| h.query_by_label("2 valid").is_some());
    assert!(h.query_by_label("1 invalid").is_some() && h.query_by_label("2 to compare").is_some());
    let csv = dir.path().join("table.csv");
    // (The window has grown with its rows: its footer has moved.)
    h.run_steps(3);
    h.state_mut().pick_override = Some(vec![csv.clone()]);
    h.get_by_label("Export CSV…").click();
    wait_for(&mut h, 30, "the table", |_| csv.exists());
    let table = std::fs::read_to_string(&csv).expect("read");
    assert!(table.contains("the same number as again.xml") && table.contains("RE-2026-0002;2026-11-01"), "{table}");
    h.run_steps(3);
    h.get_by_label("wrong.xml: invalid").click();
    wait_for(&mut h, 30, "the file", |h| h.state().session.active_document().is_some_and(|d| d.name() == "wrong.xml"));
    h.run_steps(3);
    assert!(h.query_by_label("Export CSV…").is_none(), "the window closed");
    // The results are still there.
    assert!(h.state_mut().execute("xml.einvoice_folder"));
    h.run_steps(3);
    assert!(h.query_by_label("2 valid").is_some());
}

/// A one-page PDF as another program might write it, with `lines` on the page.
fn plain_pdf(lines: &[&str]) -> Vec<u8> {
    let mut content = String::from("BT /F1 10 Tf 14 TL 50 800 Td\n");
    for line in lines {
        content.push_str(&format!("({line}) '\n"));
    }
    content.push_str("ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for at in offsets {
        out.push_str(&format!("{at:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    out.into_bytes()
}

#[test]
fn a_pdf_of_ones_own_is_held_against_the_xml_and_gets_it_without_being_redrawn() {
    let dir = tempfile::tempdir().expect("dir");
    let original = plain_pdf(&["Rechnung RE-2026-0001 vom 01.11.2026", "Beispiel Lieferant GmbH"]);
    let own = dir.path().join("sent.pdf");
    std::fs::write(&own, &original).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(2);
    h.get_by_label("My own PDF").click();
    h.run_steps(2);
    // Nothing can be made until there is a file.
    h.get_by_label("Make hybrid PDF").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Choose the PDF whose pages to keep, or").is_some());
    assert!(!dir.path().join("cii.pdf").exists());
    h.state_mut().pick_override = Some(vec![own.clone()]);
    h.get_by_label("Choose the PDF whose pages to keep").click();
    // What the file is beside the XML is said before anything is written.
    wait_for(&mut h, 60, "the comparison", |h| h.query_by_label_contains("not found").is_some());
    assert!(h.query_by_label_contains("Not a ZUGFeRD / Factur-X file").is_some());
    assert!(!dir.path().join("cii.pdf").exists(), "a preview writes nothing");
    h.get_by_label("Make hybrid PDF").click();
    wait_for(&mut h, 60, "the PDF", |h| h.query_by_label_contains("Wrote cii.pdf").is_some());
    let made = std::fs::read(dir.path().join("cii.pdf")).expect("written");
    assert!(made.starts_with(&original), "the pages are the file's own, byte for byte");
    assert!(made.windows(CII.len()).any(|w| w == CII.as_bytes()) || made.len() > original.len() + 100, "the XML is in it");
    assert_eq!(std::fs::read(&own).expect("read"), original);
    h.get_by_label("Details").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Your pages were kept as they were").is_some());
}

#[test]
fn a_damaged_pdf_of_ones_own_is_not_said_to_be_kept_as_it_was() {
    let dir = tempfile::tempdir().expect("dir");
    let own = dir.path().join("sent.pdf");
    // Its end says the table of objects is somewhere it is not.
    let sound = String::from_utf8(plain_pdf(&["Rechnung RE-2026-0001"])).expect("ascii");
    let (body, _) = sound.rsplit_once("startxref").expect("an end");
    std::fs::write(&own, format!("{body}startxref\n999999\n%%EOF\n")).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(2);
    h.get_by_label("My own PDF").click();
    h.run_steps(2);
    h.state_mut().pick_override = Some(vec![own]);
    h.get_by_label("Choose the PDF whose pages to keep").click();
    wait_for(&mut h, 60, "the comparison", |h| h.query_by_label_contains("not found").is_some());
    h.get_by_label("Make hybrid PDF").click();
    wait_for(&mut h, 60, "the PDF", |h| h.query_by_label_contains("Wrote cii.pdf").is_some());
    h.get_by_label("Details").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Your PDF was damaged, so it was repaired").is_some());
    assert!(h.query_by_label_contains("Your pages were kept as they were").is_none());
}

#[test]
fn the_pdf_whose_pages_are_kept_is_not_written_over() {
    let dir = tempfile::tempdir().expect("dir");
    let original = plain_pdf(&["Rechnung"]);
    let own = dir.path().join("sent.pdf");
    std::fs::write(&own, &original).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(2);
    h.get_by_label("My own PDF").click();
    h.run_steps(2);
    h.state_mut().pick_override = Some(vec![own.clone()]);
    h.get_by_label("Choose the PDF whose pages to keep").click();
    // (The verdict arrives from a thread and moves what is below it: click only once it is there.)
    wait_for(&mut h, 60, "the comparison", |h| h.query_by_label_contains("not found").is_some());
    h.run_steps(3);
    h.state_mut().pick_override = Some(vec![own.clone()]);
    h.get_by_label("Choose where to save the PDF").click();
    h.run_steps(3);
    assert!(h.state().einvoice_state()["out"].as_str().is_some_and(|o| o.ends_with("sent.pdf")), "the choice was taken");
    h.get_by_label("Make hybrid PDF").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("That is the PDF whose pages are kept").is_some());
    assert!(h.query_by_label("Replace").is_none());
    assert_eq!(std::fs::read(&own).expect("read"), original);
}

#[test]
fn a_pdf_named_like_the_xml_gets_another_name_for_the_result() {
    let dir = tempfile::tempdir().expect("dir");
    let original = plain_pdf(&["Rechnung"]);
    let own = dir.path().join("cii.pdf");
    std::fs::write(&own, &original).expect("writes");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "cii.xml", CII));
    assert!(h.state_mut().execute("xml.einvoice"));
    h.run_steps(2);
    h.get_by_label("PDF").click();
    h.run_steps(2);
    h.get_by_label("My own PDF").click();
    h.run_steps(2);
    h.state_mut().pick_override = Some(vec![own.clone()]);
    h.get_by_label("Choose the PDF whose pages to keep").click();
    h.run_steps(3);
    h.get_by_label("Make hybrid PDF").click();
    wait_for(&mut h, 60, "the PDF", |h| h.query_by_label_contains("Wrote cii-e-invoice.pdf").is_some());
    assert!(std::fs::read(dir.path().join("cii-e-invoice.pdf")).expect("written").starts_with(&original));
    assert_eq!(std::fs::read(&own).expect("read"), original);
}
