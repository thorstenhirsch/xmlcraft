//! Generate Schema and Generate Sample XML in the real shell: the work is done on worker threads, so these tests wait for it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::Modifiers;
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

fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&Harness<'static, XmlCraftApp>) -> bool) {
    let started = Instant::now();
    while !done(h) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

/// Wait for the schema or DTD that Generate Sample XML reads in the background: the form says it is reading until then. The form has to
/// be drawn first: before that the words are not there either, and a wait that only looks for their absence is over before it begins (and
/// the combo box is then opened on a form that has nothing to offer yet, on a machine that is slow to start a thread).
fn wait_until_read(h: &mut Harness<'static, XmlCraftApp>, what: &str) {
    h.run_steps(3);
    wait(h, what, |h| h.query_by_label("Reading the schema…").is_none());
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    wait(h, "the first analysis", |h| h.state().problems().is_some());
}

fn names(h: &Harness<'static, XmlCraftApp>) -> Vec<String> {
    h.state().session.documents().iter().map(|d| d.name().to_owned()).collect()
}

fn text_of(h: &Harness<'static, XmlCraftApp>, name: &str) -> String {
    h.state().session.documents().iter().find(|d| d.name() == name).map(|d| d.editor().text()).unwrap_or_default()
}

const ORDER: &str = "<order id=\"7\"><item sku=\"a\">Tea</item><item sku=\"b\">Coffee</item></order>";
const SCHEMA: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element name=\"order\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:int\"/><xs:element name=\"item\" type=\"xs:string\" maxOccurs=\"unbounded\"/></xs:sequence></xs:complexType></xs:element><xs:element name=\"note\" type=\"xs:string\"/></xs:schema>";

#[test]
fn generate_schema_makes_a_new_document_from_the_one_being_shown() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xml", ORDER));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    assert!(h.query_by_label("Generate Schema").is_some(), "the form is up");
    h.get_by_label("Generate").click();
    wait(&mut h, "the schema", |h| names(h).contains(&"schema.xsd".to_owned()));
    let schema = text_of(&h, "schema.xsd");
    assert!(schema.contains("<xs:element name=\"order\">") && schema.contains("name=\"id\" use=\"required\" type=\"xs:integer\""), "{schema}");
    assert!(h.query_by_label("Generate Schema").is_none(), "the form is gone");
    let shown = h.state().session.active_document().expect("shown");
    assert_eq!(shown.name(), "schema.xsd", "the new document is the one shown");
    assert!(shown.is_dirty() && shown.path().is_none(), "it is not a file yet, so closing it asks");
    assert!(h.state().status.contains("schema.xsd"), "{}", h.state().status);
}

#[test]
fn the_options_of_the_form_are_the_options_of_the_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xml", ORDER));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.get_by_label("DTD").click();
    h.run_steps(2);
    h.get_by_label("Generate").click();
    wait(&mut h, "the DTD", |h| names(h).contains(&"schema.dtd".to_owned()));
    let dtd = text_of(&h, "schema.dtd");
    assert!(dtd.contains("<!ELEMENT order (item+)>") && dtd.contains("<!ATTLIST order"), "{dtd}");
    // Another layout.
    h.get_by_label("order.xml").click();
    h.run_steps(2);
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.get_by_label("Venetian blind").click();
    h.run_steps(2);
    h.get_by_label("Generate").click();
    wait(&mut h, "the schema", |h| names(h).iter().filter(|n| *n == "schema.xsd").count() == 1);
    assert!(text_of(&h, "schema.xsd").contains("<xs:complexType name=\"orderType\">"), "{}", text_of(&h, "schema.xsd"));
}

#[test]
fn several_open_documents_can_be_learned_from_together() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "a.xml", "<r><a/></r>"));
    open(&mut h, &file(dir.path(), "b.xml", "<r><a/><b/></r>"));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    assert!(h.query_by_label("LEARN FROM").is_some(), "with more than one document, they are listed");
    // The one that is shown is checked; add the other (its name is also on a tab, so ask for the check box).
    h.get_by_role_and_label(egui::Role::CheckBox, "a.xml").click();
    h.run_steps(2);
    h.get_by_label("Generate").click();
    wait(&mut h, "the schema", |h| names(h).contains(&"schema.xsd".to_owned()));
    let schema = text_of(&h, "schema.xsd");
    assert!(schema.contains("<xs:element name=\"b\" minOccurs=\"0\">"), "b is in only one of the documents: {schema}");
}

#[test]
fn a_document_that_is_not_well_formed_is_said_in_the_form_and_nothing_is_made() {
    let mut h = shell();
    assert!(!h.state_mut().execute("xml.generate_schema"), "nothing is open");
    h.state_mut().session.new_document();
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().load("<a><b></a>");
    h.run_steps(3);
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.get_by_label("Generate").click();
    wait(&mut h, "the answer", |h| h.query_by_label_contains("is not well-formed").is_some());
    assert!(h.query_by_label("Generate Schema").is_some(), "the form stays, for another try");
    assert_eq!(names(&h).len(), 1, "nothing was made");
}

#[test]
fn cancel_and_escape_close_the_form_without_making_anything() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xml", ORDER));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.query_by_label("Generate Schema").is_none());
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Generate Schema").is_none());
    assert_eq!(names(&h), vec!["order.xml".to_owned()]);
}

#[test]
fn generate_sample_reads_the_schema_and_makes_a_document_that_names_its_roots() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xsd", SCHEMA));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait_until_read(&mut h, "the schema to be read");
    assert!(h.query_by_label("Generate Sample XML").is_some());
    // The elements it can start with are offered.
    h.get_by_label("The element to start with").click();
    h.run_steps(3);
    assert!(h.query_by_label("order").is_some() && h.query_by_label("note").is_some());
    h.get_by_label("note").click();
    h.run_steps(2);
    h.get_by_label("Generate").click();
    wait(&mut h, "the sample", |h| names(h).contains(&"sample.xml".to_owned()));
    let sample = text_of(&h, "sample.xml");
    assert!(sample.contains("<note>string</note>") && !sample.contains("<order"), "{sample}");
    assert!(h.query_by_label("Generate Sample XML").is_none());
}

#[test]
fn the_options_of_generate_sample_shape_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.xsd", SCHEMA));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait_until_read(&mut h, "the schema to be read");
    h.get_by_label("Element name").click();
    h.run_steps(2);
    h.get_by_label("Say where the schema is (xsi:schemaLocation)").click();
    h.run_steps(2);
    h.get_by_label("Generate").click();
    wait(&mut h, "the sample", |h| names(h).contains(&"sample.xml".to_owned()));
    let sample = text_of(&h, "sample.xml");
    assert!(sample.contains("<item>item</item>") && sample.contains("xsi:noNamespaceSchemaLocation=\"order.xsd\""), "{sample}");
}

#[test]
fn generate_sample_from_a_dtd_and_from_something_that_is_no_grammar() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "lib.dtd", "<!ELEMENT lib (book+)>\n<!ELEMENT book (#PCDATA)>\n"));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait_until_read(&mut h, "the DTD to be read");
    h.get_by_label("Generate").click();
    wait(&mut h, "the sample", |h| names(h).contains(&"sample.xml".to_owned()));
    assert!(text_of(&h, "sample.xml").contains("<lib>") && text_of(&h, "sample.xml").contains("<book>"), "{}", text_of(&h, "sample.xml"));
    // A document that is no grammar and names none is told so, and the button stays off.
    open(&mut h, &file(dir.path(), "plain.xml", "<a><b/></a>"));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait(&mut h, "the answer", |h| h.query_by_label_contains("names no DTD and no XML Schema").is_some());
    assert!(h.query_by_label("Generate Sample XML").is_some(), "the form stays");
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    let before = names(&h).len();
    h.key_press_modifiers(Modifiers::NONE, egui::Key::F8);
    h.run_steps(2);
    assert_eq!(names(&h).len(), before, "nothing was made");
}

#[test]
fn a_schema_that_is_open_and_being_edited_is_what_the_sample_is_made_from() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "order.xsd", SCHEMA);
    open(&mut h, &path);
    let editor = h.state_mut().session.active_document_mut().expect("shown").editor_mut();
    let at = editor.text().find("name=\"note\"").expect("the element");
    assert!(editor.apply_edits(&[xmlcraft_text::Edit { range: at + 6..at + 10, text: "memo".to_owned() }]));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait_until_read(&mut h, "the schema to be read");
    h.get_by_label("The element to start with").click();
    h.run_steps(3);
    assert!(h.query_by_label("memo").is_some() && h.query_by_label("note").is_none(), "the unsaved text is what was read");
}

#[test]
fn generate_json_schema_makes_a_schema_from_the_data_document_being_shown_on_a_worker() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "order.json", "{\"name\": \"a\", \"age\": 3, \"home\": {\"city\": \"x\"}}"));
    assert!(h.state_mut().execute("file.generate_schema"));
    wait(&mut h, "the schema", |h| names(h).contains(&"schema.json".to_owned()));
    let schema = text_of(&h, "schema.json");
    assert!(
        schema.contains("\"$schema\": \"https://json-schema.org/draft/2020-12/schema\"")
            && schema.contains("\"age\": {\n      \"type\": \"integer\"")
            && schema.contains("\"required\": [\n    \"age\",\n    \"home\",\n    \"name\"\n  ]"),
        "{schema}"
    );
    assert_eq!(h.state().session.active_document().map(|d| d.name().to_owned()), Some("schema.json".to_owned()));
    // An XML document is not data to learn from: it is said so, and nothing is made.
    open(&mut h, &file(dir.path(), "a.xml", "<a/>"));
    let before = names(&h).len();
    assert!(h.state_mut().execute("file.generate_schema"));
    h.run_steps(3);
    assert_eq!(names(&h).len(), before);
    assert!(h.state().status.contains("JSON, YAML or BSON"), "{}", h.state().status);
}

#[test]
fn generate_json_sample_makes_a_value_from_the_schema_being_shown_on_a_worker() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(
        &mut h,
        &file(
            dir.path(),
            "schema.json",
            r#"{"type":"object","required":["name"],"properties":{"name":{"type":"string"},"age":{"type":"integer","default":7}}}"#,
        ),
    );
    assert!(h.state_mut().execute("file.generate_sample"));
    wait(&mut h, "the sample", |h| names(h).contains(&"sample.json".to_owned()));
    let sample: serde_json::Value = serde_json::from_str(&text_of(&h, "sample.json")).expect("JSON");
    assert_eq!(sample, serde_json::json!({ "name": "string", "age": 7 }));
    assert_eq!(h.state().session.active_document().map(|d| d.name().to_owned()), Some("sample.json".to_owned()));
    // Something that is not a schema is said so, and makes no document.
    open(&mut h, &file(dir.path(), "plain.json", "{"));
    let before = names(&h).len();
    assert!(h.state_mut().execute("file.generate_sample"));
    wait(&mut h, "the answer", |h| h.state().status.contains("not valid JSON"));
    assert_eq!(names(&h).len(), before, "nothing was made");
}

/// Save the document being shown as `target`, answering the save panel with it.
fn save_as(h: &mut Harness<'static, XmlCraftApp>, target: &Path) {
    h.state_mut().pick_override = Some(vec![target.to_path_buf()]);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::S);
    h.run_steps(4);
}

/// Generate a schema (a DTD when `dtd`) from `order.xml` in `dir`, which leaves the new document shown.
fn generate_from_order(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, dtd: bool) {
    open(h, &file(dir, "order.xml", ORDER));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    if dtd {
        h.get_by_label("DTD").click();
        h.run_steps(3);
    }
    h.get_by_label("Generate").click();
    let name = if dtd { "schema.dtd" } else { "schema.xsd" };
    wait(h, "the grammar", |h| names(h).contains(&name.to_owned()));
}

#[test]
fn a_saved_generated_schema_is_offered_to_the_document_it_came_from_and_one_click_assigns_it() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    generate_from_order(&mut h, dir.path(), false);
    assert!(h.query_by_label("Assign order.xsd to order.xml?").is_none(), "not before it is a file");
    save_as(&mut h, &dir.path().join("order.xsd"));
    assert!(h.query_by_label("Assign order.xsd to order.xml?").is_some(), "{:?}", h.state().status);
    h.get_by_label("Assign").click();
    h.run_steps(4);
    let shown = h.state().session.active_document().expect("shown");
    assert_eq!(shown.name(), "order.xml", "the change is seen");
    let expected = ORDER.replacen(
        "<order id=\"7\"",
        "<order id=\"7\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\"",
        1,
    );
    assert_eq!(shown.editor().text(), expected, "a minimal edit");
    wait(&mut h, "a valid document", |h| h.state().validity() == Some((0, 0)));
    // One undo takes it away, and saving again does not ask again.
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    assert_eq!(text_of(&h, "order.xml"), ORDER);
    assert!(h.state_mut().open_path(&dir.path().join("order.xsd")));
    save_as(&mut h, &dir.path().join("again.xsd"));
    assert!(h.query_by_label("Not Now").is_none(), "offered once");
}

#[test]
fn a_saved_generated_dtd_is_offered_too_and_not_now_leaves_the_document_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    generate_from_order(&mut h, dir.path(), true);
    save_as(&mut h, &dir.path().join("order.dtd"));
    assert!(h.query_by_label("Assign order.dtd to order.xml?").is_some(), "{:?}", h.state().status);
    h.get_by_label("Not Now").click();
    h.run_steps(3);
    assert!(h.query_by_label("Assign order.dtd to order.xml?").is_none());
    assert_eq!(text_of(&h, "order.xml"), ORDER);
}

#[test]
fn a_schema_that_cannot_be_named_says_why_instead_of_offering() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    generate_from_order(&mut h, dir.path(), false);
    // A schema location holds no spaces.
    save_as(&mut h, &dir.path().join("my order.xsd"));
    assert!(h.query_by_label("Not Now").is_none());
    assert!(h.state().status.contains("cannot be assigned to order.xml"), "{}", h.state().status);
}

#[test]
fn generate_sample_makes_one_from_the_schema_the_document_names_starting_as_it_does() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "order.xsd", SCHEMA);
    let mut h = shell();
    let note = "<note xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\">hello</note>";
    open(&mut h, &file(dir.path(), "note.xml", note));
    assert!(h.state_mut().execute("xml.generate_sample"));
    wait_until_read(&mut h, "the schema");
    h.get_by_label("Say where the schema is (xsi:schemaLocation)").click();
    h.run_steps(3);
    h.get_by_label("Generate").click();
    wait(&mut h, "the sample", |h| names(h).contains(&"sample.xml".to_owned()));
    let sample = text_of(&h, "sample.xml");
    // The schema declares `order` first; the document is a `note`, so the sample is one too.
    assert!(sample.contains("<note ") && sample.contains("xsi:noNamespaceSchemaLocation=\"order.xsd\""), "{sample}");
    assert_eq!(text_of(&h, "note.xml"), note, "the document it was made for is not touched");
}

#[test]
fn with_a_schema_for_each_namespace_the_one_of_the_root_element_is_offered() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // The root's namespace sorts after the other one, so it is not simply the first file.
    open(&mut h, &file(dir.path(), "order.xml", "<z:r xmlns:z=\"urn:z\" xmlns:b=\"urn:b\"><b:c/></z:r>"));
    assert!(h.state_mut().execute("xml.generate_schema"));
    h.run_steps(3);
    h.get_by_label("Generate").click();
    wait(&mut h, "both schemas", |h| names(h).contains(&"z.xsd".to_owned()) && names(h).contains(&"b.xsd".to_owned()));
    assert!(h.state_mut().open_path(&dir.path().join("order.xml")));
    let show = |h: &mut Harness<'static, XmlCraftApp>, name: &str| {
        let index = names(h).iter().position(|n| n == name).expect("open");
        h.state_mut().session.set_active(Some(index));
        h.run_steps(3);
    };
    show(&mut h, "b.xsd");
    save_as(&mut h, &dir.path().join("b.xsd"));
    assert!(h.query_by_label("Not Now").is_none(), "not the schema of the root element");
    show(&mut h, "z.xsd");
    save_as(&mut h, &dir.path().join("z.xsd"));
    assert!(h.query_by_label("Assign z.xsd to order.xml?").is_some(), "{}", h.state().status);
}
