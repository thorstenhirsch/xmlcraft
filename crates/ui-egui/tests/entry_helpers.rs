//! Entry Helpers in the real shell: the grammar of the DTD is read on a worker thread, so these tests wait for it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::Modifiers;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(0.02).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn wait(h: &mut Harness<'static, XmlCraftApp>, what: &str, done: impl Fn(&XmlCraftApp) -> bool) {
    let started = Instant::now();
    while !done(h.state()) {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

/// Open a document and put the caret at `¦` of `marked`.
fn open_at(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, marked: &str) {
    let caret = marked.find('¦').expect("a marker");
    let text = marked.replacen('¦', "", 1);
    // Each document is a file of its own: opening a path again would show the document that is open.
    let name = format!("doc{}.xml", h.state().session.documents().len());
    let path = file(dir, &name, &text);
    assert!(h.state_mut().open_path(&path));
    wait(h, "the grammar", |app| app.has_grammar());
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(6);
}

fn text(h: &Harness<'static, XmlCraftApp>) -> String {
    h.state().session.active_document().expect("shown").editor().text()
}

/// A double click on the row `label`. Time passes first, so that an earlier click is not counted with these.
fn double_click(h: &mut Harness<'static, XmlCraftApp>, label: &str) {
    h.run_steps(30);
    // The name of an element is the label of its row here and of its row in the Outline, which follows an edit a little later (on a
    // worker): the row to click is the only one when the Outline has caught up.
    let started = Instant::now();
    while h.query_all_by_label(label).count() > 1 && started.elapsed() < Duration::from_secs(10) {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    let at = h.get_by_label(label).rect().center();
    h.hover_at(at);
    for pressed in [true, false, true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
}

const DTD: &str = "<!DOCTYPE r [<!ELEMENT r (a, b?, s?)><!ELEMENT a EMPTY><!ATTLIST a id ID #REQUIRED kind (p|q) #IMPLIED><!ELEMENT b (#PCDATA)><!ELEMENT s (b)>\
                   <!ENTITY e 'text'>]>";

#[test]
fn the_elements_the_content_model_allows_here_are_listed_with_the_required_ones_marked() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r>¦</r>"));
    assert!(h.query_by_label("a (required)").is_some(), "a must come first");
    assert!(h.query_by_label("b").is_none(), "b may only come after a");
    // After a, b may come and nothing is required.
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    assert!(h.query_by_label("b").is_some() && h.query_by_label("a (required)").is_none());
}

#[test]
fn a_double_click_puts_an_element_with_what_it_requires_and_undo_takes_it_back() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let marked = format!("{DTD}<r>¦</r>");
    open_at(&mut h, dir.path(), &marked);
    double_click(&mut h, "a (required)");
    assert_eq!(text(&h), format!("{DTD}<r><a id=\"p\"/></r>").replace("id=\"p\"", "id=\"\""));
    // The caret is in the value that has to be filled in.
    let doc = h.state().session.active_document().expect("shown");
    let caret = doc.editor().primary().head();
    assert_eq!(&doc.editor().text()[caret - 7..caret], "<a id=\"", "{}", doc.editor().text());
    // One undo takes it away.
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    assert_eq!(text(&h), marked.replacen('¦', "", 1));
}

#[test]
fn the_option_decides_whether_the_children_a_declaration_requires_are_put_too() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    double_click(&mut h, "s");
    assert_eq!(text(&h), format!("{DTD}<r><a id='1'/><s><b></b></s></r>"), "the option is on at first");
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    h.get_by_label("Insert required content").click();
    h.run_steps(3);
    double_click(&mut h, "s");
    assert_eq!(text(&h), format!("{DTD}<r><a id='1'/><s></s></r>"), "off: just the element");
}

#[test]
fn attributes_of_the_element_are_offered_and_added_to_its_start_tag() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1' ¦/></r>"));
    // An attribute that is given is greyed and does not go in twice.
    double_click(&mut h, "id (required)");
    assert!(!text(&h).contains("id='1' id"), "{}", text(&h));
    double_click(&mut h, "kind");
    assert_eq!(text(&h), format!("{DTD}<r><a id='1' kind=\"p\" /></r>"), "the first value of an enumeration is the start");
}

#[test]
fn an_entity_is_put_as_a_reference() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/><b>¦</b></r>"));
    double_click(&mut h, "&e;");
    assert_eq!(text(&h), format!("{DTD}<r><a id='1'/><b>&e;</b></r>"));
}

#[test]
fn a_relax_ng_schema_that_cannot_be_read_is_said() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "a.xml", "<?xml-model href=\"r.rng\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>\n<r/>");
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.query_by_label("No schema to show").is_none() && started.elapsed() < Duration::from_secs(10) {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.query_by_label("No schema to show").is_some());
    assert!(h.query_by_label("No DTD or schema").is_none());
}

#[test]
fn a_relax_ng_schema_lists_what_may_come_and_a_double_click_puts_it_with_what_it_requires() {
    let dir = tempfile::tempdir().expect("dir");
    file(
        dir.path(),
        "list.rnc",
        "start = element list { item+ }\nitem = element item { attribute n { \"one\" | \"two\" }, element name { text } }\n",
    );
    let mut h = shell();
    let head = "<?xml-model href=\"list.rnc\" type=\"application/relax-ng-compact-syntax\"?>\n";
    open_at(&mut h, dir.path(), &format!("{head}<list>¦</list>"));
    assert!(h.query_by_label("item (required)").is_some(), "one item must come");
    double_click(&mut h, "item (required)");
    assert_eq!(text(&h), format!("{head}<list><item n=\"one\"><name></name></item></list>"));
}

#[test]
fn a_docbook_document_that_names_no_schema_is_offered_from_the_one_that_ships() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), "<article xmlns=\"http://docbook.org/ns/docbook\" version=\"5.1\">\n<title>T</title>\n¦\n</article>");
    assert!(h.query_by_label("para").is_some(), "what DocBook allows after a title");
    assert!(h.query_by_label_contains("ships with XmlCraft").is_some(), "and that it is only an offer is said");
    h.run_steps(30);
    assert!(h.state().underlined().is_empty(), "but it is not checked against a schema it does not name");
}

#[test]
fn a_document_without_a_doctype_says_so() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "plain.xml", "<r><a/></r>");
    assert!(h.state_mut().open_path(&path));
    h.run_steps(8);
    assert!(h.query_by_label("No DTD or schema").is_some());
}

#[test]
fn a_doctype_too_big_to_read_says_so() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let doctype = format!("<!DOCTYPE r [<!--{}--><!ELEMENT r ANY>]>", " ".repeat(xmlcraft_engine::schema::MAX_DOCTYPE_BYTES));
    let path = file(dir.path(), "big.xml", &format!("{doctype}<r/>"));
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.query_by_label("No DTD to show").is_none() {
        assert!(started.elapsed() < Duration::from_secs(20), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.query_by_label("Reading the DTD…").is_none());
}

fn edit(h: &mut Harness<'static, XmlCraftApp>, range: std::ops::Range<usize>, with: &str) {
    let doc = h.state_mut().session.active_document_mut().expect("shown");
    assert!(doc.editor_mut().apply_edits(&[xmlcraft_text::Edit::replace(range, with)]));
    h.run_steps(8);
}

#[test]
fn the_choices_follow_the_text_when_the_caret_stays_where_it_is() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    assert!(h.query_by_label("b").is_some() && h.query_by_label("a (required)").is_none());
    // The same number of bytes before the caret, and `a` is not there any more.
    let at = DTD.len() + "<r>".len();
    edit(&mut h, at..at + "<a id='1'/>".len(), "<!--1234-->");
    assert_eq!(h.state().session.active_document().expect("shown").editor().primary().head(), at + 11);
    assert!(h.query_by_label("a (required)").is_some() && h.query_by_label("b").is_none());
}

#[test]
fn what_is_selected_is_replaced_by_what_is_put() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><!--c-->¦</r>"));
    let caret = h.state().session.active_document().expect("shown").editor().primary().head();
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret - "<!--c-->".len(), caret);
    h.run_steps(6);
    double_click(&mut h, "a (required)");
    assert_eq!(text(&h), format!("{DTD}<r><a id=\"\"/></r>"));
}

#[test]
fn taking_the_doctype_away_takes_the_choices_away() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r>¦</r>"));
    assert!(h.query_by_label("a (required)").is_some());
    edit(&mut h, 0..DTD.len(), "");
    // The grammar goes when the worker has read the text again; on a busy machine that is not within the first frames.
    wait(&mut h, "the grammar to go", |app| !app.has_grammar());
    assert!(h.query_by_label("No DTD or schema").is_some() && h.query_by_label("a (required)").is_none());
    assert!(!h.state().has_grammar());
}

// --- an XML Schema -------------------------------------------------------------------------------------------------------------------

const XSD: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:o\" elementFormDefault=\"qualified\">\
    <xs:element name=\"order\"><xs:complexType><xs:sequence>\
      <xs:element name=\"customer\" type=\"xs:string\"/>\
      <xs:element name=\"state\"><xs:simpleType><xs:restriction base=\"xs:string\"><xs:enumeration value=\"open\"/><xs:enumeration value=\"closed\"/><xs:enumeration value=\"r&amp;d\"/></xs:restriction></xs:simpleType></xs:element>\
      <xs:element name=\"item\" minOccurs=\"0\" maxOccurs=\"unbounded\"><xs:complexType><xs:sequence><xs:element name=\"note\" type=\"xs:string\"/></xs:sequence>\
        <xs:attribute name=\"sku\" type=\"xs:string\" use=\"required\"/>\
        <xs:attribute name=\"kind\"><xs:simpleType><xs:restriction base=\"xs:string\"><xs:enumeration value=\"pen\"/><xs:enumeration value=\"ink\"/></xs:restriction></xs:simpleType></xs:attribute></xs:complexType></xs:element>\
    </xs:sequence></xs:complexType></xs:element></xs:schema>";

const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";

/// An instance document of the schema, with its content `inside` (the caret `¦` may be in it).
fn instance(inside: &str) -> String {
    format!("<order xmlns=\"urn:o\" {XSI} xsi:schemaLocation=\"urn:o order.xsd\">{inside}</order>")
}

/// Replace the whole text of the document being shown.
fn replace_text(h: &mut Harness<'static, XmlCraftApp>, with: &str) {
    let len = text(h).len();
    edit(h, 0..len, with);
}

fn with_schema(dir: &Path) {
    file(dir, "order.xsd", XSD);
}

#[test]
fn what_a_schema_allows_here_is_listed_with_the_required_ones_marked() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    open_at(&mut h, dir.path(), &instance("¦"));
    assert!(h.query_by_label("customer (required)").is_some(), "customer must come first");
    assert!(h.query_by_label("state").is_none(), "state only after customer");
    open_at(&mut h, dir.path(), &instance("<customer/><state/>¦"));
    assert!(h.query_by_label("item").is_some() && h.query_by_label("customer (required)").is_none());
}

#[test]
fn a_double_click_puts_the_element_with_what_the_schema_requires_and_undo_takes_it_back() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    let marked = instance("<customer/><state/>¦");
    open_at(&mut h, dir.path(), &marked);
    double_click(&mut h, "item");
    assert_eq!(text(&h), instance("<customer/><state/><item sku=\"\"><note></note></item>"), "the required attribute and child are in");
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    assert_eq!(text(&h), marked.replacen('¦', "", 1));
    // With the option off, only the element and what it needs for itself.
    h.get_by_label("Insert required content").click();
    h.run_steps(3);
    double_click(&mut h, "item");
    assert_eq!(text(&h), instance("<customer/><state/><item sku=\"\"></item>"));
}

#[test]
fn the_attributes_of_the_type_are_added_to_the_start_tag_with_the_first_value_it_lists() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    open_at(&mut h, dir.path(), &instance("<customer/><state/><item sku='1' ¦/>"));
    double_click(&mut h, "sku (required)");
    assert!(!text(&h).contains("sku='1' sku"), "an attribute that is given does not go in twice: {}", text(&h));
    double_click(&mut h, "kind");
    assert!(text(&h).contains("<item sku='1' kind=\"pen\" />"), "{}", text(&h));
}

#[test]
fn the_values_of_the_type_of_an_element_are_listed_and_put_as_text() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    open_at(&mut h, dir.path(), &instance("<customer/><state>¦</state>"));
    assert!(h.query_by_label("open").is_some() && h.query_by_label("closed").is_some());
    double_click(&mut h, "closed");
    assert_eq!(text(&h), instance("<customer/><state>closed</state>"));
    // A value with markup characters is put as text.
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    h.run_steps(8);
    double_click(&mut h, "r&d");
    assert_eq!(text(&h), instance("<customer/><state>r&amp;d</state>"));
}

#[test]
fn the_schema_is_not_loaded_again_for_what_is_typed_in_the_document() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    open_at(&mut h, dir.path(), &instance("<customer/>¦"));
    assert_eq!(h.state().schema_requests(), 1);
    let at = text(&h).find("<customer/>").expect("a place");
    edit(&mut h, at..at, "<!-- typed -->");
    edit(&mut h, at..at, "<!-- more -->");
    assert_eq!(h.state().schema_requests(), 1, "the edits of the document itself do not change what the schema is made of");
    // Another document that is open and is edited does.
    let other = file(dir.path(), "other.xsd", XSD);
    assert!(h.state_mut().open_path(&other));
    h.run_steps(4);
    replace_text(&mut h, XSD);
    let instance_index = h.state().session.documents().iter().position(|d| d.path().is_some_and(|p| p.ends_with("doc0.xml"))).expect("open");
    h.state_mut().session.set_active(Some(instance_index));
    h.run_steps(6);
    assert!(h.state().schema_requests() >= 2, "the schema may be one of the documents that are open");
}

#[test]
fn a_schema_that_is_open_and_edited_is_what_the_choices_come_from() {
    let dir = tempfile::tempdir().expect("dir");
    let xsd = file(dir.path(), "order.xsd", XSD);
    let mut h = shell();
    // The schema is open, and renamed in the editor, not saved.
    assert!(h.state_mut().open_path(&xsd));
    h.run_steps(4);
    let renamed = XSD.replace("name=\"customer\"", "name=\"buyer\"");
    replace_text(&mut h, &renamed);
    // The instance, opened next, is answered from the schema as it is in the editor.
    open_at(&mut h, dir.path(), &instance("¦"));
    assert!(h.query_by_label("buyer (required)").is_some() && h.query_by_label("customer (required)").is_none());
    // The schema is edited again while the instance is shown elsewhere: back in the instance, the choices are the new ones.
    let schema_index = h.state().session.documents().iter().position(|d| d.path().is_some_and(|p| p.ends_with("order.xsd"))).expect("open");
    let instance_index = h.state().session.active().expect("shown");
    h.state_mut().session.set_active(Some(schema_index));
    h.run_steps(4);
    replace_text(&mut h, &XSD.replace("name=\"customer\"", "name=\"client\""));
    h.state_mut().session.set_active(Some(instance_index));
    h.run_steps(4);
    // The schema that was held until now is the old one: the new one is asked for, and the answer is waited for by what it says.
    let started = Instant::now();
    while h.query_by_label("client (required)").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "the edit of the other document makes a new request");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.query_by_label("buyer (required)").is_none());
}

#[test]
fn a_schema_that_cannot_be_read_says_why() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "lost.xml", &instance(""));
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.query_by_label("No schema to show").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    // The header chip names the schema too; the pane is the one that says it could not be loaded.
    assert!(h.query_all_by_label_contains("the schema 'order.xsd' could not be loaded").count() >= 1, "it says which schema could not be loaded");
}

#[test]
fn taking_the_schema_away_takes_the_choices_away() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    open_at(&mut h, dir.path(), &instance("¦"));
    assert!(h.query_by_label("customer (required)").is_some());
    let text_now = text(&h);
    let end = text_now.find('>').expect("the end of the start tag") + 1;
    edit(&mut h, 0..end, "<order>");
    wait(&mut h, "the schema to go", |app| !app.has_grammar());
    assert!(h.query_by_label("No DTD or schema").is_some() && h.query_by_label("customer (required)").is_none());
}

#[test]
fn a_doctype_is_what_the_choices_come_from_when_a_schema_is_named_too() {
    let dir = tempfile::tempdir().expect("dir");
    with_schema(dir.path());
    let mut h = shell();
    let both = format!(
        "<!DOCTYPE order [<!ELEMENT order (z)><!ELEMENT z EMPTY>]><order xmlns=\"urn:o\" {XSI} xsi:schemaLocation=\"urn:o order.xsd\">¦</order>"
    );
    open_at(&mut h, dir.path(), &both);
    assert!(
        h.query_by_label("z (required)").is_some() && h.query_by_label("customer (required)").is_none(),
        "the DOCTYPE is what a document is checked against"
    );
    assert_eq!(h.state().schema_requests(), 0, "the schema is not even loaded");
}

#[test]
fn an_attribute_in_a_namespace_brings_the_declaration_of_its_prefix() {
    let dir = tempfile::tempdir().expect("dir");
    file(
        dir.path(),
        "q.xsd",
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:q\" attributeFormDefault=\"qualified\" elementFormDefault=\"qualified\">\
           <xs:element name=\"r\"><xs:complexType><xs:attribute name=\"a\" type=\"xs:string\"/></xs:complexType></xs:element></xs:schema>",
    );
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("<r xmlns=\"urn:q\" {XSI} xsi:schemaLocation=\"urn:q q.xsd\" ¦/>"));
    double_click(&mut h, "ns1:a");
    assert!(text(&h).contains("<r xmlns=\"urn:q\""), "{}", text(&h));
    assert!(text(&h).contains(" xmlns:ns1=\"urn:q\" ns1:a=\"\" />"), "{}", text(&h));
}

#[test]
fn an_xml_schema_file_is_offered_what_xml_schema_allows() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // A long list: the Entry Helpers get the whole side column (they share it with the Outline by default), so its rows are drawn.
    h.state_mut().set_panel_visible(Panel::Outline, false);
    let marked = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">¦</xs:schema>";
    // The schema for schemas is the one that ships with the app: nothing in the document names it.
    open_at(&mut h, dir.path(), marked);
    assert!(h.query_by_label("xs:element").is_some() && h.query_by_label("xs:complexType").is_some());
    double_click(&mut h, "xs:element");
    assert!(text(&h).starts_with("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element"), "{}", text(&h));
}

#[test]
fn a_namespace_no_schema_is_known_for_is_no_problem_to_report() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "stranger.xml", "<r xmlns=\"urn:nobody-has-a-schema-for-this\"><c/></r>");
    assert!(h.state_mut().open_path(&path));
    // The question was asked and has its answer (there is none); the pane says what it says of a document with no schema.
    let started = Instant::now();
    while h.state().schema_requests() == 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the request");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(30);
    assert!(h.query_by_label("No DTD or schema").is_some(), "not a complaint that a schema named by nobody could not be read");
    assert!(h.query_by_label("No schema to show").is_none() && h.query_by_label("Reading the schema…").is_none());
}

#[test]
fn entry_helpers_offer_what_the_xhtml_dtd_that_ships_with_the_app_allows() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // A long list: the Entry Helpers get the whole side column (they share it with the Outline by default), so its rows are drawn.
    h.state_mut().set_panel_visible(Panel::Outline, false);
    let page = "<?xml version=\"1.0\"?>\n<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n\
        <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>T</title></head><body>¦</body></html>";
    open_at(&mut h, dir.path(), page);
    assert!(h.query_by_label("blockquote").is_some() && h.query_by_label("table").is_some(), "the block elements of Strict are offered in the body");
    assert!(h.query_by_label("span").is_none(), "a span may not come directly in it");
    double_click(&mut h, "table");
    assert!(text(&h).contains("<body><table"), "{}", text(&h));
}

#[test]
fn the_filter_narrows_what_is_offered_and_says_when_nothing_matches() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    assert!(h.query_by_label("b").is_some() && h.query_by_label("s").is_some());
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("s");
    h.run_steps(3);
    assert!(h.query_by_label("s").is_some(), "s matches");
    assert!(h.query_by_label("b").is_none(), "b does not");
    h.get_by_label("Filter Entry Helpers").type_text("zz");
    h.run_steps(3);
    assert!(h.query_by_label("No match").is_some());
}

#[test]
fn the_arrow_keys_choose_and_enter_inserts_the_chosen_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.run_steps(2);
    // The first offered is b; one step down is s.
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    let now = text(&h);
    assert!(now.contains("<a id='1'/><s>"), "the second offered, s, was put: {now}");
    // The filter is empty again and the keyboard is back in the text.
    assert!(h.query_by_label("Filter Entry Helpers").is_some());
}

#[test]
fn escape_clears_the_filter() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("s");
    h.run_steps(3);
    assert!(h.query_by_label("b").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("b").is_some(), "everything is offered again");
}

#[test]
fn go_to_entry_helpers_opens_the_pane_and_puts_the_keyboard_in_the_filter() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.state_mut().set_panel_visible(Panel::EntryHelpers, false);
    h.run_steps(3);
    assert!(h.query_by_label("Filter Entry Helpers").is_none());
    assert!(h.state_mut().execute("view.focus_entry_helpers"));
    h.run_steps(4);
    assert!(h.state().panel_visible(Panel::EntryHelpers), "the pane is open");
    // The keyboard is in the filter: down and Enter put the second offered (s) in the text, with no click.
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(text(&h).contains("<a id='1'/><s>"), "{}", text(&h));
}

#[test]
fn what_was_typed_in_the_filter_is_gone_after_the_insert() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("s");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(text(&h).contains("<a id='1'/><s>"), "{}", text(&h));
    // Everything the grammar offers is shown again: the caret is now inside s, which may hold b (a filter left over would hide that
    // section, and say that nothing matches).
    assert!(h.query_by_label("ELEMENTS IN s").is_some(), "the lists are shown unfiltered");
    assert!(h.query_by_label("No match").is_none());
}

#[test]
fn a_filter_that_matches_only_a_used_attribute_does_not_say_there_is_no_match() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // The caret is in the start tag of a, whose attribute id is there already: it is listed (greyed) and cannot be chosen.
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1' ¦/></r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("id");
    h.run_steps(3);
    assert!(h.query_by_label("id (required)").is_some(), "the used attribute is still shown");
    assert!(h.query_by_label("No match").is_none());
}

#[test]
fn enter_with_nothing_to_choose_leaves_the_filter_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("zz");
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.get_by_label("Filter Entry Helpers").accesskit_node().value().as_deref(), Some("zz"), "what was typed is still there");
}

#[test]
fn a_double_click_clears_the_filter_too() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.get_by_label("Filter Entry Helpers").type_text("s");
    h.run_steps(3);
    double_click(&mut h, "s");
    assert!(text(&h).contains("<a id='1'/><s>"), "{}", text(&h));
    assert!(h.query_by_label("ELEMENTS IN s").is_some(), "the filter is gone");
}

#[test]
fn after_the_filter_is_cleared_the_first_row_is_the_chosen_one_again() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a id='1'/>¦</r>"));
    h.get_by_label("Filter Entry Helpers").click();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowDown); // s is chosen
    h.run_steps(2);
    h.key_press(egui::Key::Escape); // the filter is cleared and the keyboard goes back to the text
    h.run_steps(3);
    h.get_by_label("Filter Entry Helpers").click();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(text(&h).contains("<a id='1'/><b>"), "b, the first offered, is inserted: {}", text(&h));
}

#[test]
fn a_file_the_panel_lists_nothing_for_is_told_how_its_own_kind_names_a_schema() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    for (name, text, expected) in [
        ("a.json", "{\"a\": 1}", "\"$schema\" member to the root object"),
        ("a.yaml", "a: 1\n", "# yaml-language-server: $schema="),
        ("a.jsonl", "{\"a\": 1}\n", "\"$schema\" member in the first object"),
        ("q.xq", "1 + 1", "A query has no DTD or schema."),
        ("n.dtd", "<!ELEMENT a EMPTY>", "A DTD declares what XML documents may hold"),
    ] {
        assert!(h.state_mut().open_path(&file(dir.path(), name, text)));
        h.run_steps(10);
        assert!(h.query_by_label_contains(expected).is_some(), "{name} is not told {expected:?}");
        assert!(h.query_by_label_contains("DOCTYPE, or").is_none(), "{name} is told of a DOCTYPE");
    }
}

#[test]
fn a_schema_that_declares_no_members_lists_none() {
    let dir = tempfile::tempdir().expect("dir");
    file(dir.path(), "s.json", r#"{"type": "object"}"#);
    let mut h = shell();
    assert!(h.state_mut().open_path(&file(dir.path(), "d.json", r#"{"$schema": "s.json"}"#)));
    wait(&mut h, "the schema", |app| app.has_data_schema());
    assert!(h.query_by_label("Nothing here").is_some());
    assert!(h.query_by_label("No JSON Schema").is_none() && h.query_by_label("No DTD or schema").is_none());
}

#[test]
fn a_document_that_has_its_root_is_not_offered_another() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    // (The Outline has a row named for the root element too: without it, a row `r` is one that Entry Helpers offers.)
    h.state_mut().set_panel_visible(Panel::Outline, false);
    const HAS: &str = "The document has its root element.";
    // Before it, at it (where a file opens, without a declaration) and after it.
    for marked in [format!("¦<?xml version=\"1.0\"?>{DTD}<r/>"), format!("{DTD}¦<r/>"), format!("{DTD}<r/>¦")] {
        open_at(&mut h, dir.path(), &marked);
        assert!(h.query_by_label(HAS).is_some(), "{marked}");
        assert!(h.query_by_label("r").is_none() && h.query_by_label("Nothing here").is_none(), "{marked}");
    }
    // An empty document is offered it.
    open_at(&mut h, dir.path(), &format!("{DTD}\n¦"));
    assert!(h.query_by_label(HAS).is_none());
    assert!(h.query_by_label("r").is_some());
}

#[test]
fn a_section_of_elements_is_headed_only_where_elements_can_go() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), &format!("{DTD}¦<r></r>"));
    assert!(h.query_by_label("ROOT ELEMENT").is_some() && h.query_by_label("ELEMENTS IN …").is_none(), "outside the root");
    open_at(&mut h, dir.path(), &format!("{DTD}<r><a¦ id='x'/></r>"));
    assert!(h.query_by_label("ATTRIBUTES OF a").is_some());
    assert!(h.query_by_label_contains("ELEMENTS IN").is_none() && h.query_by_label("ROOT ELEMENT").is_none(), "inside a start tag");
}

#[test]
fn a_page_with_no_dtd_is_offered_what_html_allows_at_the_caret() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    assert!(h.state_mut().open_path(&file(dir.path(), "p.html", "<!DOCTYPE html>\n<ul></ul>")));
    h.run_steps(10);
    let caret = |h: &mut Harness<'static, XmlCraftApp>, offset| {
        h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(offset, offset);
        h.run_steps(6);
    };
    caret(&mut h, 20);
    assert!(h.query_by_label("ELEMENTS IN ul").is_some() && h.query_by_label("ATTRIBUTES OF ul").is_some());
    assert!(h.query_by_label("Insert required content").is_none(), "nothing declares any");
    double_click(&mut h, "li");
    assert_eq!(text(&h), "<!DOCTYPE html>\n<ul><li></li></ul>");
    // The caret is inside it; an attribute goes into its start tag, with no value made up. (A page offers many elements: the
    // filter brings the attribute into view.)
    let filtered = |h: &mut Harness<'static, XmlCraftApp>, name: &str| {
        h.get_by_label("Filter Entry Helpers").click();
        h.run_steps(3);
        h.event(egui::Event::Text(name.to_owned()));
        h.run_steps(3);
        double_click(h, name);
    };
    filtered(&mut h, "value");
    assert_eq!(text(&h), "<!DOCTYPE html>\n<ul><li value=\"\"></li></ul>");
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo();
    caret(&mut h, 24);
    filtered(&mut h, "hidden");
    assert_eq!(text(&h), "<!DOCTYPE html>\n<ul><li hidden></li></ul>");
}

#[test]
fn resting_on_a_choice_says_what_it_is_before_it_is_taken() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_at(&mut h, dir.path(), "<!DOCTYPE r [<!ELEMENT r (box)><!ELEMENT box (lid+)><!ELEMENT lid EMPTY>]><r>¦</r>");
    let before = text(&h);
    let at = h.get_by_label("box (required)").rect().center();
    h.hover_at(at);
    let started = Instant::now();
    while h.query_by_label_contains("content: (lid+)").is_none() {
        assert!(started.elapsed() < Duration::from_secs(5), "no tip on the choice");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(text(&h), before, "looking changes nothing");
}

#[test]
fn in_a_schema_the_names_a_type_may_take_are_listed_and_put_with_their_declaration() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:shelf\">\
               <xs:complexType name=\"Book\"/><xs:element name=\"book\" type=\"\"/></xs:schema>";
    let path = file(dir.path(), "shelf.xsd", xsd);
    assert!(h.state_mut().open_path(&path));
    wait(&mut h, "the grammar", |app| app.has_grammar());
    let caret = xsd.find("type=\"").expect("there") + 6;
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(6);
    double_click(&mut h, "tns:Book");
    assert!(text(&h).starts_with("<xs:schema xmlns:tns=\"urn:shelf\" xmlns:xs="), "{}", text(&h));
    assert!(text(&h).contains("type=\"tns:Book\""), "{}", text(&h));
}

const PERSON: &str = r#"{"type":"object","required":["name"],"properties":{
    "name":{"type":"string"},
    "role":{"enum":["admin","user"]},
    "active":{"type":"boolean"}}}"#;

/// Open a JSON or YAML document that names the schema beside it, and put the caret at `¦`.
fn open_data(h: &mut Harness<'static, XmlCraftApp>, dir: &Path, name: &str, marked: &str) {
    file(dir, "person.schema.json", PERSON);
    let caret = marked.find('¦').expect("a marker");
    let path = file(dir, name, &marked.replacen('¦', "", 1));
    assert!(h.state_mut().open_path(&path));
    wait(h, "the schema", XmlCraftApp::has_data_schema);
    h.state_mut().session.active_document_mut().expect("shown").editor_mut().set_selection(caret, caret);
    h.run_steps(6);
}

#[test]
fn the_members_a_json_schema_declares_are_listed_and_a_double_click_adds_one_and_chooses_its_value() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let before = "{\n  \"$schema\": \"person.schema.json\",\n  \"name\": \"a¦\"\n}\n";
    open_data(&mut h, dir.path(), "p.json", before);
    assert!(h.query_by_label("name (required)").is_some(), "what is there is listed too");
    assert!(h.query_by_label("active").is_some());
    double_click(&mut h, "role");
    assert_eq!(text(&h), "{\n  \"$schema\": \"person.schema.json\",\n  \"name\": \"a\",\n  \"role\": \n}\n");
    // The caret is where its value goes: the values the schema lists are first now.
    double_click(&mut h, "\"admin\"");
    assert_eq!(text(&h), "{\n  \"$schema\": \"person.schema.json\",\n  \"name\": \"a\",\n  \"role\": \"admin\"\n}\n");
    // Another replaces it.
    double_click(&mut h, "\"user\"");
    assert_eq!(text(&h), "{\n  \"$schema\": \"person.schema.json\",\n  \"name\": \"a\",\n  \"role\": \"user\"\n}\n");
    for _ in 0..3 {
        assert!(h.state_mut().session.active_document_mut().expect("shown").editor_mut().undo());
    }
    assert_eq!(text(&h), before.replace('¦', ""));
}

#[test]
fn a_yaml_document_gets_the_same_list() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open_data(&mut h, dir.path(), "p.yaml", "# yaml-language-server: $schema=person.schema.json\nname: a¦\n");
    double_click(&mut h, "active");
    assert_eq!(text(&h), "# yaml-language-server: $schema=person.schema.json\nname: a\nactive: \n");
    double_click(&mut h, "true");
    assert_eq!(text(&h), "# yaml-language-server: $schema=person.schema.json\nname: a\nactive: true\n");
}

#[test]
fn a_json_document_without_a_schema_says_how_to_name_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    let path = file(dir.path(), "p.json", "{}\n");
    assert!(h.state_mut().open_path(&path));
    h.run_steps(6);
    assert!(h.query_by_label("No JSON Schema").is_some());
    assert!(h.query_by_label("name (required)").is_none());
}
