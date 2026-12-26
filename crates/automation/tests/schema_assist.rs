//! `xsd_complete`, `dtd_complete` and `dtd_definition`.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content};

fn call(a: &mut Automation, tool: &str, args: &Value) -> Value {
    match a.call(tool, args).expect("answers").into_iter().next() {
        Some(Content::Json(value)) => value,
        other => panic!("not JSON: {other:?}"),
    }
}

#[test]
fn a_schema_offers_its_types_and_a_dtd_file_its_names_and_declarations() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    let xsd = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:include schemaLocation=\"part.xsd\"/><xs:element name=\"a\" type=\"\"/></xs:schema>";
    std::fs::write(root.join("main.xsd"), xsd).expect("writes");
    std::fs::write(root.join("part.xsd"), "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:complexType name=\"Order\"/></xs:schema>")
        .expect("writes");
    let dtd = "<!ENTITY % m SYSTEM \"m.mod\">\n%m;\n<!ELEMENT doc (part)>\n";
    std::fs::write(root.join("doc.dtd"), dtd).expect("writes");
    std::fs::write(root.join("m.mod"), "<!ELEMENT part EMPTY>\n").expect("writes");
    let mut a = Automation::with_root(root).expect("root");

    let found = call(&mut a, "xsd_complete", &json!({ "path": "main.xsd", "offset": xsd.find("type=\"").expect("there") + 6 }));
    assert_eq!((found["attribute"].as_str(), found["items"][0]["value"].as_str()), (Some("type"), Some("Order")), "{found}");
    let none = call(&mut a, "xsd_complete", &json!({ "path": "main.xsd", "offset": 0 }));
    assert_eq!(none["count"], 0);

    // A name whose namespace no prefix says comes with the declaration it needs.
    let other = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:o\"><complexType name=\"T\"/><element name=\"a\" type=\"\"/></schema>";
    std::fs::write(root.join("other.xsd"), other).expect("writes");
    let found = call(&mut a, "xsd_complete", &json!({ "path": "other.xsd", "offset": other.find("type=\"").expect("there") + 6 }));
    let own = found["items"].as_array().expect("items").iter().find(|i| i["value"] == "tns:T").expect("offered");
    let declare = (own["declare"]["offset"].as_u64(), own["declare"]["text"].as_str());
    assert_eq!(declare, (Some(7), Some(" xmlns:tns=\"urn:o\"")), "{found}");

    let inside = dtd.find("(part").expect("there") + 3;
    let found = call(&mut a, "dtd_complete", &json!({ "path": "doc.dtd", "offset": inside }));
    assert_eq!(found["items"][0]["insert"], "part", "{found}");
    let found = call(&mut a, "dtd_definition", &json!({ "path": "doc.dtd", "offset": inside }));
    assert_eq!((found["kind"].as_str(), found["name"].as_str(), found["line"].as_u64()), (Some("element"), Some("part"), Some(1)), "{found}");
    assert!(found["file"].as_str().is_some_and(|f| f.ends_with("m.mod")), "{found}");

    assert!(a.call("dtd_complete", &json!({ "path": "main.xsd", "offset": 0 })).is_err(), "not a DTD file");
    assert!(a.call("dtd_definition", &json!({ "path": "../outside.dtd", "offset": 0 })).is_err(), "outside the root");
}

const NS: &str = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";

#[test]
fn a_type_is_renamed_in_every_file_of_the_schema_and_nothing_is_saved() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    let main =
        format!("<xs:schema {NS}>\r\n  <xs:include schemaLocation=\"types.xsd\"/>\r\n  <xs:element name=\"a\" type=\"Code\"/>\r\n</xs:schema>\r\n");
    let types = format!("<xs:schema {NS}>\n  <xs:simpleType name='Code'><xs:restriction base=\"xs:string\"/></xs:simpleType>\n</xs:schema>");
    std::fs::write(root.join("main.xsd"), &main).expect("writes");
    std::fs::write(root.join("types.xsd"), &types).expect("writes");
    let mut a = Automation::with_root(root).expect("root");
    // Planned from the file that declares it, with the one that includes it open.
    let including = call(&mut a, "doc_open", &json!({ "path": "main.xsd" }))["id"].as_u64().expect("id");
    let declaring = call(&mut a, "doc_open", &json!({ "path": "types.xsd" }))["id"].as_u64().expect("id");
    let at = types.find("name='Code'").expect("there") + 6;
    let done = call(&mut a, "xsd_rename", &json!({ "id": declaring, "offset": at, "name": "Sku" }));
    assert_eq!((done["kind"].as_str(), done["old"].as_str(), done["places"].as_u64()), (Some("type"), Some("Code"), Some(2)), "{done}");
    assert_eq!(done["documents"].as_array().map(Vec::len), Some(2), "{done}");
    let text = |a: &mut Automation, id: u64| call(a, "doc_text", &json!({ "id": id }))["text"].as_str().expect("text").to_owned();
    assert_eq!(text(&mut a, declaring), types.replace("'Code'", "'Sku'"));
    assert_eq!(text(&mut a, including), main.replace("\"Code\"", "\"Sku\""));
    // Nothing on disk changed, and each document takes it back on its own.
    assert_eq!(std::fs::read_to_string(root.join("main.xsd")).expect("reads"), main);
    call(&mut a, "doc_undo", &json!({ "id": including }));
    assert_eq!(text(&mut a, including), main);

    // Refused, with nothing changed: a built-in name, a taken one, not a name.
    let before = text(&mut a, declaring);
    let at = before.find("base=\"xs:string\"").expect("there") + 10;
    for (offset, name, why) in [(at, "text", "built into"), (before.find("name='Sku'").expect("there") + 7, "a b", "not a name")] {
        let error = a.call("xsd_rename", &json!({ "id": declaring, "offset": offset, "name": name })).expect_err(why);
        assert!(error.to_string().contains(why), "{error}");
    }
    assert_eq!(text(&mut a, declaring), before);
}

#[test]
fn a_file_outside_the_root_is_not_changed_and_then_nothing_is() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().join("inside");
    std::fs::create_dir(&root).expect("creates");
    let main = format!("<xs:schema {NS}><xs:include schemaLocation=\"../types.xsd\"/><xs:element name=\"a\" type=\"Code\"/></xs:schema>");
    let types = format!("<xs:schema {NS}><xs:simpleType name=\"Code\"><xs:restriction base=\"xs:string\"/></xs:simpleType></xs:schema>");
    std::fs::write(root.join("main.xsd"), &main).expect("writes");
    std::fs::write(dir.path().join("types.xsd"), &types).expect("writes");
    let mut a = Automation::with_root(&root).expect("root");
    let id = call(&mut a, "doc_open", &json!({ "path": "main.xsd" }))["id"].as_u64().expect("id");
    let at = main.find("type=\"Code\"").expect("there") + 7;
    let error = a.call("xsd_rename", &json!({ "id": id, "offset": at, "name": "Sku" })).expect_err("outside the root");
    // (What is outside the root is not read, so for this session the type is declared nowhere.)
    assert!(error.to_string().contains("declares the name") || error.to_string().contains("cannot be changed"), "{error}");
    assert_eq!(call(&mut a, "doc_text", &json!({ "id": id }))["text"].as_str(), Some(main.as_str()));
}

#[test]
fn a_part_of_a_schema_is_changed_where_it_is_and_one_undo_takes_it_back() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    let xsd = format!(
        "<xs:schema {NS}>\r\n  <xs:element name=\"a\">\r\n    <xs:complexType>\r\n      <xs:sequence>\r\n        <xs:element name=\"b\" type=\"xs:string\"/>\r\n      </xs:sequence>\r\n    </xs:complexType>\r\n  </xs:element>\r\n</xs:schema>\r\n"
    );
    std::fs::write(root.join("a.xsd"), &xsd).expect("writes");
    let mut a = Automation::with_root(root).expect("root");
    let id = call(&mut a, "doc_open", &json!({ "path": "a.xsd" }))["id"].as_u64().expect("id");
    let at = |marker: &str| xsd.find(marker).expect("there") + 1;
    let offers = call(&mut a, "xsd_edit", &json!({ "id": id, "offset": at("<xs:element name=\"b\"") }));
    assert_eq!(
        (offers["occurs"]["min"].as_u64(), offers["remove"].as_bool(), offers["add_element"].as_bool()),
        (Some(1), Some(true), Some(false)),
        "{offers}"
    );
    let done =
        call(&mut a, "xsd_edit", &json!({ "id": id, "offset": at("<xs:element name=\"b\""), "change": "occurs", "min": 0, "max": "unbounded" }));
    assert_eq!(done["at"][0].as_u64(), Some(5), "{done}");
    let text = |a: &mut Automation| call(a, "doc_text", &json!({ "id": id }))["text"].as_str().expect("text").to_owned();
    assert_eq!(text(&mut a), xsd.replace("type=\"xs:string\"", "type=\"xs:string\" minOccurs=\"0\" maxOccurs=\"unbounded\""));
    call(&mut a, "doc_undo", &json!({ "id": id }));
    assert_eq!(text(&mut a), xsd);
    let done = call(&mut a, "xsd_edit", &json!({ "id": id, "offset": at("<xs:sequence"), "change": "add_element", "name": "c" }));
    assert_eq!(done["at"][0].as_u64(), Some(6), "{done}");
    assert_eq!(
        text(&mut a),
        xsd.replace("\r\n      </xs:sequence>", "\r\n        <xs:element name=\"c\" type=\"xs:string\"/>\r\n      </xs:sequence>")
    );
    assert_eq!(std::fs::read_to_string(root.join("a.xsd")).expect("reads"), xsd, "nothing is saved");

    // Refused, with nothing changed.
    let before = text(&mut a);
    for (args, why) in [
        (json!({ "id": id, "offset": at("<xs:schema"), "change": "remove" }), "cannot be done"),
        (json!({ "id": id, "offset": at("<xs:sequence"), "change": "add_element", "name": "not a name" }), "not a name"),
        (json!({ "id": id, "offset": at("<xs:sequence"), "change": "occurs", "min": 2, "max": 1 }), "more than the most"),
        (json!({ "id": id, "offset": at("<xs:sequence"), "change": "occurs", "min": 0 }), "needs max"),
    ] {
        let error = a.call("xsd_edit", &args).expect_err(why);
        assert!(error.to_string().contains(why), "{error}");
    }
    assert_eq!(text(&mut a), before);
}
