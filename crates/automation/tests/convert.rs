//! `data_convert`: documents converted between XML, JSON, YAML and BSON, read through the root confinement.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn convert(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("data_convert", &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

#[test]
fn xml_text_becomes_json_and_json_becomes_yaml() {
    let mut a = Automation::new();
    let r = convert(&mut a, json!({ "text": "<order id=\"7\"><item>Tea</item></order>", "from": "xml", "to": "json" })).expect("runs");
    let parsed: Value = serde_json::from_str(r["text"].as_str().expect("text")).expect("json");
    assert_eq!(parsed, json!({ "order": { "@id": "7", "item": "Tea" } }), "{r}");
    assert_eq!((r["from"].clone(), r["to"].clone()), (json!("xml"), json!("json")));
    let y = convert(&mut a, json!({ "text": "{\"a\": [1, 2], \"b\": \"x\"}", "from": "json", "to": "yaml" })).expect("runs");
    assert_eq!(y["text"], "a:\n  - 1\n  - 2\nb: x\n", "{y}");
}

#[test]
fn the_options_change_the_result() {
    let mut a = Automation::new();
    let xml = "<a n=\"1\"><b>2</b></a>";
    let compact = convert(&mut a, json!({ "text": xml, "from": "xml", "to": "json", "indent": 0, "guess_types": true, "attribute_prefix": "_" }))
        .expect("runs");
    assert_eq!(compact["text"], "{\"a\":{\"_n\":1,\"b\":2}}", "{compact}");
    let standard = convert(&mut a, json!({ "text": "{\"a\": 1}", "from": "json", "to": "xml", "standard_mapping": true })).expect("runs");
    assert!(standard["text"].as_str().expect("text").contains("http://www.w3.org/2005/xpath-functions"), "{standard}");
    let natural = convert(&mut a, json!({ "text": "{\"a\": 1}", "from": "json", "to": "xml", "declaration": false })).expect("runs");
    assert_eq!(natural["text"].as_str().expect("text").trim(), "<a>1</a>");
}

#[test]
fn what_the_target_cannot_hold_is_a_warning_and_a_bad_text_is_an_error() {
    let mut a = Automation::new();
    let r = convert(&mut a, json!({ "text": "{\"id\": {\"$oid\": \"0123456789abcdef01234567\"}}", "from": "bson", "to": "json" })).expect("runs");
    assert!(!r["warnings"].as_array().expect("warnings").is_empty(), "{r}");
    let err = convert(&mut a, json!({ "text": "{\"a\": ", "from": "json", "to": "yaml" })).expect_err("not json");
    assert!(err.to_string().contains("json") && err.to_string().contains("yaml"), "{err}");
}

#[test]
fn the_arguments_are_checked() {
    let mut a = Automation::new();
    for args in [
        json!({ "text": "{}", "from": "json" }),
        json!({ "text": "{}", "to": "json" }),
        json!({ "text": "{}", "from": "toml", "to": "json" }),
        json!({ "text": "{}", "from": "json", "to": "xml", "indent": 99 }),
        json!({ "text": "{}", "from": "json", "to": "xml", "root": "" }),
        json!({ "text": "{}", "from": "json", "to": "xml", "declaration": "yes" }),
        json!({ "from": "json", "to": "xml" }),
        json!({ "text": "{}", "path": "x.json", "from": "json", "to": "xml" }),
    ] {
        assert!(matches!(convert(&mut a, args.clone()), Err(ToolError::InvalidArgs(_))), "{args}");
    }
}

#[test]
fn a_file_is_read_by_its_name_inside_the_root_only() {
    let inside = tempfile::tempdir().expect("dir");
    let outside = tempfile::tempdir().expect("dir");
    std::fs::write(inside.path().join("d.json"), "{\"k\": true}").expect("writes");
    std::fs::write(outside.path().join("s.json"), "{\"secret\": 1}").expect("writes");
    let mut a = Automation::with_root(inside.path()).expect("root");
    let r = convert(&mut a, json!({ "path": "d.json", "to": "xml", "declaration": false })).expect("runs");
    assert_eq!(r["from"], "json");
    assert_eq!(r["text"].as_str().expect("text").trim(), "<k>true</k>");
    // An open document is read by its name too.
    let opened = a.call("doc_open", &json!({ "path": "d.json" })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("a result") };
    let r = convert(&mut a, json!({ "id": opened["id"], "to": "yaml" })).expect("runs");
    assert_eq!(r["text"], "k: true\n");
    let err = convert(&mut a, json!({ "path": outside.path().join("s.json").to_str().expect("utf-8"), "to": "yaml" })).expect_err("outside the root");
    assert!(err.to_string().contains("outside the root"), "{err}");
}

#[test]
fn files_are_read_by_their_extension_and_json_lines_are_a_list() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("d.yaml"), "k: [1, 2]\n").expect("writes");
    std::fs::write(dir.path().join("d.yml"), "k: v\n").expect("writes");
    std::fs::write(dir.path().join("d.jsonl"), "{\"a\":1}\n{\"a\":2}\n").expect("writes");
    std::fs::write(
        dir.path().join("d.bson"),
        xmlcraft_bson::write_all(&[xmlcraft_bson::Document { fields: vec![("n".into(), xmlcraft_bson::Bson::Int32(5))] }]).expect("writes"),
    )
    .expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let yaml = convert(&mut a, json!({ "path": "d.yaml", "to": "json", "indent": 0 })).expect("runs");
    assert_eq!((yaml["from"].as_str(), yaml["text"].as_str()), (Some("yaml"), Some("{\"k\":[1,2]}")), "{yaml}");
    assert_eq!(convert(&mut a, json!({ "path": "d.yml", "to": "json", "indent": 0 })).expect("runs")["from"], "yaml");
    let lines = convert(&mut a, json!({ "path": "d.jsonl", "to": "json", "indent": 0 })).expect("runs");
    assert_eq!(lines["text"], "[{\"a\":1},{\"a\":2}]", "{lines}");
    let text = convert(&mut a, json!({ "text": "{\"a\":1}\n{\"a\":2}\n", "from": "jsonl", "to": "yaml" })).expect("runs");
    assert_eq!(text["text"], "- a: 1\n- a: 2\n");
    // Said to be JSON, a JSON Lines file is read as one JSON text (and refused, being several).
    assert!(convert(&mut a, json!({ "path": "d.jsonl", "from": "json", "to": "yaml" })).is_err());
    let bson = convert(&mut a, json!({ "path": "d.bson", "to": "json", "indent": 0 })).expect("runs");
    assert_eq!((bson["from"].as_str(), bson["text"].as_str()), (Some("bson"), Some("{\"n\":5}")), "{bson}");
    // XML is on one line with no indentation.
    let xml = convert(&mut a, json!({ "text": "{\"a\":{\"b\":1}}", "from": "json", "to": "xml", "indent": 0, "declaration": false })).expect("runs");
    assert_eq!(xml["text"], "<a><b>1</b></a>");
}

#[test]
fn a_huge_document_is_refused_not_converted() {
    let mut a = Automation::new();
    let huge = format!("[{}0]", "0,".repeat(9 * 1024 * 1024));
    let e = convert(&mut a, json!({ "text": huge, "from": "json", "to": "yaml" })).expect_err("too large");
    assert!(e.to_string().contains("at most"), "{e}");
}

#[test]
fn a_dtd_is_written_as_a_schema_and_a_schema_as_a_dtd() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("book.dtd"), "<!ENTITY % parts SYSTEM \"parts.mod\">\n%parts;\n<!ELEMENT book (title, chapter+)>\n")
        .expect("writes");
    std::fs::write(dir.path().join("parts.mod"), "<!ELEMENT title (#PCDATA)>\n<!ELEMENT chapter (#PCDATA)>\n<!ATTLIST chapter id ID #REQUIRED>\n")
        .expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let call = |a: &mut Automation, args: serde_json::Value| {
        a.call("schema_convert", &args).map(|content| match content.into_iter().next() {
            Some(xmlcraft_automation::Content::Json(v)) => v,
            None => serde_json::Value::Null,
        })
    };
    let xsd = call(&mut a, serde_json::json!({ "path": "book.dtd" })).expect("translates");
    assert_eq!((xsd["from"].as_str(), xsd["to"].as_str()), (Some("dtd"), Some("xsd")), "{xsd}");
    let schema = xsd["text"].as_str().expect("text");
    assert!(schema.contains("<xs:element ref=\"chapter\" maxOccurs=\"unbounded\"/>") && schema.contains("type=\"xs:ID\""), "{schema}");
    let back = call(&mut a, serde_json::json!({ "text": schema })).expect("translates back");
    assert_eq!(back["to"], "dtd", "{back}");
    let dtd = back["text"].as_str().expect("text");
    assert!(dtd.contains("<!ELEMENT book (title, chapter+)>") && dtd.contains("id ID #REQUIRED"), "{dtd}");
    for (args, why) in [
        (serde_json::json!({ "text": "<doc/>" }), "not a grammar"),
        (serde_json::json!({ "text": "<!ELEMENT a (" }), "has errors"),
        (serde_json::json!({ "text": "<!ENTITY x \"y\">" }), "declares no element"),
        (serde_json::json!({ "text": "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"/>", "from": "xsd" }), "no global element"),
    ] {
        let error = call(&mut a, args.clone()).expect_err(why);
        assert!(format!("{error:?}").contains(why), "{args}: {error:?}");
    }
}

fn tool(a: &mut Automation, name: &str, args: serde_json::Value) -> serde_json::Value {
    let content = a.call(name, &args).unwrap_or_else(|e| panic!("{name} failed: {e}"));
    match content.into_iter().next() {
        Some(xmlcraft_automation::Content::Json(v)) => v,
        None => serde_json::Value::Null,
    }
}

const ORDER_XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="customer" type="xs:string"/>
        <xs:element name="note" type="xs:string" minOccurs="0"/>
        <xs:element name="item" type="Item" maxOccurs="unbounded"/>
        <xs:choice minOccurs="0">
          <xs:element name="card" type="xs:string"/>
          <xs:element name="cash" type="Nothing"/>
        </xs:choice>
        <xs:element ref="part" minOccurs="0"/>
      </xs:sequence>
      <xs:attribute name="id" type="xs:positiveInteger" use="required"/>
      <xs:attribute name="day" type="xs:date"/>
    </xs:complexType>
  </xs:element>
  <xs:element name="part">
    <xs:complexType>
      <xs:sequence><xs:element ref="part" minOccurs="0" maxOccurs="3"/></xs:sequence>
    </xs:complexType>
  </xs:element>
  <xs:complexType name="Item">
    <xs:simpleContent>
      <xs:extension base="xs:decimal">
        <xs:attribute name="sku" use="required">
          <xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="[A-Z]{2}-\d+"/></xs:restriction></xs:simpleType>
        </xs:attribute>
        <xs:attribute name="paid" type="xs:boolean"/>
      </xs:extension>
    </xs:simpleContent>
  </xs:complexType>
  <xs:complexType name="Nothing"/>
</xs:schema>"#;

#[test]
fn a_json_schema_written_from_a_schema_takes_what_convert_writes_of_its_documents() {
    let mut a = Automation::new();
    let done = tool(&mut a, "schema_convert", serde_json::json!({ "text": ORDER_XSD, "to": "json-schema" }));
    assert_eq!((done["from"].as_str(), done["to"].as_str()), (Some("xsd"), Some("json-schema")), "{done}");
    let schema = done["text"].as_str().expect("text").to_owned();
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("order.xsd"), ORDER_XSD).expect("writes");
    for document in [
        "<order id=\"7\" day=\"2026-01-31\"><customer>Ann</customer><item sku=\"AB-1\">2.5</item></order>",
        "<order id=\"8\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><customer></customer><note/><item sku=\"AB-1\" paid=\"true\">1</item><item sku=\"CD-22\">3</item><cash/></order>",
        "<order id=\"9\"><customer>Bo</customer><item sku=\"AB-1\">1</item><card>x</card><part><part/><part><part/></part></part></order>",
    ] {
        std::fs::write(dir.path().join("order.xml"), document).expect("writes");
        let checked =
            tool(&mut a, "xml_validate", serde_json::json!({ "path": dir.path().join("order.xml"), "schema": dir.path().join("order.xsd") }));
        assert_eq!(checked["valid"], true, "the sample is valid: {checked}");
        let json = tool(&mut a, "data_convert", serde_json::json!({ "text": document, "from": "xml", "to": "json", "guess_types": true }));
        let json = json["text"].as_str().expect("text");
        let checked = tool(&mut a, "json_validate", serde_json::json!({ "text": json, "language": "json", "schema_text": schema }));
        assert_eq!(checked["valid"], true, "{document}\n{json}\n{checked}\n{schema}");
    }
    for wrong in [
        r##"{"order": {"@id": 7, "item": {"@sku": "AB-1", "#text": 1}}}"##,
        r##"{"order": {"@id": 7, "customer": "A", "item": {"@sku": "ab", "#text": 1}}}"##,
        r##"{"order": {"@id": 0, "customer": "A", "item": {"@sku": "AB-1", "#text": 1}}}"##,
        r##"{"order": {"@id": 7, "customer": "A", "item": {"@sku": "AB-1", "#text": 1}, "other": 1}}"##,
        r##"{"sale": {}}"##,
    ] {
        let checked = tool(&mut a, "json_validate", serde_json::json!({ "text": wrong, "language": "json", "schema_text": schema }));
        assert_eq!(checked["valid"], false, "{wrong}\n{schema}");
    }
}

const PERSON_SCHEMA: &str = r##"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "type": "object",
  "required": ["person"],
  "properties": { "person": { "$ref": "#/$defs/Person" } },
  "$defs": {
    "Person": {
      "type": "object",
      "description": "Somebody",
      "required": ["@id", "name"],
      "additionalProperties": false,
      "properties": {
        "@id": { "type": "integer" },
        "name": { "type": "string", "minLength": 1 },
        "born": { "type": "string", "format": "date" },
        "tags": { "type": "array", "items": { "type": "string", "pattern": "^[a-z]+$" } },
        "score": { "type": ["number", "null"], "minimum": 0 },
        "home": { "$ref": "#/$defs/Address" },
        "color": { "enum": ["red", "green"] },
        "matrix": { "type": "array", "items": { "type": "array", "items": { "type": "integer" } } }
      }
    },
    "Address": { "type": "object", "properties": { "city": { "type": "string" }, "zip code": { "type": "string" } } }
  }
}"##;

#[test]
fn a_schema_written_from_a_json_schema_takes_what_convert_writes_of_its_data() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::new();
    let done = tool(&mut a, "schema_convert", serde_json::json!({ "text": PERSON_SCHEMA }));
    assert_eq!((done["from"].as_str(), done["to"].as_str()), (Some("json-schema"), Some("xsd")), "{done}");
    let xsd = done["text"].as_str().expect("text");
    assert!(!done["notes"].to_string().contains("To be fixed"), "{done}");
    std::fs::write(dir.path().join("person.xsd"), xsd).expect("writes");
    let checked = |a: &mut Automation, xml: &str| {
        std::fs::write(dir.path().join("person.xml"), xml).expect("writes");
        tool(a, "xml_validate", serde_json::json!({ "path": dir.path().join("person.xml"), "schema": dir.path().join("person.xsd") }))
    };
    for data in [
        r#"{"person": {"@id": 1, "name": "Ann", "born": "2001-02-03", "tags": ["a", "b"], "score": null, "home": {"city": "Ulm", "zip code": "89"}, "color": "red", "matrix": [[1, 2], [3]]}}"#,
        r#"{"person": {"@id": 2, "name": "Bo", "score": 1.5e3, "home": {}}}"#,
    ] {
        let valid = tool(&mut a, "json_validate", serde_json::json!({ "text": data, "language": "json", "schema_text": PERSON_SCHEMA }));
        assert_eq!(valid["valid"], true, "the sample is valid: {valid}");
        let xml = tool(&mut a, "data_convert", serde_json::json!({ "text": data, "from": "json", "to": "xml" }));
        let xml = xml["text"].as_str().expect("text");
        let result = checked(&mut a, xml);
        assert_eq!(result["valid"], true, "{xml}\n{result}\n{xsd}");
    }
    for wrong in [
        "<person id=\"x\"><name>Ann</name></person>",
        "<person id=\"1\"><name></name></person>",
        "<person id=\"1\"><name>A</name><tags>A1</tags></person>",
        "<person id=\"1\"><name>A</name><color>blue</color></person>",
        "<person><name>A</name></person>",
    ] {
        assert_eq!(checked(&mut a, wrong)["valid"], false, "{wrong}\n{xsd}");
    }
}

#[test]
fn data_is_not_taken_for_a_json_schema_and_a_target_has_to_fit() {
    let mut a = Automation::new();
    for (args, why) in [
        (serde_json::json!({ "text": "{\"name\": \"Ann\"}" }), "JSON data"),
        (serde_json::json!({ "text": "<!ELEMENT a EMPTY>", "to": "json-schema" }), "not written as"),
        (serde_json::json!({ "text": "{", "from": "json-schema" }), "has errors"),
    ] {
        let error = a.call("schema_convert", &args).expect_err(why);
        assert!(error.to_string().contains(why), "{args}: {error}");
    }
}

/// Both directions on the parts that need care: what Convert writes of a valid instance is valid against the translated schema.
#[test]
fn nillable_extended_and_recursive_types_keep_their_instances_valid() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::new();
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t" xmlns="urn:t" elementFormDefault="qualified">
  <xs:complexType name="base"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
  <xs:complexType name="more"><xs:complexContent><xs:extension base="base"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
  <xs:element name="list">
    <xs:complexType><xs:sequence>
      <xs:element name="one" type="base"/>
      <xs:element name="gone" type="xs:int" nillable="true"/>
    </xs:sequence></xs:complexType>
  </xs:element>
  <xs:element name="count" type="xs:int"/>
</xs:schema>"#;
    std::fs::write(dir.path().join("s.xsd"), xsd).expect("writes");
    let schema = tool(&mut a, "schema_convert", serde_json::json!({ "text": xsd, "to": "json-schema" }));
    let schema = schema["text"].as_str().expect("text").to_owned();
    for document in [
        "<list xmlns=\"urn:t\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><one xsi:type=\"more\"><a>x</a><b>2</b></one><gone xsi:nil=\"true\"/></list>",
        "<count xmlns=\"urn:t\">5</count>",
    ] {
        std::fs::write(dir.path().join("d.xml"), document).expect("writes");
        let checked = tool(&mut a, "xml_validate", serde_json::json!({ "path": dir.path().join("d.xml"), "schema": dir.path().join("s.xsd") }));
        assert_eq!(checked["valid"], true, "the sample is valid: {checked}");
        let json = tool(&mut a, "data_convert", serde_json::json!({ "text": document, "from": "xml", "to": "json", "guess_types": true }));
        let json = json["text"].as_str().expect("text");
        let checked = tool(&mut a, "json_validate", serde_json::json!({ "text": json, "language": "json", "schema_text": schema }));
        assert_eq!(checked["valid"], true, "{document}\n{json}\n{checked}\n{schema}");
    }

    let tree = r##"{
      "type": "object", "required": ["tree"], "properties": {"tree": {"$ref": "#/$defs/Node"}},
      "$defs": {
        "Node": {"type": "object", "additionalProperties": false, "required": ["@n"], "properties": {
          "@n": {"$ref": "#/$defs/Count"},
          "left": {"anyOf": [{"$ref": "#/$defs/Node"}, {"type": "null"}]},
          "right": {"anyOf": [{"$ref": "#/$defs/Alias"}, {"type": "null"}]},
          "weight": {"anyOf": [{"$ref": "#/$defs/Count"}, {"type": "null"}]}
        }},
        "Alias": {"$ref": "#/$defs/Node"},
        "Count": {"type": "integer", "minimum": 0}
      }
    }"##;
    let done = tool(&mut a, "schema_convert", serde_json::json!({ "text": tree, "from": "json-schema" }));
    assert!(!done["notes"].to_string().contains("To be fixed"), "{done}");
    let written = done["text"].as_str().expect("text");
    assert!(written.len() < 4000, "a type that holds itself is referred to, not written out: {written}");
    std::fs::write(dir.path().join("tree.xsd"), written).expect("writes");
    let data = r#"{"tree": {"@n": 1, "left": {"@n": 2, "left": null, "weight": null}, "right": null, "weight": 7}}"#;
    let valid = tool(&mut a, "json_validate", serde_json::json!({ "text": data, "language": "json", "schema_text": tree }));
    assert_eq!(valid["valid"], true, "the sample is valid: {valid}");
    let xml = tool(&mut a, "data_convert", serde_json::json!({ "text": data, "from": "json", "to": "xml" }));
    let xml = xml["text"].as_str().expect("text");
    std::fs::write(dir.path().join("tree.xml"), xml).expect("writes");
    let checked = tool(&mut a, "xml_validate", serde_json::json!({ "path": dir.path().join("tree.xml"), "schema": dir.path().join("tree.xsd") }));
    assert_eq!(checked["valid"], true, "{xml}\n{checked}\n{written}");
}

/// A list as the only member is under `root`, as Convert writes it; a value that may be `null` leaves its attribute empty.
#[test]
fn a_list_at_the_top_and_null_attributes_fit_what_convert_writes() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::new();
    let schema = r##"{"type": "object", "required": ["rows"], "properties": {"rows": {"type": "array", "items": {
        "type": "object", "additionalProperties": false, "required": ["@n"], "properties": {
            "@n": {"type": ["integer", "null"]}, "@k": {"anyOf": [{"$ref": "#/$defs/Kind"}, {"type": "null"}]}, "@z": {"$ref": "#/$defs/Kind"}}}}},
        "$defs": {"Kind": {"enum": ["a", "b"]}}}"##;
    let done = tool(&mut a, "schema_convert", serde_json::json!({ "text": schema, "from": "json-schema" }));
    assert!(!done["notes"].to_string().contains("To be fixed"), "{done}");
    let xsd = done["text"].as_str().expect("text");
    std::fs::write(dir.path().join("rows.xsd"), xsd).expect("writes");
    let data = r#"{"rows": [{"@n": null, "@k": null, "@z": "a"}, {"@n": 2, "@k": "b"}]}"#;
    let valid = tool(&mut a, "json_validate", serde_json::json!({ "text": data, "language": "json", "schema_text": schema }));
    assert_eq!(valid["valid"], true, "the sample is valid: {valid}");
    let xml = tool(&mut a, "data_convert", serde_json::json!({ "text": data, "from": "json", "to": "xml" }));
    let xml = xml["text"].as_str().expect("text");
    std::fs::write(dir.path().join("rows.xml"), xml).expect("writes");
    let checked = tool(&mut a, "xml_validate", serde_json::json!({ "path": dir.path().join("rows.xml"), "schema": dir.path().join("rows.xsd") }));
    assert_eq!(checked["valid"], true, "{xml}\n{checked}\n{xsd}");
}
