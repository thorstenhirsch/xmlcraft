//! New E-Invoice in the real shell: typed by hand, and read from a PDF by a provider that exists only in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ai::{Head, HttpRequest, Provider, Secret, Transport};
use xmlcraft_platform::ai::KeyStore;
use xmlcraft_ui_egui::{AiBackend, Network, Panel, XmlCraftApp};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

/// One empty A4 page.
const PLAIN_PDF: &str = "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]>>endobj\ntrailer<</Root 1 0 R/Size 4>>\n%%EOF\n";

/// Answers every request with the same text, and remembers the requests.
struct Fake {
    says: String,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Transport for Fake {
    fn send(&self, request: &HttpRequest, body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String> {
        self.requests.lock().expect("lock").push(request.clone());
        let chunk = serde_json::json!({ "choices": [{ "delta": { "content": self.says }, "finish_reason": "stop" }] });
        body(200, format!("data: {chunk}\n\ndata: [DONE]\n\n").as_bytes());
        Ok(Head { status: 200, retry_after: None })
    }

    fn pause(&self, _time: Duration) {}
}

struct NoKeys(Mutex<HashMap<&'static str, String>>);

impl KeyStore for NoKeys {
    fn get(&self, provider: Provider) -> Result<Option<Secret>, String> {
        Ok(self.0.lock().expect("lock").get(provider.id()).cloned().and_then(Secret::new))
    }

    fn set(&self, provider: Provider, key: &Secret) -> Result<(), String> {
        self.0.lock().expect("lock").insert(provider.id(), key.expose().to_owned());
        Ok(())
    }

    fn delete(&self, provider: Provider) -> Result<(), String> {
        self.0.lock().expect("lock").remove(provider.id());
        Ok(())
    }
}

fn shell(says: &str) -> (Harness<'static, XmlCraftApp>, Arc<Fake>) {
    let provider = Arc::new(Fake { says: says.to_owned(), requests: Mutex::new(Vec::new()) });
    let backend = AiBackend { transport: provider.clone(), keys: Arc::new(NoKeys(Mutex::default())), environment: Arc::new(|_: &str| None) };
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 940.0)).build_eframe(move |cc| {
        let mut app = XmlCraftApp::with_saved_preferences(cc, Network::none(), None);
        app.set_ai_backend(backend);
        app
    });
    h.run_steps(4);
    (h, provider)
}

/// Step until `ready`.
fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, ready: impl Fn(&Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !ready(h) {
        assert!(started.elapsed() < Duration::from_secs(60), "waiting for {what}: {}", h.state().invoice_form_state());
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

fn form(h: &Harness<'static, XmlCraftApp>) -> serde_json::Value {
    h.state().invoice_form_state()
}

fn settled(h: &mut Harness<'static, XmlCraftApp>) {
    // The terms are worked out a moment after the last change.
    h.run_steps(2);
    wait(h, "the sums", |h| form(h)["worked_out"] == true);
}

fn type_into(h: &mut Harness<'static, XmlCraftApp>, field: &str, text: &str) {
    // A field and the word above it have the same name.
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, field).focus();
    h.run_steps(2);
    h.get_by_role_and_label(role, field).type_text(text);
    h.run_steps(2);
}

fn click(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("a document").editor().text()
}

#[test]
fn an_invoice_is_typed_the_sums_are_computed_and_the_xml_opens() {
    let (mut h, provider) = shell("");
    assert!(h.state_mut().execute("xml.einvoice_new"));
    settled(&mut h);
    click(&mut h, "Rules not met: show");
    assert!(h.query_by_label("RULES NOT MET YET").is_some());
    for (field, typed) in [
        ("Invoice number", "RE-9"),
        ("Invoice date", "1.11.2026"),
        ("Delivery date", "30.10.2026"),
        ("Due date", "01.12.2026"),
        ("Seller: Name", "Beispiel Lieferant GmbH"),
        ("Seller: Postcode", "10115"),
        ("Seller: City", "Berlin"),
        ("Seller: Country", "DE"),
        ("Seller: VAT ID", "DE123456789"),
        ("Buyer: Name", "Beispiel Amt"),
        ("Buyer: Country", "DE"),
        ("Line 1: Item", "Beratung"),
        ("Line 1: Quantity", "2"),
        ("Line 1: Unit price (net)", "1.050,25"),
        ("Line 1: VAT %", "19"),
        ("Payment: IBAN", "DE02120300000000202051"),
    ] {
        type_into(&mut h, field, typed);
    }
    settled(&mut h);
    assert_eq!(form(&h)["terms"]["issue_date"], "2026-11-01", "a German date");
    assert_eq!(form(&h)["terms"]["lines"][0]["net_price"], "1050.25", "a German number");
    assert!(h.query_by_label("2100.50").is_some(), "the net sum");
    assert!(h.query_by_label("2499.60").is_some(), "with 19 % VAT, rounded once");
    assert!(h.query_by_label("2499.60 EUR").is_some(), "what is due");
    assert_eq!(form(&h)["valid"], true, "{}", form(&h));
    assert!(h.query_by_label("Passes the rules").is_some());
    click(&mut h, "Create XML");
    let xml = text(&h);
    assert!(xml.contains("<ram:ID>RE-9</ram:ID>") && xml.contains(">2499.60</ram:GrandTotalAmount>"), "{xml}");
    assert!(form(&h).is_null(), "the window is gone");
    assert!(provider.requests.lock().expect("lock").is_empty(), "no model was asked");
}

/// A PDF that shows the fixture invoice.
fn printed(dir: &std::path::Path) -> std::path::PathBuf {
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    let made = xmlcraft_invoice_pdf::render(CII, CII.as_bytes(), &options).expect("renders");
    let pdf = dir.join("sent.pdf");
    std::fs::write(&pdf, made.bytes).expect("writes");
    pdf
}

/// What the provider answers: the fixture's terms, with a buyer the page does not name.
fn answer() -> String {
    serde_json::json!({
        "invoice": {
            "number": "RE-2026-0001", "issue_date": "2026-11-01", "delivery_date": "2026-10-30", "due_date": "2026-12-01",
            "buyer_reference": "04011000-12345-67",
            "seller": { "name": "Beispiel Lieferant GmbH", "street": ["Musterstrasse 1"], "postcode": "10115", "city": "Berlin",
                        "country": "DE", "vat_id": "DE123456789" },
            "buyer": { "name": "Anderes Amt", "street": ["Amtsweg 2"], "postcode": "20095", "city": "Hamburg", "country": "DE" },
            "payment": { "iban": "DE02120300000000202051" },
            "lines": [{ "name": "Beratung", "quantity": 2, "net_price": "50.00", "vat_rate": 19 }],
        },
        "unsure": ["delivery_date"],
    })
    .to_string()
}

#[test]
fn a_pdf_is_read_by_a_model_after_the_warning_and_checked_against_its_pages() {
    let dir = tempfile::tempdir().expect("dir");
    let pdf = printed(dir.path());
    let (mut h, provider) = shell(&answer());
    h.state_mut().pick_override = Some(vec![pdf]);
    assert!(h.state_mut().execute("xml.einvoice_from_pdf"));
    wait(&mut h, "the pages", |h| h.query_by_label("Read with AI").is_some());
    assert!(h.query_by_label("The page of the PDF").is_some());
    click(&mut h, "Read with AI");
    assert!(h.query_by_label_contains("free gateway").is_some());
    click(&mut h, "Not now");
    assert!(provider.requests.lock().expect("lock").is_empty(), "nothing is sent before the person says so");
    click(&mut h, "Read with AI");
    click(&mut h, "Send");
    wait(&mut h, "the reading", |h| form(h)["ai"] == "read");
    settled(&mut h);
    assert_eq!(provider.requests.lock().expect("lock").len(), 1);
    assert_eq!(form(&h)["terms"]["buyer"]["name"], "Anderes Amt");
    // Each value says what the pages have of it, and the model's doubt stays.
    assert!(h.query_by_label("Not found on the pages: check it").is_some(), "the buyer is not on the page");
    assert!(h.query_by_label("On the page, but the model was not sure of it").is_some());
    assert!(h.query_all_by_label("On the page").count() >= 5);
    click(&mut h, "Create XML");
    assert!(text(&h).contains("RE-2026-0001"));
    assert_eq!(h.state().session.active_document().expect("a document").name(), "sent.xml");
    // Its PDF tab starts with the pages it was read from, and writes beside them.
    let tool = h.state().einvoice_state();
    assert!(tool["own_pdf"].as_str().is_some_and(|p| p.ends_with("sent.pdf")), "{tool}");
    assert!(tool["out"].as_str().is_some_and(|p| p.ends_with("sent-e-invoice.pdf")), "{tool}");
    // The new invoice is compared with the PDF it was read from.
    click(&mut h, "PDF check");
    wait(&mut h, "the comparison", |h| h.query_by_label_contains("Compared with sent.pdf").is_some());
}

#[test]
fn always_allow_sends_without_the_warning_the_next_time() {
    let dir = tempfile::tempdir().expect("dir");
    let pdf = printed(dir.path());
    let (mut h, provider) = shell(&answer());
    for time in 0..2 {
        h.state_mut().pick_override = Some(vec![pdf.clone()]);
        assert!(h.state_mut().execute("xml.einvoice_from_pdf"));
        wait(&mut h, "the pages", |h| h.query_by_label("Read with AI").is_some());
        click(&mut h, "Read with AI");
        if time == 0 {
            click(&mut h, "Always allow, don't ask again");
            click(&mut h, "Send");
        }
        wait(&mut h, "the reading", |h| form(h)["ai"] == "read");
        click(&mut h, "Cancel");
        assert!(form(&h).is_null());
    }
    assert_eq!(provider.requests.lock().expect("lock").len(), 2);
}

#[test]
fn a_pdf_without_xml_is_offered_for_an_invoice() {
    let dir = tempfile::tempdir().expect("dir");
    // A page with no file embedded: what a person gets from an accounting program that writes no e-invoice.
    let pdf = dir.path().join("plain.pdf");
    std::fs::write(&pdf, PLAIN_PDF).expect("writes");
    let (mut h, provider) = shell("");
    assert!(!h.state_mut().open_path(&pdf));
    h.run_steps(3);
    assert!(h.query_by_label("plain.pdf has no XML inside").is_some());
    click(&mut h, "Make an E-Invoice…");
    wait(&mut h, "the pages", |h| h.query_by_label("Read with AI").is_some());
    assert!(h.state().tabs().is_empty(), "the PDF itself is not opened");
    assert!(provider.requests.lock().expect("lock").is_empty());
}

#[test]
fn the_e_rechnung_tool_leads_to_a_new_invoice_when_there_is_none() {
    let (mut h, _) = shell("");
    assert!(h.state_mut().execute("file.new"));
    h.run_steps(3);
    h.state_mut().set_panel_visible(Panel::EInvoice, true);
    h.run_steps(3);
    click(&mut h, "New E-Invoice…");
    assert!(!form(&h).is_null());
    assert!(h.query_by_label("Passes the rules").is_none(), "the form is empty");
}

#[test]
fn the_home_view_leads_to_a_new_invoice_with_nothing_open() {
    let (mut h, _) = shell("");
    h.run_steps(2);
    assert!(h.query_by_label("E-invoice from a PDF…").is_some());
    assert!(h.query_by_label("Check a folder of invoices…").is_some());
    click(&mut h, "New e-invoice…");
    assert!(!form(&h).is_null(), "the form for a new invoice is open");
}
