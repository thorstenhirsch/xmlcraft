//! The Transform tool window (convert between formats) in the real shell: the form, its options, the preview beside it, and the
//! document it opens.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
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

fn names(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    h.state().session.documents().iter().map(|d| d.name().to_owned()).collect()
}

/// The primary action of the tool (the command bar of a data document has a Convert of its own).
fn convert_button<'h>(h: &'h Harness<'static, XmlCraftApp>) -> egui_kittest::Node<'h> {
    h.get_by_label("Open as New Document")
}

/// Run frames until the preview of the result has come back from its thread (a quarter of a second of quiet comes first).
fn wait_for(h: &mut Harness<'static, XmlCraftApp>, what: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(what).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn text_of(h: &Harness<'static, XmlCraftApp>, name: &str) -> String {
    h.state().session.documents().iter().find(|d| d.name() == name).map(|d| d.editor().text()).unwrap_or_default()
}

#[test]
fn an_xml_document_is_converted_to_json_and_opens_as_a_new_document() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xml", "<order id=\"7\"><item>Tea</item></order>"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    assert!(h.query_by_label("Close Transform").is_some(), "the tool window is up");
    assert!(h.query_by_label("→ order.xml").is_some(), "it says which document it works on");
    h.get_by_label("JSON").click();
    h.run_steps(2);
    convert_button(&h).click();
    h.run_steps(3);
    let json = text_of(&h, "order.json");
    assert!(json.contains("\"@id\": \"7\"") && json.contains("\"item\": \"Tea\""), "{json}");
    let shown = h.state().session.active_document().expect("shown");
    assert_eq!(shown.name(), "order.json", "the new document is the one shown");
    assert!(shown.is_dirty() && shown.path().is_none());
    assert!(names(&h).contains(&"order.xml".to_owned()), "the source is untouched");
    assert!(h.state().status.contains("order.json"), "{}", h.state().status);
}

#[test]
fn json_goes_to_yaml_by_default_and_a_refused_conversion_says_why() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "d.json", "{\"a\": [1, 2]}"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    convert_button(&h).click();
    h.run_steps(3);
    assert_eq!(text_of(&h, "d.yaml"), "a:\n  - 1\n  - 2\n");
    // A list of numbers is not documents: BSON refuses it, and the form stays up with the reason.
    open(&mut h, &file(dir.path(), "e.json", "[1, 2]"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    h.get_by_label("BSON").click();
    h.run_steps(2);
    convert_button(&h).click();
    h.run_steps(3);
    wait_for(&mut h, "cannot be converted");
    assert!(h.query_by_label("Close Transform").is_some(), "the panel stays, with the reason");
    assert!(!names(&h).contains(&"e.bson".to_owned()));
}

#[test]
fn nothing_to_convert_when_nothing_is_open() {
    let mut h = shell();
    assert!(!h.state_mut().execute("file.convert"));
}

#[test]
fn the_options_of_the_form_reach_the_conversion() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "d.json", "{\"a\": 1}"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    h.get_by_label("XML").click();
    h.run_steps(2);
    h.get_by_label("XPath 3.1 (json-to-xml)").click();
    h.run_steps(2);
    convert_button(&h).click();
    h.run_steps(3);
    let xml = text_of(&h, "d.xml");
    assert!(xml.contains("http://www.w3.org/2005/xpath-functions") && xml.contains("<number key=\"a\">1</number>"), "{xml}");
}

#[test]
fn json_lines_are_converted_as_a_list_and_the_same_format_is_not_offered() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "d.jsonl", "{\"a\":1}\n{\"a\":2}\n"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    convert_button(&h).click();
    h.run_steps(3);
    assert_eq!(text_of(&h, "d.yaml"), "- a: 1\n- a: 2\n");
    // Converting a document to the format it is in does nothing: the button is disabled.
    open(&mut h, &file(dir.path(), "e.xml", "<a/>"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    h.get_by_label("XML").click();
    h.run_steps(2);
    convert_button(&h).click();
    h.run_steps(3);
    assert!(h.query_by_label("Close Transform").is_some(), "the panel is still up");
    assert!(convert_button(&h).accesskit_node().is_disabled(), "converting to the format the document is in is not offered");
    assert!(!names(&h).contains(&"e.xml.xml".to_owned()) && names(&h).iter().filter(|n| n.as_str() == "e.xml").count() == 1);
}

#[test]
fn the_indentation_of_the_form_reaches_the_conversion() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "d.yaml", "a:\n  b: 1\n"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    h.get_by_label("4 spaces").click();
    h.run_steps(2);
    convert_button(&h).click();
    h.run_steps(3);
    assert_eq!(text_of(&h, "d.json"), "{\n    \"a\": {\n        \"b\": 1\n    }\n}\n");
}

#[test]
fn the_preview_shows_the_start_of_the_result_and_follows_the_options_and_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "d.json", "{\"a\": [1, 2], \"b\": \"x\"}"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    // JSON goes to YAML first: the preview is the YAML, before anything is opened.
    wait_for(&mut h, "The preview of the result");
    let started = Instant::now();
    while h.query_by_label("The preview of the result").map(|n| n.accesskit_node().value().unwrap_or_default().to_string()).as_deref()
        != Some("a:\n  - 1\n  - 2\nb: x")
    {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waiting for the preview: {:?}",
            h.query_by_label("The preview of the result").map(|n| (n.accesskit_node().value(), n.accesskit_node().label()))
        );
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(names(&h), ["d.json"], "a preview opens nothing");
    // Another option makes another preview.
    h.get_by_label("XML").click();
    h.run_steps(2);
    let started = Instant::now();
    while !h.query_by_label("The preview of the result").is_some_and(|n| n.accesskit_node().value().unwrap_or_default().contains("<a>1</a>")) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the XML preview");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(names(&h), ["d.json"]);
}

#[test]
fn a_long_result_is_previewed_by_its_first_lines_only() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let items: Vec<String> = (0..400).map(|n| n.to_string()).collect();
    open(&mut h, &file(dir.path(), "big.json", &format!("{{\"n\": [{}]}}", items.join(","))));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    wait_for(&mut h, "The first 200 of");
    let shown = h.get_by_label("The preview of the result").accesskit_node().value().unwrap_or_default().to_string();
    assert_eq!(shown.lines().count(), 200, "{}", shown.lines().count());
}

#[test]
fn a_dtd_is_converted_to_an_xml_schema_with_the_files_it_refers_to() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "parts.mod", "<!ELEMENT title (#PCDATA)>\n");
    let dtd = file(dir.path(), "book.dtd", "<!ELEMENT book (title+)>\n<!ENTITY % parts SYSTEM \"parts.mod\">\n%parts;\n");
    let mut h = shell();
    open(&mut h, &dtd);
    assert!(h.state_mut().execute("file.convert"));
    // The preview reads the grammar on a thread; the button waits for it.
    wait_for(&mut h, "From DTD.");
    wait_for(&mut h, "The preview of the result");
    convert_button(&h).click();
    h.run_steps(3);
    let xsd = text_of(&h, "book.xsd");
    assert!(xsd.contains("<xs:schema") && xsd.contains("<xs:element name=\"title\" type=\"xs:string\"/>"), "{xsd}\n{:?}", names(&h));
}

#[test]
fn an_xml_schema_is_offered_as_a_dtd_first_and_can_still_be_read_as_data() {
    let dir = tempfile::tempdir().expect("dir");
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"n\" type=\"xs:int\"/></xs:schema>";
    let mut h = shell();
    open(&mut h, &file(dir.path(), "number.xsd", xsd));
    assert!(h.state_mut().execute("file.convert"));
    wait_for(&mut h, "The preview of the result");
    assert!(h.query_by_label("JSON").is_some(), "a schema is XML too");
    convert_button(&h).click();
    h.run_steps(3);
    let dtd = text_of(&h, "number.dtd");
    assert!(dtd.contains("<!ELEMENT n (#PCDATA)>") && dtd.contains("only text"), "{dtd}\n{:?}", names(&h));
}

#[test]
fn a_json_schema_is_converted_to_an_xml_schema_and_plain_data_is_not_offered_it() {
    let dir = tempfile::tempdir().expect("dir");
    let schema = "{\"$schema\": \"https://json-schema.org/draft/2020-12/schema\", \"type\": \"object\", \"required\": [\"order\"], \
                  \"properties\": {\"order\": {\"type\": \"integer\"}}}";
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.schema.json", schema));
    assert!(h.state_mut().execute("file.convert"));
    wait_for(&mut h, "From JSON Schema.");
    wait_for(&mut h, "The preview of the result");
    assert!(h.query_by_label("XML Schema").is_some() && h.query_by_label("YAML").is_some());
    convert_button(&h).click();
    h.run_steps(3);
    let xsd = text_of(&h, "order.xsd");
    assert!(xsd.contains("<xs:element name=\"order\" type=\"xs:integer\"/>"), "{xsd}\n{:?}", names(&h));
    open(&mut h, &file(dir.path(), "data.json", "{\"order\": 1}"));
    assert!(h.state_mut().execute("file.convert"));
    h.run_steps(3);
    assert!(h.query_by_label("XML Schema").is_none() && h.query_by_label("YAML").is_some(), "data is only offered the data formats");
}

#[test]
fn an_xml_schema_can_be_converted_to_a_json_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"n\" type=\"xs:int\"/></xs:schema>";
    let mut h = shell();
    open(&mut h, &file(dir.path(), "number.xsd", xsd));
    assert!(h.state_mut().execute("file.convert"));
    wait_for(&mut h, "The preview of the result");
    h.get_by_label("JSON Schema").click();
    h.run_steps(2);
    // (The preview of the DTD stays on screen until the new one is there.)
    let started = Instant::now();
    while h.query_by_label_contains("Working out the preview").is_some() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the JSON Schema");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    convert_button(&h).click();
    h.run_steps(3);
    let schema = text_of(&h, "number.schema.json");
    assert!(schema.contains("\"integer\"") && schema.contains("draft/2020-12"), "{schema}\n{:?}", names(&h));
}
