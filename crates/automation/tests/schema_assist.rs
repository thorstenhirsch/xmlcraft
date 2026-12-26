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
