//! The bundled sets of Maven, DocBook, OpenDocument, XLIFF and SAML: a document that names its schema by the publisher's address is
//! checked against the copy that ships. (A session made like this has no network, so nothing here can have been downloaded.)

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
const OASIS: &str = "https://docs.oasis-open.org";

/// `text` has no error, and with `old` replaced by `new` it has one whose message says `said`.
fn checked(text: &str, old: &str, new: &str, said: &str) {
    let mut a = Automation::new();
    let good = call(&mut a, "xml_validate", json!({ "text": text })).expect("runs");
    assert_eq!((good["valid"].clone(), good["errors"].clone()), (json!(true), json!(0)), "{good}");
    assert!(text.contains(old), "{old}");
    let bad = call(&mut a, "xml_validate", json!({ "text": text.replacen(old, new, 1) })).expect("runs");
    assert_eq!(bad["valid"], json!(false), "{bad}");
    let problems = bad["problems"].to_string();
    assert!(problems.contains(said), "{problems}");
}

#[test]
fn a_maven_project_and_its_settings() {
    let pom = format!(
        "<project xmlns=\"http://maven.apache.org/POM/4.0.0\" {XSI} \
         xsi:schemaLocation=\"http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd\">\n\
         <modelVersion>4.0.0</modelVersion><groupId>org.example</groupId><artifactId>orders</artifactId><version>1.0</version>\n</project>\n"
    );
    checked(&pom, "<version>1.0</version>", "<versio>1.0</versio>", "versio");
    let settings = format!(
        "<settings xmlns=\"http://maven.apache.org/SETTINGS/1.0.0\" {XSI} \
         xsi:schemaLocation=\"http://maven.apache.org/SETTINGS/1.0.0 https://maven.apache.org/xsd/settings-1.0.0.xsd\">\n\
         <offline>false</offline>\n</settings>\n"
    );
    checked(&settings, "false", "perhaps", "boolean");
}

#[test]
fn a_docbook_article_with_the_two_instructions_it_usually_starts_with() {
    let article = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <?xml-model href=\"http://docbook.org/xml/5.1/rng/docbook.rng\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>\n\
        <?xml-model href=\"http://docbook.org/xml/5.1/rng/docbook.rng\" type=\"application/xml\" schematypens=\"http://purl.oclc.org/dsdl/schematron\"?>\n\
        <article xmlns=\"http://docbook.org/ns/docbook\" version=\"5.1\">\n\
        <title>An order</title>\n<para>One <emphasis>item</emphasis>.</para>\n</article>\n";
    checked(article, "<emphasis>item</emphasis>", "<chapter/>", "<chapter> is not allowed here");
}

#[test]
fn an_opendocument_body_and_a_package_manifest() {
    let model = |file: &str| {
        format!("<?xml-model href=\"{OASIS}/office/OpenDocument/v1.3/os/schemas/{file}\" schematypens=\"http://relaxng.org/ns/structure/1.0\"?>\n")
    };
    let body = format!(
        "{}<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" office:version=\"1.3\">\n\
         <office:body><office:text><text:p>Hello</text:p></office:text></office:body>\n</office:document-content>\n",
        model("OpenDocument-v1.3-schema.rng")
    );
    checked(&body, "<text:p>Hello</text:p>", "<office:nothing/>", "<office:nothing> is not allowed here");
    let manifest = format!(
        "{}<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\">\n\
         <manifest:file-entry manifest:full-path=\"/\" manifest:media-type=\"application/vnd.oasis.opendocument.text\"/>\n</manifest:manifest>\n",
        model("OpenDocument-v1.3-manifest-schema.rng")
    );
    checked(&manifest, " manifest:media-type=\"application/vnd.oasis.opendocument.text\"", "", "media-type");
}

#[test]
fn an_xliff_file_whose_schema_imports_xml_xsd_from_a_folder_of_its_own() {
    let job = format!(
        "<xliff xmlns=\"urn:oasis:names:tc:xliff:document:2.0\" {XSI} \
         xsi:schemaLocation=\"urn:oasis:names:tc:xliff:document:2.0 {OASIS}/xliff/xliff-core/v2.1/os/schemas/xliff_core_2.0.xsd\" \
         version=\"2.1\" srcLang=\"en\">\n<file id=\"f1\"><unit id=\"u1\"><segment><source xml:space=\"preserve\">Hello</source></segment></unit></file>\n</xliff>\n"
    );
    checked(&job, "<unit id=\"u1\">", "<unit>", "'id'");
    // The imported attributes are declared too: a value they do not have is found.
    checked(&job, "xml:space=\"preserve\"", "xml:space=\"keep\"", "keep");
}

#[test]
fn a_saml_response() {
    let response = format!(
        "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" {XSI} \
         xsi:schemaLocation=\"urn:oasis:names:tc:SAML:2.0:protocol {OASIS}/security/saml/v2.0/saml-schema-protocol-2.0.xsd\" \
         ID=\"_1\" Version=\"2.0\" IssueInstant=\"2026-12-27T00:00:00Z\">\n\
         <saml:Issuer>https://idp.example.org</saml:Issuer>\n\
         <samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status>\n\
         <saml:Assertion ID=\"_2\" Version=\"2.0\" IssueInstant=\"2026-12-27T00:00:00Z\"><saml:Issuer>https://idp.example.org</saml:Issuer></saml:Assertion>\n\
         </samlp:Response>\n"
    );
    checked(&response, " ID=\"_1\"", "", "'ID'");
}

/// The assertion schema imports XML Encryption, which imports XML Signature: all three ship, so a message with an encrypted part is
/// checked with no download, whether the location it names is the publisher's address or a file that is not there (the namespace then
/// finds the schema).
#[test]
fn a_saml_response_with_an_encrypted_assertion() {
    let cipher = "<xenc:CipherData><xenc:CipherValue>QUJD</xenc:CipherValue></xenc:CipherData>";
    for location in [format!("{OASIS}/security/saml/v2.0/saml-schema-protocol-2.0.xsd"), "no-such-folder/protocol.xsd".to_owned()] {
        let response = format!(
            "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" \
             xmlns:xenc=\"http://www.w3.org/2001/04/xmlenc#\" {XSI} \
             xsi:schemaLocation=\"urn:oasis:names:tc:SAML:2.0:protocol {location}\" \
             ID=\"_1\" Version=\"2.0\" IssueInstant=\"2026-12-27T00:00:00Z\">\n\
             <samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status>\n\
             <saml:EncryptedAssertion><xenc:EncryptedData>{cipher}</xenc:EncryptedData></saml:EncryptedAssertion>\n\
             </samlp:Response>\n"
        );
        checked(&response, cipher, "", "CipherData");
    }
}

#[test]
fn a_bundled_relax_ng_schema_is_listed_and_assigned_by_its_public_address() {
    let mut a = Automation::new();
    let listed = call(&mut a, "bundled_schemas", json!({ "format": "rng" })).expect("runs");
    let names: Vec<&str> = listed["schemas"].as_array().expect("a list").iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(names, ["docbook.rng", "OpenDocument-v1.3-manifest-schema.rng", "OpenDocument-v1.3-schema.rng"], "{listed}");
    assert_eq!(listed["schemas"][0]["location"], "https://docbook.org/xml/5.1/rng/docbook.rng");
    assert_eq!(listed["schemas"][0]["namespace"], Value::Null);
    let assigned = call(
        &mut a,
        "xml_assign_schema",
        json!({ "text": "<article xmlns=\"http://docbook.org/ns/docbook\" version=\"5.1\"><title>t</title><para>p</para></article>\n", "schema": "bundled:/docbook/docbook.rng" }),
    )
    .expect("runs");
    let text = assigned["text"].as_str().expect("text");
    assert!(text.starts_with("<?xml-model href=\"https://docbook.org/xml/5.1/rng/docbook.rng\"") && !text.contains("bundled:"), "{text}");
    let good = call(&mut a, "xml_validate", json!({ "text": text })).expect("runs");
    assert_eq!((good["valid"].clone(), good["errors"].clone()), (json!(true), json!(0)), "{good}");
}
