//! `xslt_transform`, through the tool table and the root confinement.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

fn call(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("xslt_transform", &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

const XSL: &str = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:for-each select="//item"><i><xsl:value-of select="."/></i></xsl:for-each></out></xsl:template></xsl:stylesheet>"#;
const DOC: &str = "<doc><item>a</item><item>b</item></doc>";

#[test]
fn a_stylesheet_given_as_text_is_applied() {
    let mut a = Automation::new();
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": XSL } })).expect("runs");
    assert_eq!(
        (r["text"].as_str(), r["items"].as_u64(), r["truncated"].as_bool()),
        (Some("<out><i>a</i><i>b</i></out>"), Some(1), Some(false)),
        "{r}"
    );
}

#[test]
fn the_stylesheet_a_document_names_is_read_from_beside_it_and_only_inside_the_root() {
    let outer = tempfile::tempdir().expect("dir");
    let root = outer.path().join("root");
    std::fs::create_dir(&root).expect("creates");
    std::fs::write(root.join("style.xsl"), XSL).expect("writes");
    std::fs::write(root.join("d.xml"), format!("<?xml-stylesheet type=\"text/xsl\" href=\"style.xsl\"?>\n{DOC}")).expect("writes");
    std::fs::write(root.join("e.xml"), format!("<?xml-stylesheet type=\"text/xsl\" href=\"../outside.xsl\"?>\n{DOC}")).expect("writes");
    std::fs::write(outer.path().join("outside.xsl"), XSL).expect("writes");
    let mut a = Automation::with_root(&root).expect("root");
    let r = call(&mut a, json!({ "path": "d.xml" })).expect("runs");
    assert_eq!(r["text"].as_str(), Some("<out><i>a</i><i>b</i></out>"), "{r}");
    let e = call(&mut a, json!({ "path": "e.xml" })).expect_err("outside the root");
    assert!(e.to_string().contains("outside the root"), "{e}");
}

#[test]
fn what_is_missing_wrong_or_not_implemented_is_an_error_that_says_so() {
    let mut a = Automation::new();
    let e = call(&mut a, json!({ "text": DOC })).expect_err("no stylesheet");
    assert!(e.to_string().contains("xml-stylesheet"), "{e}");
    let e = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": "<nope" } })).expect_err("bad stylesheet");
    assert!(e.to_string().contains("cannot be used"), "{e}");
    assert!(matches!(call(&mut a, json!({ "text": DOC, "stylesheet": "x" })), Err(ToolError::InvalidArgs(_))));
    let e = call(&mut a, json!({ "text": "{}", "language": "json", "stylesheet": { "text": XSL } }));
    assert!(e.is_err(), "JSON is not XML");
}

const PARAMS: &str = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/><xsl:param name="who" select="'world'"/><xsl:param name="n" select="2"/><xsl:param name="flag" select="false()"/><xsl:template match="/"><out><xsl:value-of select="concat('hello ', $who)"/><xsl:if test="$flag">!</xsl:if><xsl:value-of select="$n + 1"/></out></xsl:template></xsl:stylesheet>"#;

#[test]
fn global_parameters_are_declared_given_by_type_defaulted_and_checked() {
    let mut a = Automation::new();
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS } })).expect("runs");
    assert_eq!(r["text"].as_str(), Some("<out>hello world3</out>"), "{r}");
    assert_eq!(
        r["declared_params"],
        json!([{ "name": "who", "select": "'world'" }, { "name": "n", "select": "2" }, { "name": "flag", "select": "false()" }])
    );
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": { "who": "Rex", "n": 41, "flag": true } })).expect("runs");
    assert_eq!(r["text"].as_str(), Some("<out>hello Rex!42</out>"), "{r}");
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": [{ "name": "n", "value": "7", "type": "number" }] }))
        .expect("runs");
    assert_eq!(r["text"].as_str(), Some("<out>hello world8</out>"), "{r}");
    // A string where the stylesheet computes with a number is the engine's type error; an unknown name and a wrong type are refused.
    assert!(call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": { "n": "41" } })).is_err());
    let e = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": { "nope": 1 } })).expect_err("unknown");
    assert!(e.to_string().contains("nope"), "{e}");
    assert!(matches!(call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": 5 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        call(&mut a, json!({ "text": DOC, "stylesheet": { "text": PARAMS }, "params": [{ "name": "n", "value": "x", "type": "number" }] })),
        Err(ToolError::InvalidArgs(_))
    ));
    // A default that is an expression is evaluated; a required parameter must be given.
    let expr = PARAMS.replace("select=\"2\"", "select=\"count(//item)\"");
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": expr.clone() } })).expect("expression default");
    assert_eq!(r["text"].as_str(), Some("<out>hello world3</out>"), "{r}");
    let required = PARAMS.replace("select=\"2\"", "required=\"yes\"");
    let e = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": required } })).expect_err("required");
    assert!(e.to_string().contains("XTDE0050"), "{e}");
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": expr }, "params": { "n": 5 } })).expect("runs");
    assert_eq!(r["text"].as_str(), Some("<out>hello world6</out>"), "{r}");
}

#[test]
fn result_documents_are_listed_and_no_file_is_written() {
    let root = tempfile::tempdir().expect("dir");
    let sheet = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:for-each select="//item"><xsl:result-document href="{.}.xml"><i><xsl:value-of select="."/></i></xsl:result-document></xsl:for-each></xsl:template></xsl:stylesheet>"#;
    let mut a = Automation::with_root(root.path()).expect("root");
    let r = call(&mut a, json!({ "text": DOC, "stylesheet": { "text": sheet } })).expect("runs");
    assert_eq!(r["text"].as_str(), Some(""), "{r}");
    assert_eq!(r["documents"][1], json!({ "href": "b.xml", "text": "<i>b</i>", "bytes": 8, "truncated": false }), "{r}");
    assert_eq!(std::fs::read_dir(root.path()).expect("reads").count(), 0, "nothing was written");
}

#[test]
fn a_name_of_a_stylesheet_leads_to_its_declaration_in_an_imported_module_inside_the_root() {
    let outer = tempfile::tempdir().expect("dir");
    let root = outer.path().join("root");
    std::fs::create_dir(&root).expect("creates");
    let head = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">"#;
    let main = format!(
        "{head}<xsl:import href=\"lib.xsl\"/><xsl:import href=\"../outside.xsl\"/>\n<xsl:template match=\"/\"><xsl:call-template name=\"row\"/><xsl:call-template name=\"away\"/></xsl:template></xsl:stylesheet>"
    );
    std::fs::write(root.join("main.xsl"), &main).expect("writes");
    std::fs::write(root.join("lib.xsl"), format!("{head}\n  <xsl:template name=\"row\"/></xsl:stylesheet>")).expect("writes");
    std::fs::write(outer.path().join("outside.xsl"), format!("{head}<xsl:template name=\"away\"/></xsl:stylesheet>")).expect("writes");
    let mut a = Automation::with_root(&root).expect("root");
    let mut at = |needle: &str| {
        let offset = main.find(needle).expect("the name") + 1;
        match a.call("xslt_definition", &json!({ "path": "main.xsl", "offset": offset })).map(|c| c.into_iter().next()) {
            Ok(Some(Content::Json(v))) => v,
            other => panic!("{other:?}"),
        }
    };
    let r = at("\"row\"");
    assert_eq!((r["found"].as_bool(), r["kind"].as_str(), r["name"].as_str()), (Some(true), Some("template"), Some("row")), "{r}");
    assert!(r["file"].as_str().is_some_and(|f| f.ends_with("lib.xsl")), "{r}");
    assert_eq!((r["line"].as_u64(), r["column"].as_u64()), (Some(2), Some(23)), "{r}");
    // The module outside the root is not read.
    let r = at("\"away\"");
    assert_eq!(r["found"].as_bool(), Some(false), "{r}");
    let e = a.call("xslt_definition", &json!({ "text": DOC, "offset": 0 })).expect_err("not a stylesheet");
    assert!(e.to_string().contains("XSLT stylesheet"), "{e}");
}

#[test]
fn a_mapping_says_which_instruction_wrote_each_place_and_what_it_worked_on() {
    let mut a = Automation::new();
    let doc = "<doc>\n  <item>a</item>\n  <item>b</item>\n</doc>";
    let r = call(&mut a, json!({ "text": doc, "stylesheet": { "text": XSL }, "mapping": true })).expect("runs");
    let text = r["text"].as_str().expect("text");
    assert_eq!(text, "<out><i>a</i><i>b</i></out>");
    let mapping = &r["mapping"];
    assert_eq!((mapping["truncated"].as_bool(), mapping["unmapped"].as_array().map(Vec::len)), (Some(false), Some(0)), "{mapping}");
    let instructions = mapping["instructions"].as_array().expect("instructions");
    let entries = mapping["entries"].as_array().expect("entries");
    let said: Vec<(String, &str, u64)> = entries
        .iter()
        .map(|e| {
            let span = |v: &Value| v["span"][0].as_u64().expect("start") as usize..v["span"][1].as_u64().expect("end") as usize;
            let label = e["instruction"].as_u64().map_or("?", |i| instructions[i as usize]["label"].as_str().expect("label"));
            (text[span(&e["output"])].to_owned(), label, e["source"]["line"].as_u64().unwrap_or(0))
        })
        .collect();
    assert_eq!(
        said,
        [
            ("<out><i>a</i><i>b</i></out>".to_owned(), "<out>", 1),
            ("<i>a</i>".to_owned(), "<i>", 2),
            ("a".to_owned(), "xsl:value-of select=\".\"", 2),
            ("<i>b</i>".to_owned(), "<i>", 3),
            ("b".to_owned(), "xsl:value-of select=\".\"", 3),
        ],
        "{mapping}"
    );
    // The places of the instructions are in the stylesheet.
    let value_of = instructions.iter().find(|i| i["label"] == "xsl:value-of select=\".\"").expect("value-of");
    let at = value_of["span"][0].as_u64().expect("start") as usize;
    assert!(XSL[at..].starts_with("<xsl:value-of"), "{value_of}");
    assert_eq!((value_of["module"].as_u64(), value_of["builtin"].as_bool()), (Some(0), Some(false)));
    // Without `mapping` there is none, and the cap is said.
    let plain = call(&mut a, json!({ "text": doc, "stylesheet": { "text": XSL } })).expect("runs");
    assert_eq!(plain.get("mapping"), None);
    let capped = call(&mut a, json!({ "text": doc, "stylesheet": { "text": XSL }, "mapping": true, "max_mappings": 2 })).expect("runs");
    assert_eq!(capped["mapping"]["entries"].as_array().map(Vec::len), Some(2));
    assert_eq!(capped["mapping"]["truncated"].as_bool(), Some(true));
    assert!(matches!(call(&mut a, json!({ "text": doc, "stylesheet": { "text": XSL }, "mapping": "yes" })), Err(ToolError::InvalidArgs(_))));
}
