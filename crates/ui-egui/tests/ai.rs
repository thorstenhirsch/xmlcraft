//! AI help in the real shell, with a provider and a keychain that exist only in memory: nothing leaves the computer, and no key of
//! the machine the tests run on is read.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ai::{Head, HttpRequest, Provider, Secret, Transport};
use xmlcraft_platform::ai::KeyStore;
use xmlcraft_ui_egui::{AiBackend, Network, Panel, XmlCraftApp};

/// Answers every request with the same text, and remembers the requests.
struct Fake {
    says: String,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Fake {
    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("lock").clone()
    }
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

#[derive(Default)]
struct Keys(Mutex<HashMap<&'static str, String>>);

impl KeyStore for Keys {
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

/// What eframe keeps between runs, in memory.
#[derive(Default)]
struct Memory(HashMap<String, String>);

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

struct World {
    h: Harness<'static, XmlCraftApp>,
    provider: Arc<Fake>,
    keys: Arc<Keys>,
}

fn shell_with(saved: Option<String>, says: &str) -> World {
    shell_in("", saved, says)
}

/// The shell for a person whose `LANG` is `locale`.
fn shell_in(locale: &'static str, saved: Option<String>, says: &str) -> World {
    shell_env(vec![("LANG", locale)], saved, says)
}

/// The shell with these environment variables and no others.
fn shell_env(variables: Vec<(&'static str, &'static str)>, saved: Option<String>, says: &str) -> World {
    let provider = Arc::new(Fake { says: says.to_owned(), requests: Mutex::new(Vec::new()) });
    let keys = Arc::new(Keys::default());
    let environment = move |name: &str| variables.iter().find(|(n, _)| *n == name).map(|(_, value)| (*value).to_owned());
    let backend = AiBackend { transport: provider.clone(), keys: keys.clone(), environment: Arc::new(environment) };
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(move |cc| {
        let mut app = XmlCraftApp::with_saved_preferences(cc, Network::none(), saved.as_deref());
        app.set_ai_backend(backend);
        app
    });
    h.run_steps(4);
    World { h, provider, keys }
}

/// The fix the fake provider proposes for [`BROKEN`].
const ANSWER: &str = r#"{"changes":[{"line":1,"old":"a & b","new":"a &amp; b","why":"an ampersand has to be written as a reference"}]}"#;
const BROKEN: &str = "<r>a & b</r>\n";
const FIXED: &str = "<r>a &amp; b</r>\n";
const VERDICT: &str = "Fixes 1 of 1 problem · adds none · checked as text";

fn saved(h: &mut Harness<'static, XmlCraftApp>) -> String {
    let mut storage = Memory::default();
    eframe::App::save(h.state_mut(), &mut storage);
    eframe::Storage::get_string(&storage, XmlCraftApp::STORAGE_KEY).expect("the preferences are saved")
}

/// Step until something with `label` is shown.
fn wait_for(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    let started = Instant::now();
    while h.query_by_label(label).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {label:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn click(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn open(h: &mut Harness<'static, XmlCraftApp>, dir: &Path) {
    let path = dir.join("broken.xml");
    std::fs::write(&path, BROKEN).expect("writes");
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

#[test]
fn a_problem_is_fixed_after_the_person_saw_the_checked_change() {
    let dir = tempfile::tempdir().expect("dir");
    let mut w = shell_with(None, ANSWER);
    open(&mut w.h, dir.path());
    w.h.state_mut().set_panel_visible(Panel::Problems, true);
    w.h.run_steps(3);
    click(&mut w.h, "Fix with AI");
    // Without a key, this would go to the free gateway: the person is told before anything is sent.
    assert!(w.h.query_by_label_contains("free gateway").is_some());
    assert!(w.provider.requests().is_empty(), "nothing is sent before the person says so");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "Apply 1 change");
    assert!(w.h.query_by_label(VERDICT).is_some(), "what checking the change found");
    assert!(w.h.query_by_label_contains("written as a reference").is_some(), "why");
    assert_eq!(text(&w.h), BROKEN, "nothing changes until the person applies it");
    assert_eq!(w.provider.requests().len(), 1);
    click(&mut w.h, "Apply 1 change");
    assert_eq!(text(&w.h), FIXED);
    assert!(w.h.query_by_label(VERDICT).is_none(), "the window is gone");
    assert!(w.h.state_mut().execute("edit.undo"));
    assert_eq!(text(&w.h), BROKEN, "one undo step");
}

#[test]
fn always_allow_is_remembered_and_the_warning_does_not_come_back() {
    let dir = tempfile::tempdir().expect("dir");
    let mut w = shell_with(None, ANSWER);
    open(&mut w.h, dir.path());
    assert!(w.h.state_mut().execute("edit.fix_with_ai"));
    w.h.run_steps(3);
    click(&mut w.h, "Always allow, don't ask again");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "Apply 1 change");
    click(&mut w.h, "Discard");
    assert!(w.h.state_mut().execute("edit.fix_with_ai"));
    wait_for(&mut w.h, "Apply 1 change");
    assert_eq!(w.provider.requests().len(), 2, "sent without asking");
    // After a restart it is still allowed.
    let mut again = shell_with(Some(saved(&mut w.h)), ANSWER);
    open(&mut again.h, dir.path());
    assert!(again.h.state_mut().execute("edit.fix_with_ai"));
    wait_for(&mut again.h, "Apply 1 change");
    assert_eq!(again.provider.requests().len(), 1);
}

#[test]
fn nothing_is_applied_to_a_document_that_changed_in_the_meantime() {
    let dir = tempfile::tempdir().expect("dir");
    let mut w = shell_with(None, ANSWER);
    open(&mut w.h, dir.path());
    assert!(w.h.state_mut().execute("edit.fix_with_ai"));
    w.h.run_steps(3);
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "Apply 1 change");
    let editor = w.h.state_mut().session.active_document_mut().expect("shown").editor_mut();
    assert!(editor.apply_edits(&[xmlcraft_text::Edit::insert(0, "<!-- mine -->")]));
    w.h.run_steps(2);
    click(&mut w.h, "Apply 1 change");
    assert!(w.h.query_by_label_contains("Nothing was applied").is_some());
    assert_eq!(text(&w.h), format!("<!-- mine -->{BROKEN}"));
}

#[test]
fn the_settings_page_saves_a_key_apart_from_the_settings_and_tries_the_provider() {
    let mut w = shell_with(None, "OK");
    assert!(w.h.state_mut().execute("app.ai_settings"));
    w.h.run_steps(3);
    w.h.get_by_role(egui::accesskit::Role::ComboBox).click();
    w.h.run_steps(3);
    click(&mut w.h, Provider::OpenRouter.label());
    w.h.get_by_role(egui::accesskit::Role::PasswordInput).focus();
    w.h.run_steps(1);
    w.h.get_by_role(egui::accesskit::Role::PasswordInput).type_text("sk-test-0123456789");
    w.h.run_steps(2);
    click(&mut w.h, "Save key");
    assert!(w.h.query_by_label("A key is saved.").is_some());
    assert_eq!(w.keys.get(Provider::OpenRouter).expect("reads").expect("saved").expose(), "sk-test-0123456789");
    let settings = saved(&mut w.h);
    assert!(settings.contains("openrouter") && !settings.contains("sk-test-0123456789"), "the key is not in the settings: {settings}");
    click(&mut w.h, "Send a test question");
    let started = Instant::now();
    while w.h.query_by_label_contains("answered in").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the test");
        w.h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    // The answer made the window taller: let it come to rest before anything in it is clicked.
    w.h.run_steps(3);
    let requests = w.provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].headers.iter().any(|(name, value)| *name == "authorization" && value == "Bearer sk-test-0123456789"));
    click(&mut w.h, "Remove");
    assert!(w.keys.get(Provider::OpenRouter).expect("reads").is_none());
}

#[test]
fn the_settings_page_names_the_variable_a_key_was_found_in() {
    // On Automatic, a key that was set for some other tool is used.
    let mut w = shell_env(vec![("OPENAI_API_KEY", "sk-test-0123456789")], None, "OK");
    assert!(w.h.state_mut().execute("app.ai_settings"));
    w.h.run_steps(3);
    assert!(w.h.query_by_label_contains("with the key in OPENAI_API_KEY").is_some());
    assert!(w.h.query_by_label_contains("paste the key").is_none(), "there is nothing to set up");
    assert!(w.h.query_by_label_contains("sk-test-0123456789").is_none(), "the key is not shown");
    assert!(w.provider.requests().is_empty(), "opening the page sends nothing");
}

/// What the request at `index` says.
fn sent(provider: &Fake, index: usize) -> String {
    provider.requests().get(index).map(|r| String::from_utf8_lossy(&r.body).into_owned()).unwrap_or_default()
}

#[test]
fn a_problem_is_explained_in_the_persons_language_and_can_then_be_fixed() {
    let dir = tempfile::tempdir().expect("dir");
    let says = "Das Zeichen muss als Referenz geschrieben werden.";
    let mut w = shell_in("de_DE.UTF-8", None, says);
    open(&mut w.h, dir.path());
    assert!(w.h.state_mut().execute("edit.explain_with_ai"));
    w.h.run_steps(3);
    assert!(w.h.query_by_label_contains("The problem and the part of the document around it").is_some());
    assert!(w.provider.requests().is_empty(), "nothing is sent before the person says so");
    click(&mut w.h, "Always allow, don't ask again");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, says);
    assert!(sent(&w.provider, 0).contains("Answer in German"), "{}", sent(&w.provider, 0));
    assert_eq!(text(&w.h), BROKEN);

    // Another language is chosen: asked again at once, and remembered.
    w.h.get_by_role(egui::accesskit::Role::ComboBox).click();
    w.h.run_steps(3);
    click(&mut w.h, "English");
    wait_for(&mut w.h, says);
    assert!(sent(&w.provider, 1).contains("Answer in English"), "{}", sent(&w.provider, 1));
    let mut again = shell_in("de_DE.UTF-8", Some(saved(&mut w.h)), says);
    open(&mut again.h, dir.path());
    assert!(again.h.state_mut().execute("edit.explain_with_ai"));
    wait_for(&mut again.h, says);
    assert!(sent(&again.provider, 0).contains("Answer in English"), "{}", sent(&again.provider, 0));

    // From the explanation to the fix of the same problem.
    click(&mut again.h, "Fix it with AI…");
    let started = Instant::now();
    while again.provider.requests().len() < 2 {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the fix to be asked");
        again.h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(sent(&again.provider, 1).contains("You repair"), "{}", sent(&again.provider, 1));
}

#[test]
fn a_query_is_asked_for_in_words_checked_and_put_into_the_query_panel() {
    let dir = tempfile::tempdir().expect("dir");
    let mut w = shell_with(None, r#"{"expression":"//item[qty > 10]","why":"the items of more than ten"}"#);
    let path = dir.path().join("order.xml");
    std::fs::write(&path, "<order>\n  <item><qty>2</qty></item>\n  <item><qty>12</qty></item>\n</order>\n").expect("writes");
    assert!(w.h.state_mut().open_path(&path));
    w.h.run_steps(5);
    assert!(w.h.state_mut().execute("xml.xpath"));
    w.h.run_steps(3);
    click(&mut w.h, "Describe it in words…");
    assert!(w.h.query_by_label_contains("one value of each").is_some(), "what is told is said before anything is typed");
    w.h.get_all_by_label("What are you looking for?").last().expect("the field").type_text("items of more than ten");
    w.h.run_steps(3);
    assert!(w.provider.requests().is_empty());
    click(&mut w.h, "Ask");
    // The warning, with what would go.
    assert!(w.h.query_by_label_contains("outline of the document are sent").is_some());
    assert!(w.provider.requests().is_empty(), "nothing is sent before the person says so");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "It finds 1 item.");
    assert!(sent(&w.provider, 0).contains("items of more than ten") && sent(&w.provider, 0).contains("/order/item/qty (2)"));

    // Other words can be tried, starting from the ones there.
    click(&mut w.h, "Change the wording");
    click(&mut w.h, "Ask");
    wait_for(&mut w.h, "Send");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "It finds 1 item.");
    assert_eq!(w.provider.requests().len(), 2);

    click(&mut w.h, "Use this query");
    assert!(w.h.query_by_label("It finds 1 item.").is_none(), "the window is gone");
    let started = Instant::now();
    while w.h.query_by_label_contains("<item><qty>12</qty></item>").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the Query panel's result");
        w.h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_transformation_is_described_checked_and_its_result_opened() {
    let dir = tempfile::tempdir().expect("dir");
    let answer =
        "output: text\nOne id to a line.\n```xquery\ndeclare variable $input external;\nstring-join(parse-json($input)?items?*?id, '&#10;')\n```";
    let mut w = shell_with(None, answer);
    let path = dir.path().join("items.json");
    std::fs::write(&path, "{\"items\": [{\"id\": \"A-1\"}, {\"id\": \"B-2\"}]}\n").expect("writes");
    assert!(w.h.state_mut().open_path(&path));
    w.h.run_steps(5);
    assert!(w.h.state_mut().execute("xml.transform_with_ai"));
    w.h.run_steps(3);
    w.h.get_all_by_label("What should come out?").last().expect("the field").type_text("the ids, one to a line");
    w.h.run_steps(3);
    click(&mut w.h, "Ask");
    assert!(w.h.query_by_label_contains("outline of the document are sent").is_some());
    assert!(w.provider.requests().is_empty(), "nothing is sent before the person says so");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "Open the result");
    assert!(w.h.query_by_label_contains("The program ran here").is_some());
    assert!(w.h.query_by_label("A-1\nB-2").is_some(), "what it writes, before anything is opened");
    assert!(sent(&w.provider, 0).contains("$.items[].id (2)"), "{}", sent(&w.provider, 0));
    click(&mut w.h, "Open the result");
    assert_eq!(text(&w.h), "A-1\nB-2");
    assert!(w.h.query_by_label("Open the result").is_none(), "the window is gone");
}

#[test]
fn a_generated_sample_is_filled_with_values_its_schema_still_accepts() {
    let dir = tempfile::tempdir().expect("dir");
    // The first value is no number: it is asked about once more, and then stays as it was.
    let mut w = shell_with(None, r#"{"values":{"1":"seven","2":"Tea"}}"#);
    let path = dir.path().join("order.xsd");
    std::fs::write(
        &path,
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"order\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:int\"/><xs:element name=\"item\" type=\"xs:string\"/></xs:sequence></xs:complexType></xs:element></xs:schema>",
    )
    .expect("writes");
    assert!(w.h.state_mut().open_path(&path));
    w.h.run_steps(5);
    assert!(w.h.state_mut().execute("xml.generate_sample"));
    w.h.run_steps(3);
    let started = Instant::now();
    while w.h.query_by_label("Reading the schema…").is_some() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the schema");
        w.h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    w.h.run_steps(2);
    click(&mut w.h, "Then fill in realistic values with AI");
    w.h.get_by_label("Generate").click();
    wait_for(&mut w.h, "Ask");
    let sample = text(&w.h);
    assert!(sample.contains("<item>string</item>") && !sample.contains("schemaLocation"), "{sample}");
    // The description may be left out.
    click(&mut w.h, "Ask");
    assert!(w.h.query_by_label_contains("values of the document with their paths").is_some());
    assert!(w.provider.requests().is_empty(), "nothing is sent before the person says so");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "Fill in 1 value");
    assert!(w.h.query_by_label("1 value to fill in · 1 kept: the new one did not fit · checked against its grammar").is_some());
    assert_eq!(text(&w.h), sample, "nothing changes until the person says so");
    assert_eq!(w.provider.requests().len(), 2);
    click(&mut w.h, "Fill in 1 value");
    assert_eq!(text(&w.h), sample.replace("<item>string</item>", "<item>Tea</item>"));
    assert!(w.h.state_mut().execute("edit.undo"));
    assert_eq!(text(&w.h), sample, "one undo step");
}

#[test]
fn a_transformation_can_be_described_from_the_xslt_and_xquery_tabs() {
    let dir = tempfile::tempdir().expect("dir");
    let mut w = shell_with(None, "unused");
    let path = dir.path().join("order.xml");
    std::fs::write(&path, "<order><item/></order>\n").expect("writes");
    assert!(w.h.state_mut().open_path(&path));
    w.h.run_steps(5);
    assert!(w.h.state_mut().execute("xml.xpath"));
    w.h.run_steps(3);
    for tab in ["XSLT", "XQuery"] {
        click(&mut w.h, tab);
        click(&mut w.h, "Describe the result in words…");
        assert!(w.h.query_by_label("Transform with AI").is_some(), "from the {tab} tab");
        w.h.key_press(egui::Key::Escape);
        w.h.run_steps(3);
        assert!(w.h.query_by_label("Transform with AI").is_none());
    }
    assert!(w.provider.requests().is_empty());
}

#[test]
fn a_second_opinion_on_an_invoice_pdf_is_shown_beside_the_comparison_and_marks_the_quote() {
    let dir = tempfile::tempdir().expect("dir");
    let invoice = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    let made = xmlcraft_invoice_pdf::render(invoice, invoice.as_bytes(), &options).expect("renders");
    let pdf = dir.path().join("rechnung.pdf");
    std::fs::write(&pdf, made.bytes).expect("writes");
    let says = r#"{"summary":"A discount is only on the page.","observations":[{"topic":"Seller","note":"Named on the page.","page":1,"quote":"Beispiel Lieferant GmbH","serious":false},{"topic":"Skonto","note":"Not in the XML.","page":1,"quote":"5 % Skonto bis Freitag","serious":true}]}"#;
    let mut w = shell_with(None, says);
    assert!(w.h.state_mut().open_path(&pdf));
    assert!(w.h.state_mut().execute("xml.einvoice"));
    w.h.run_steps(3);
    w.h.get_by_label("PDF check").click();
    wait_for_part(&mut w.h, "values of the XML are on the pages");
    click(&mut w.h, "Second opinion with AI…");
    assert!(w.h.query_by_label_contains("free gateway").is_some() && w.provider.requests().is_empty(), "nothing is sent unasked");
    click(&mut w.h, "Send");
    wait_for(&mut w.h, "AI second opinion");
    assert!(w.h.query_by_label("A discount is only on the page.").is_some());
    assert!(w.h.query_by_label("These words are not on the pages: take it with care").is_some(), "the invented quote is said to be so");
    assert!(w.h.query_by_label("Ask again…").is_some() && w.h.query_by_label("Second opinion on the invoice").is_none(), "no dialog stays");
    click(&mut w.h, "Seller: On page 1");
    wait_for(&mut w.h, "Page 1 of 1, picture");
    let body = String::from_utf8(w.provider.requests()[0].body.clone()).expect("UTF-8");
    assert!(body.contains("RE-2026-0001") && body.contains("on the pages"), "{body}");
}

/// Step until something whose label holds `part` is shown.
fn wait_for_part(h: &mut Harness<'static, XmlCraftApp>, part: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(part).is_none() {
        assert!(started.elapsed() < Duration::from_secs(60), "waiting for {part:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}
