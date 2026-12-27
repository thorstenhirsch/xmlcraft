//! The AI tools: nothing is asked unless the program allows it, and what is asked goes through the transport it gives.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use xmlcraft_ai::{Head, HttpRequest, Transport};
use xmlcraft_automation::{AiAccess, Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

/// Answers each request with the next of `answers` (the last one from then on) and remembers where each went and what it held.
struct Answers {
    answers: Mutex<Vec<String>>,
    asked: Arc<Mutex<Vec<String>>>,
    sent: Arc<Mutex<Vec<String>>>,
}

impl Transport for Answers {
    fn send(&self, request: &HttpRequest, body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String> {
        self.asked.lock().expect("lock").push(request.url.clone());
        self.sent.lock().expect("lock").push(String::from_utf8_lossy(&request.body).into_owned());
        let mut answers = self.answers.lock().expect("lock");
        let answer = if answers.len() > 1 { answers.remove(0) } else { answers.first().cloned().unwrap_or_default() };
        body(200, answer.as_bytes());
        Ok(Head { status: 200, retry_after: None })
    }

    fn pause(&self, _time: Duration) {}
}

type Log = Arc<Mutex<Vec<String>>>;

fn answering(variables: &'static [(&'static str, &'static str)], answers: Vec<String>) -> (Automation, Log, Log) {
    answering_to(Automation::new(), variables, answers)
}

fn answering_to(automation: Automation, variables: &'static [(&'static str, &'static str)], answers: Vec<String>) -> (Automation, Log, Log) {
    let (asked, sent) = (Log::default(), Log::default());
    let access = AiAccess {
        transport: Box::new(Answers { answers: Mutex::new(answers), asked: Arc::clone(&asked), sent: Arc::clone(&sent) }),
        environment: Box::new(move |name| variables.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned())),
    };
    (automation.with_ai(access), asked, sent)
}

fn session(variables: &'static [(&'static str, &'static str)], answer: &str) -> (Automation, Log) {
    let (a, asked, _) = answering(variables, vec![answer.to_owned()]);
    (a, asked)
}

/// A streamed answer of the chat completions API that says `text`.
fn says(text: &str) -> String {
    format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] }))
}

#[test]
fn a_session_that_was_not_allowed_asks_nobody() {
    let mut a = Automation::new();
    let status = call(&mut a, "ai_status", json!({})).expect("runs");
    assert_eq!(status["allowed"], json!(false), "{status}");
    let refused = call(&mut a, "ai_models", json!({})).expect_err("not allowed").to_string();
    assert!(refused.contains("--allow-ai"), "{refused}");
    assert_eq!(a.ai_warning(), None);
}

#[test]
fn with_no_key_the_free_gateway_answers_and_says_what_that_means() {
    let (mut a, asked) = session(&[], "{\"data\":[{\"id\":\"kilo-auto/free\"},{\"id\":\"some/paid\"}]}");
    let status = call(&mut a, "ai_status", json!({})).expect("runs");
    assert_eq!((status["provider"].as_str(), status["free_gateway"].as_bool()), (Some("kilo"), Some(true)));
    assert!(status["warning"].as_str().is_some_and(|w| w.contains("without an account")), "{status}");
    assert!(a.ai_warning().is_some());
    assert!(asked.lock().expect("lock").is_empty(), "status sends nothing");
    let models = call(&mut a, "ai_models", json!({})).expect("runs");
    assert_eq!(models["models"], json!(["kilo-auto/free"]));
    assert_eq!(asked.lock().expect("lock").as_slice(), ["https://api.kilo.ai/api/gateway/models"]);
}

#[test]
fn a_key_names_the_provider_and_is_never_shown() {
    let (mut a, asked) = session(&[("MISTRAL_API_KEY", "very-secret-key")], "{\"data\":[{\"id\":\"mistral-small-latest\"}]}");
    let status = call(&mut a, "ai_status", json!({})).expect("runs");
    assert_eq!(
        (status["provider"].as_str(), status["key"].as_str(), status["free_gateway"].as_bool()),
        (Some("mistral"), Some("environment"), Some(false))
    );
    assert!(!status.to_string().contains("very-secret"));
    assert_eq!(a.ai_warning(), None);
    let models = call(&mut a, "ai_models", json!({ "provider": "mistral" })).expect("runs");
    assert_eq!(models["count"], 1);
    assert_eq!(asked.lock().expect("lock").as_slice(), ["https://api.mistral.ai/v1/models"]);
    let other = call(&mut a, "ai_models", json!({ "provider": "openai" })).expect_err("no key").to_string();
    assert!(other.contains("OPENAI_API_KEY"), "{other}");
}

#[test]
fn a_fix_is_checked_before_it_is_offered_and_changes_nothing_until_asked_to() {
    let answer = says(r#"{"changes":[{"line":2,"old":"<b>one</c>","new":"<b>one</b>","why":"the end tag"}]}"#);
    let (mut a, _, sent) = answering(&[], vec![answer]);
    let text = "<a>\r\n <b>one</c>\r\n</a>\r\n";
    let found = call(&mut a, "ai_fix", json!({ "text": text })).expect("runs");
    assert_eq!((found["asked"].as_u64() >= Some(1), found["still_there"].as_u64(), found["attempts"].as_u64()), (true, Some(0), Some(1)), "{found}");
    assert_eq!((found["added"].clone(), found["applied"].clone(), found.get("text")), (json!([]), json!(false), None), "{found}");
    assert_eq!(found["changes"][0]["with"], "b", "{found}");
    assert!(sent.lock().expect("lock")[0].contains("2|  <b>one</c>"), "the document is what is sent");
    let applied = call(&mut a, "ai_fix", json!({ "text": text, "apply": true })).expect("runs");
    assert_eq!(applied["text"], "<a>\r\n <b>one</b>\r\n</a>\r\n", "{applied}");
}

#[test]
fn a_second_opinion_on_an_invoice_pdf_quotes_the_page_and_the_quote_is_looked_for() {
    let dir = tempfile::tempdir().expect("dir");
    let invoice = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");
    std::fs::write(dir.path().join("i.xml"), invoice).expect("writes");
    let answer = says(
        r#"{"summary":"One thing.","observations":[{"topic":"Number","note":"Seen.","page":1,"quote":"RE-2026-0001","serious":false},{"topic":"Skonto","note":"Made up.","page":1,"quote":"5 % Skonto","serious":true}]}"#,
    );
    let (mut a, asked, sent) = answering_to(Automation::with_root(dir.path()).expect("root"), &[], vec![answer]);
    call(&mut a, "einvoice_render_pdf", json!({ "path": "i.xml", "out": "i.pdf" })).expect("a PDF");
    let found = call(&mut a, "ai_check_invoice", json!({ "path": "i.pdf", "answer_in": "de", "show_sent": true })).expect("runs");
    assert_eq!(found["summary"], "One thing.");
    let seen: Vec<(Value, Value)> =
        found["observations"].as_array().expect("list").iter().map(|o| (o["topic"].clone(), o["on_page"].clone())).collect();
    assert_eq!(seen, [(json!("Skonto"), json!(false)), (json!("Number"), json!(true))], "{found}");
    assert_eq!((found["pictures_sent"].clone(), asked.lock().expect("log").len()), (json!([]), 1));
    let body = sent.lock().expect("log")[0].clone();
    assert!(body.contains("German") && body.contains("RE-2026-0001") && found["sent"].as_str().is_some_and(|s| s.contains("on the pages")), "{body}");
    assert!(call(&mut a, "ai_check_invoice", json!({ "text": "<a/>", "pdf": "i.pdf" })).is_err(), "no invoice, nobody asked");
    assert_eq!(asked.lock().expect("log").len(), 1);
}

#[test]
fn a_problem_is_explained_in_the_language_asked_for_and_nothing_changes() {
    let (mut a, asked) = session(&[], &says("Das Ende passt nicht zum Anfang."));
    let text = "<a>\n <b>one</c>\n</a>\n";
    let found = call(&mut a, "ai_explain", json!({ "text": text, "answer_in": "de", "show_sent": true })).expect("runs");
    assert_eq!(found["explanation"], "Das Ende passt nicht zum Anfang.");
    assert_eq!(found["line"], 2);
    let sent = found["sent"].as_str().expect("sent");
    assert!(sent.contains("Answer in German") && sent.contains("on line 2: "), "{sent}");
    assert_eq!(asked.lock().expect("log").len(), 1);

    // Nothing is wrong on line 1, so nobody is asked.
    let none = call(&mut a, "ai_explain", json!({ "text": text, "line": 1 })).expect("runs");
    assert!(none["message"].as_str().is_some_and(|m| m.contains("nobody was asked")), "{none}");
    assert_eq!(asked.lock().expect("log").len(), 1);
}

#[test]
fn values_are_filled_in_and_those_the_grammar_refuses_stay() {
    // An NMTOKEN cannot hold a space.
    let first = says(r#"{"values":{"1":"two words","2":"Berta"}}"#);
    let second = says(r#"{"values":{"1":"B7"}}"#);
    let (mut a, _, sent) = answering(&[], vec![first, second]);
    let text = "<!DOCTYPE p [<!ELEMENT p (#PCDATA)><!ATTLIST p n NMTOKEN #REQUIRED>]>\n<p n=\"x\">string</p>";
    let done = call(&mut a, "ai_fill_values", json!({ "text": text, "description": "a person", "apply": true })).expect("runs");
    let changes = done["changes"].as_array().expect("changes");
    assert_eq!((done["checked_against_grammar"].as_bool(), done["refused"].as_u64(), changes.len()), (Some(true), Some(0), 2), "{done}");
    assert_eq!(done["attempts"].as_u64(), Some(2));
    assert!(done["text"].as_str().expect("text").ends_with("<p n=\"B7\">Berta</p>"), "{done}");
    let sent = sent.lock().expect("log").join("\n");
    assert!(sent.contains("a person") && sent.contains("/p/@n"), "{sent}");
}

#[test]
fn values_are_held_against_a_schema_the_document_does_not_name() {
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"n\" type=\"xs:int\"/></xs:schema>";
    let folder = tempfile::tempdir().expect("folder");
    let schema = folder.path().join("n.xsd");
    std::fs::write(&schema, xsd).expect("written");
    let (mut a, _, _) = answering(&[], vec![says(r#"{"values":{"1":"seven"}}"#), says(r#"{"values":{"1":"7"}}"#)]);
    let path = schema.to_str().expect("a name");
    let done = call(&mut a, "ai_fill_values", json!({ "text": "<n>0</n>", "schema_path": path, "apply": true })).expect("runs");
    assert_eq!(done["text"].as_str(), Some("<n>7</n>"), "{done}");
    assert_eq!((done["checked_against_grammar"].as_bool(), done["attempts"].as_u64()), (Some(true), Some(2)));
    // A session confined to a folder reads no schema outside it.
    let inside = tempfile::tempdir().expect("folder");
    let (_, asked, _) = answering(&[], Vec::new());
    let mut confined = Automation::with_root(inside.path()).expect("root").with_ai(AiAccess {
        transport: Box::new(Answers { answers: Mutex::new(Vec::new()), asked: Arc::clone(&asked), sent: Log::default() }),
        environment: Box::new(|_| None),
    });
    let outside = call(&mut confined, "ai_fill_values", json!({ "text": "<n>0</n>", "schema_path": path }));
    assert!(outside.is_err() && asked.lock().expect("log").is_empty(), "the root is kept: {outside:?}");
}

#[test]
fn a_transformation_is_written_from_the_outline_and_run_here() {
    let answer = "output: text\nThe ids.\n```xquery\ndeclare variable $input external;\nstring-join(parse-json($input)?items?*?id, ',')\n```";
    let (mut a, _, sent) = answering(&[], vec![says(answer)]);
    let text = r#"{"items": [{"id": "A", "note": "n"}, {"id": "B"}]}"#;
    let made = call(&mut a, "ai_transform", json!({ "text": text, "language": "json", "wish": "the ids, comma separated" })).expect("runs");
    assert_eq!((made["output"].as_str(), made["why"].as_str()), (Some("A,B"), Some("The ids.")), "{made}");
    let sent = sent.lock().expect("log").join("\n");
    assert!(sent.contains("the ids, comma separated") && sent.contains("$.items[].id (2)"), "{sent}");
    let refused = call(&mut a, "ai_transform", json!({ "text": "<p>", "language": "html", "wish": "x" })).expect_err("not data");
    assert!(refused.to_string().contains("XML, JSON and YAML"), "{refused}");
}

#[test]
fn a_query_is_written_from_the_outline_and_run() {
    let (mut a, _, sent) = answering(&[], vec![says(r#"{"expression":"//item[qty > 10]","why":"big ones"}"#)]);
    let text = "<order note=\"secret-word-in-a-long-document\"><item><qty>2</qty></item><item><qty>12</qty></item></order>";
    let found = call(&mut a, "ai_query", json!({ "text": text, "wish": "items of more than ten" })).expect("runs");
    assert_eq!((found["expression"].as_str(), found["count"].as_u64()), (Some("//item[qty > 10]"), Some(1)), "{found}");
    let sent = sent.lock().expect("log").join("\n");
    assert!(sent.contains("items of more than ten") && sent.contains("/order/item/qty (2)"), "{sent}");
    let refused = call(&mut a, "ai_query", json!({ "text": "{}", "language": "json", "wish": "x" })).expect_err("not XML");
    assert!(refused.to_string().contains("XML"), "{refused}");
}

#[test]
fn an_answer_that_does_not_do_is_asked_about_once_more_and_a_schema_has_the_last_word() {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(
        folder.path().join("q.xsd"),
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"q\" type=\"xs:int\"/></xs:schema>",
    )
    .expect("written");
    let document = folder.path().join("q.xml");
    std::fs::write(&document, "<q xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"q.xsd\">two</q>\n")
        .expect("written");
    let wrong = says(r#"{"changes":[{"line":1,"old":">two<","new":">zwei<"}]}"#);
    let right = says(r#"{"changes":[{"line":1,"old":">two<","new":">2<"}]}"#);
    let (mut a, asked, sent) = answering(&[], vec![wrong, right]);
    let found = call(&mut a, "ai_fix", json!({ "path": document.to_str().expect("a name") })).expect("runs");
    assert_eq!((found["fixed"].as_u64(), found["still_there"].as_u64(), found["attempts"].as_u64()), (Some(1), Some(0), Some(2)), "{found}");
    assert_eq!(found["changes"][0]["with"], "2");
    assert_eq!(asked.lock().expect("lock").len(), 2);
    assert!(sent.lock().expect("lock")[1].contains("That did not work"), "the second question says why");
    // A text with nothing wrong is not sent at all.
    let fine = call(&mut a, "ai_fix", json!({ "text": "<a/>" })).expect("runs");
    assert_eq!(fine["asked"], 0, "{fine}");
    assert_eq!(asked.lock().expect("lock").len(), 2);
}

#[test]
fn an_invoice_pdf_is_read_into_xml_with_sums_of_our_own_that_are_held_against_the_pages() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml")).expect("writes");
    let answer =
        says(r#"{"invoice":{"number":"RE-2026-0001","lines":[{"name":"Beratung","net_price":1,"vat_rate":19}]},"unsure":["lines.1.net_price"]}"#);
    let (mut a, asked, sent) = answering_to(Automation::with_root(dir.path()).expect("root"), &[], vec![answer.clone(), answer]);
    call(&mut a, "einvoice_render_pdf", json!({ "path": "i.xml", "out": "i.pdf" })).expect("a PDF");
    let found = call(&mut a, "ai_read_invoice", json!({ "pdf": "i.pdf", "output": "made.xml" })).expect("runs");
    let status = |path: &str| found["values"].as_array().expect("list").iter().find(|v| v["path"] == path).map(|v| v["status"].clone());
    assert_eq!(status("number"), Some(json!("found")), "{found}");
    assert_ne!(status("totals.tax_inclusive"), Some(json!("found")), "1.19 is not what the pages say: {found}");
    assert_eq!((found["totals"]["with_vat"].as_str(), found["valid"].as_bool()), (Some("1.19"), Some(false)), "{found}");
    assert_eq!(found["unsure"], json!(["lines.1.net_price"]));
    assert!(std::fs::read_to_string(dir.path().join("made.xml")).expect("written").contains("RE-2026-0001"));
    assert!(sent.lock().expect("log")[0].contains("RE-2026-0001"), "the pages are what is sent");
    let again = call(&mut a, "ai_read_invoice", json!({ "pdf": "i.pdf", "output": "made.xml" })).expect_err("not replaced unasked").to_string();
    assert!(again.contains("overwrite"), "{again}");
    assert!(call(&mut a, "ai_read_invoice", json!({ "pdf": "../i.pdf" })).is_err(), "outside the root");
    assert_eq!(asked.lock().expect("log").len(), 2);
}
