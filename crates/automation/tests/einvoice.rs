//! `einvoice_detect`, through the tool table.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content};

fn detect(a: &mut Automation, args: Value) -> Value {
    let content = a.call("einvoice_detect", &args).expect("runs");
    match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    }
}

const XRECHNUNG: &str = r#"<Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2" xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"><cbc:CustomizationID>urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0</cbc:CustomizationID><cbc:ProfileID>urn:fdc:peppol.eu:2017:poacc:billing:01:1.0</cbc:ProfileID></Invoice>"#;

#[test]
fn text_an_open_document_and_a_file_are_recognised_the_same_way() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), XRECHNUNG).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let by_text = detect(&mut a, json!({ "text": XRECHNUNG }));
    assert_eq!(by_text["recognised"], json!(true), "{by_text}");
    assert_eq!(
        (by_text["syntax"].as_str(), by_text["standard"].as_str(), by_text["version"].as_str()),
        (Some("ubl"), Some("XRechnung"), Some("3.0"))
    );
    assert_eq!(by_text["process"], json!("urn:fdc:peppol.eu:2017:poacc:billing:01:1.0"));
    let by_file = detect(&mut a, json!({ "path": "i.xml" }));
    assert_eq!(by_file, by_text);
    let opened = a.call("doc_open", &json!({ "path": "i.xml" })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("json") };
    let id = opened["id"].as_u64().expect("id");
    assert_eq!(detect(&mut a, json!({ "id": id })), by_text);
}

#[test]
fn other_documents_are_not_recognised_and_say_why() {
    let mut a = Automation::new();
    let r = detect(&mut a, json!({ "text": "<a/>" }));
    assert_eq!(r["recognised"], json!(false), "{r}");
    assert!(r["reason"].as_str().is_some_and(|s| s.contains("not a known")), "{r}");
    let r = detect(&mut a, json!({ "text": "{\"a\": 1}", "language": "json" }));
    assert_eq!((r["recognised"].clone(), r["reason"].as_str()), (json!(false), Some("the document is not XML")));
    assert!(a.call("einvoice_detect", &json!({})).is_err(), "one of id, path and text");
    assert!(a.call("einvoice_detect", &json!({ "text": "<a/>", "path": "x" })).is_err());
}

#[test]
fn factur_x_in_cii_has_its_profile() {
    let cii = r#"<rsm:CrossIndustryInvoice xmlns:rsm="urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100" xmlns:ram="urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100"><rsm:ExchangedDocumentContext><ram:GuidelineSpecifiedDocumentContextParameter><ram:ID>urn:factur-x.eu:1p0:basicwl</ram:ID></ram:GuidelineSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext></rsm:CrossIndustryInvoice>"#;
    let mut a = Automation::new();
    let r = detect(&mut a, json!({ "text": cii }));
    assert_eq!(
        (r["syntax"].as_str(), r["standard"].as_str(), r["profile"].as_str()),
        (Some("cii"), Some("Factur-X / ZUGFeRD 2.1+"), Some("basic WL")),
        "{r}"
    );
}

const UBL_INVOICE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2"
         xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2"
         xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">
  <cbc:CustomizationID>urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0</cbc:CustomizationID>
  <cbc:ID>RE-1</cbc:ID>
  <cbc:IssueDate>2026-11-05</cbc:IssueDate>
  <cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>
  <cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>
  <cac:AccountingSupplierParty><cac:Party><cac:PartyName><cbc:Name>Seller</cbc:Name></cac:PartyName></cac:Party></cac:AccountingSupplierParty>
  <cac:AccountingCustomerParty><cac:Party><cac:PartyName><cbc:Name>Buyer</cbc:Name></cac:PartyName></cac:Party></cac:AccountingCustomerParty>
  <cac:LegalMonetaryTotal><cbc:PayableAmount currencyID="EUR">10.00</cbc:PayableAmount></cac:LegalMonetaryTotal>
  <cac:InvoiceLine>
    <cbc:ID>1</cbc:ID>
    <cbc:InvoicedQuantity unitCode="C62">1</cbc:InvoicedQuantity>
    <cbc:LineExtensionAmount currencyID="EUR">10.00</cbc:LineExtensionAmount>
    <cac:Item><cbc:Name>Tea</cbc:Name></cac:Item>
  </cac:InvoiceLine>
</Invoice>
"#;

#[test]
fn xml_validate_checks_a_ubl_invoice_against_the_bundled_schema_without_being_told_which() {
    let mut a = Automation::new();
    let ok = {
        let content = a.call("xml_validate", &json!({ "text": UBL_INVOICE })).expect("runs");
        let Some(Content::Json(v)) = content.into_iter().next() else { panic!("json") };
        v
    };
    assert_eq!((ok["valid"].clone(), ok["validated"].clone()), (json!(true), json!(true)), "{ok}");
    let broken = UBL_INVOICE.replace("<cbc:ID>RE-1</cbc:ID>", "<cbc:ID>RE-1</cbc:ID><cbc:Bogus/>");
    let content = a.call("xml_validate", &json!({ "text": broken })).expect("runs");
    let Some(Content::Json(bad)) = content.into_iter().next() else { panic!("json") };
    assert_eq!(bad["valid"], json!(false), "{bad}");
    assert!(bad.to_string().contains("Bogus"), "{bad}");
}

/// A synthetic XRechnung invoice in CII (`crates/einvoice/tests/fixtures`).
const CII_INVOICE: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

fn validate(a: &mut Automation, text: &str) -> Value {
    let content = a.call("xml_validate", &json!({ "text": text })).expect("runs");
    let Some(Content::Json(v)) = content.into_iter().next() else { panic!("json") };
    v
}

#[test]
fn xml_validate_checks_a_cii_invoice_against_the_bundled_d16b_schema_without_downloading() {
    let mut a = Automation::new();
    let ok = validate(&mut a, CII_INVOICE);
    assert_eq!((ok["valid"].clone(), ok["validated"].clone()), (json!(true), json!(true)), "{ok}");
    // An element the schema does not allow, at a place the problem points to.
    let broken = CII_INVOICE.replace("<ram:TypeCode>380</ram:TypeCode>", "<ram:TypeCode>380</ram:TypeCode><ram:Bogus/>");
    let bad = validate(&mut a, &broken);
    assert_eq!(bad["valid"], json!(false), "{bad}");
    let problems = bad["problems"].as_array().expect("problems");
    let at = broken.find("<ram:Bogus/>").expect("there");
    let line = broken[..at].matches('\n').count() + 1;
    assert!(problems.iter().any(|p| p.to_string().contains("Bogus") && p["line"].as_u64() == Some(line as u64)), "a problem on line {line}: {bad}");
    // A value of the wrong type (a date that is no date is text to the decoupled schema, but an amount is a decimal).
    let bad = validate(
        &mut a,
        &CII_INVOICE.replace("<ram:LineTotalAmount>100.00</ram:LineTotalAmount>", "<ram:LineTotalAmount>hundred</ram:LineTotalAmount>"),
    );
    assert_eq!(bad["valid"], json!(false), "{bad}");
}

const UBL_XRECHNUNG: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-ubl.xml");

fn einvoice_validate(a: &mut Automation, args: Value) -> Value {
    let content = a.call("einvoice_validate", &args).expect("runs");
    let Some(Content::Json(v)) = content.into_iter().next() else { panic!("json") };
    v
}

#[test]
fn einvoice_validate_reports_each_stage_and_the_rules_a_broken_invoice_breaks() {
    let mut a = Automation::new();
    let ok = einvoice_validate(&mut a, json!({ "text": UBL_XRECHNUNG }));
    assert_eq!(ok["valid"], json!(true), "{ok}");
    let stages: Vec<(&str, &str)> =
        ok["stages"].as_array().expect("stages").iter().map(|s| (s["stage"].as_str().unwrap_or(""), s["status"].as_str().unwrap_or(""))).collect();
    assert_eq!(stages, [("well-formedness", "passed"), ("detection", "passed"), ("schema", "passed"), ("en16931", "passed"), ("cius", "passed")]);
    assert_eq!(ok["detection"]["standard"], json!("XRechnung"));
    assert_eq!(ok["totals"]["failed"], json!(0));
    assert_eq!(ok["not_evaluated_total"], json!(0));
    assert!(ok["totals"]["passed"].as_u64().is_some_and(|n| n > 800), "{}", ok["totals"]);
    // BR-CO-15, at the invoice element.
    let broken = UBL_XRECHNUNG
        .replace("<cbc:TaxInclusiveAmount currencyID=\"EUR\">119.00", "<cbc:TaxInclusiveAmount currencyID=\"EUR\">118.00")
        .replace("<cbc:PayableAmount currencyID=\"EUR\">119.00", "<cbc:PayableAmount currencyID=\"EUR\">118.00");
    let bad = einvoice_validate(&mut a, json!({ "text": broken, "stages": ["en16931"], "max_findings": 5 }));
    assert_eq!(bad["valid"], json!(false), "{bad}");
    let findings = bad["findings"].as_array().expect("findings");
    let rules: Vec<&str> = findings.iter().filter(|f| f["severity"] == json!("fatal")).filter_map(|f| f["rule"].as_str()).collect();
    assert_eq!(rules, ["BR-CO-15"], "{bad}");
    assert_eq!(findings[0]["line"], json!(3), "the invoice element starts on line 3: {}", findings[0]);
    assert!(findings[0]["test"].as_str().is_some_and(|t| t.contains("TaxInclusiveAmount")));
    let stage = |name: &str| bad["stages"].as_array().and_then(|s| s.iter().find(|s| s["stage"] == json!(name)).cloned()).expect("stage");
    assert_eq!((stage("schema")["status"].clone(), stage("schema")["reason"].clone()), (json!("not-run"), json!("not asked for")));
    assert_eq!(stage("en16931")["status"], json!("failed"));
}

#[test]
fn einvoice_validate_reads_a_file_in_the_root_and_an_open_document_and_refuses_what_is_wrong() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("rechnung.xml"), UBL_XRECHNUNG).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let by_file = einvoice_validate(&mut a, json!({ "path": "rechnung.xml" }));
    assert_eq!(by_file["valid"], json!(true), "{by_file}");
    let opened = a.call("doc_open", &json!({ "path": "rechnung.xml" })).expect("opens");
    let Some(Content::Json(opened)) = opened.into_iter().next() else { panic!("json") };
    let by_id = einvoice_validate(&mut a, json!({ "id": opened["id"] }));
    assert_eq!(by_id["totals"], by_file["totals"]);
    // Outside the root, bad arguments, and something that is not XML are errors an agent can act on.
    for args in [
        json!({ "path": "../outside.xml" }),
        json!({}),
        json!({ "text": "<a/>", "stages": ["everything"] }),
        json!({ "text": "<a/>", "stages": "schema" }),
        json!({ "text": "<a/>", "max_findings": -1 }),
        json!({ "text": "<a/>", "max_findings": 100000 }),
    ] {
        assert!(a.call("einvoice_validate", &args).is_err(), "{args}");
    }
    let not_invoice = einvoice_validate(&mut a, json!({ "text": "<a/>" }));
    assert_eq!((not_invoice["valid"].clone(), not_invoice["detection"]["recognised"].clone()), (json!(false), json!(false)));
    let broken = einvoice_validate(&mut a, json!({ "text": "<a>" }));
    assert_eq!(broken["stages"][0]["status"], json!("failed"), "{broken}");
}

fn model(a: &mut Automation, args: Value) -> Value {
    match a.call("einvoice_model", &args).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    }
}

#[test]
fn einvoice_model_gives_the_same_model_for_ubl_and_cii_with_places() {
    let mut a = Automation::new();
    let ubl = model(&mut a, json!({ "text": UBL_XRECHNUNG }));
    let cii = model(&mut a, json!({ "text": CII_INVOICE }));
    assert_eq!((ubl["recognised"].clone(), ubl["syntax"].as_str(), cii["syntax"].as_str()), (json!(true), Some("ubl"), Some("cii")), "{ubl}");
    assert_eq!(cii["number"]["text"], json!("RE-2026-0001"));
    assert_eq!(cii["issue_date"]["text"], json!("20261101"), "the text as the document has it");
    assert_eq!((ubl["issue_date"]["date"].clone(), cii["issue_date"]["date"].clone()), (json!("2026-11-01"), json!("2026-11-01")));
    assert_eq!(cii["totals"]["payable"]["decimal"], json!("119.00"), "a string, not a float");
    assert_eq!(cii["totals"]["payable"]["unit"], json!("EUR"));
    assert_eq!(cii["lines"][0]["unit"]["text"], json!("C62"));
    assert_eq!(cii["buyer"]["address"]["city"]["text"], json!("Hamburg"));
    let start = cii["number"]["start"].as_u64().and_then(|s| usize::try_from(s).ok()).expect("start");
    let end = cii["number"]["end"].as_u64().and_then(|s| usize::try_from(s).ok()).expect("end");
    assert_eq!(&CII_INVOICE[start..end], "RE-2026-0001");
    assert!(cii["number"]["line"].as_u64().is_some_and(|l| l > 1));
    // Without places and the raw date text, the two say the same.
    fn strip(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "start" | "end" | "line" | "column" | "syntax"))
                    .map(|(k, v)| (k.clone(), strip(v)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(strip).collect()),
            other => other.clone(),
        }
    }
    let (mut u, mut c) = (strip(&ubl), strip(&cii));
    for v in [&mut u, &mut c] {
        for path in [&["issue_date"][..], &["due_date"], &["delivery", "date"]] {
            let mut at = &mut *v;
            for p in path {
                at = &mut at[*p];
            }
            at["text"] = Value::Null;
        }
    }
    assert_eq!(u, c);
}

#[test]
fn einvoice_model_answers_other_documents_and_reads_a_file() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), CII_INVOICE).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    assert_eq!(model(&mut a, json!({ "path": "i.xml" }))["number"]["text"], json!("RE-2026-0001"));
    let other = model(&mut a, json!({ "text": "<a/>" }));
    assert_eq!(other["recognised"], json!(false), "{other}");
    assert!(a.call("einvoice_model", &json!({ "path": "../outside.xml" })).is_err(), "the root confines the path");
    assert!(a.call("einvoice_model", &json!({})).is_err());
}

fn render(a: &mut Automation, args: Value) -> Value {
    match a.call("einvoice_render_pdf", &args).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    }
}

#[test]
fn einvoice_attach_pdf_puts_the_xml_into_a_pdf_and_keeps_it() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), CII_INVOICE).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    // A PDF with the invoice in it already, and a plain one made from it by taking the invoice out again.
    render(&mut a, json!({ "path": "i.xml", "out": "hybrid.pdf" }));
    let again = a.call("einvoice_attach_pdf", &json!({ "path": "i.xml", "pdf": "hybrid.pdf", "out": "twice.pdf" })).expect_err("refused");
    assert!(again.to_string().contains("already carries an invoice"), "{again}");
    std::fs::write(dir.path().join("plain.pdf"), plain_pdf()).expect("writes");
    let r = match a.call("einvoice_attach_pdf", &json!({ "path": "i.xml", "pdf": "plain.pdf", "out": "with.pdf" })).expect("runs").into_iter().next()
    {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    };
    assert_eq!(
        (r["pdfa"].clone(), r["facturx"]["hybrid"].clone(), r["facturx"]["file_name"].clone()),
        (json!(false), json!(false), json!("xrechnung.xml")),
        "{r}"
    );
    let written = std::fs::read(dir.path().join("with.pdf")).expect("written");
    assert!(written.starts_with(&plain_pdf()), "the original bytes are kept");
    let pdf = xmlcraft_pdf::Pdf::open(written).expect("a PDF");
    assert_eq!(pdf.embedded_data(&pdf.embedded_files()[0]).expect("data"), CII_INVOICE.as_bytes());
    for bad in [
        json!({ "path": "i.xml", "pdf": "plain.pdf", "out": "with.pdf" }),
        json!({ "path": "i.xml", "pdf": "plain.pdf", "out": "../out.pdf" }),
        json!({ "path": "i.xml", "pdf": "../plain.pdf", "out": "new.pdf" }),
        json!({ "path": "i.xml", "pdf": "i.xml", "out": "new.pdf" }),
        json!({ "text": "<a/>", "pdf": "plain.pdf", "out": "new.pdf" }),
        json!({ "path": "i.xml", "out": "new.pdf" }),
    ] {
        assert!(a.call("einvoice_attach_pdf", &bad).is_err(), "{bad}");
        assert!(!dir.path().join("new.pdf").exists(), "{bad}");
    }
}

/// A one-page PDF without metadata.
fn plain_pdf() -> Vec<u8> {
    let objects =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] >>"];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let table = out.len();
    out.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for at in offsets {
        out.extend_from_slice(format!("{at:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn einvoice_render_pdf_takes_the_senders_colour_footer_and_payment_code() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), CII_INVOICE).expect("writes");
    std::fs::write(dir.path().join("logo.gif"), b"GIF89a").expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let r = render(&mut a, json!({ "path": "i.xml", "out": "i.pdf", "accent": "#1a5fb4", "footer": "HRB 0", "payment_code": true }));
    assert_eq!((r["warnings"].clone(), r["pdfa"].clone()), (json!([]), json!(true)), "{r}");
    for bad in [
        json!({ "path": "i.xml", "out": "b.pdf", "accent": "blue" }),
        json!({ "path": "i.xml", "out": "b.pdf", "footer": 1 }),
        json!({ "path": "i.xml", "out": "b.pdf", "payment_code": "yes" }),
        json!({ "path": "i.xml", "out": "b.pdf", "logo": "logo.gif" }),
        json!({ "path": "i.xml", "out": "b.pdf", "logo": "../logo.png" }),
        json!({ "path": "i.xml", "out": "b.pdf", "logo": 3 }),
    ] {
        assert!(a.call("einvoice_render_pdf", &bad).is_err(), "{bad}");
        assert!(!dir.path().join("b.pdf").exists(), "{bad}");
    }
}

#[test]
fn einvoice_render_pdf_writes_a_hybrid_that_carries_the_file_byte_for_byte() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), CII_INVOICE).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let r = render(&mut a, json!({ "path": "i.xml", "template": "de", "out": "i.pdf" }));
    assert_eq!(r["pages"], json!(1), "{r}");
    assert_eq!(r["facturx"]["profile"], json!("XRECHNUNG"));
    assert_eq!(r["facturx"]["file_name"], json!("xrechnung.xml"));
    assert_eq!((r["pdfa"].clone(), r["facturx"]["hybrid"].clone(), r["verified"].clone()), (json!(true), json!(true), json!(false)));
    let pdf = xmlcraft_pdf::Pdf::open(std::fs::read(dir.path().join("i.pdf")).expect("written")).expect("a PDF");
    let files = pdf.embedded_files();
    assert_eq!(files.len(), 1);
    assert_eq!(pdf.embedded_data(&files[0]).expect("data"), CII_INVOICE.as_bytes());
    // An existing file is kept unless asked; the root confines `out`, the template and the profile.
    assert!(a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "i.pdf" })).is_err());
    assert!(a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "i.pdf", "overwrite": true })).is_ok());
    assert!(a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "../escape.pdf" })).is_err());
    assert!(a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "t.pdf", "template": "../t.xml" })).is_err());
    assert!(a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "t.pdf", "icc_profile": "../p.icc" })).is_err());
    // A template file, with an error located in it.
    std::fs::write(dir.path().join("t.xml"), "<invoice-template version=\"1\">\n<body><nope/></body></invoice-template>").expect("writes");
    let e = a.call("einvoice_render_pdf", &json!({ "path": "i.xml", "out": "t.pdf", "template": "t.xml" })).expect_err("refused");
    assert!(e.to_string().contains("line 2"), "{e}");
    // A UBL invoice given as text, in English.
    let r = render(&mut a, json!({ "text": UBL_XRECHNUNG, "template": "en", "out": "u.pdf" }));
    assert_eq!((r["facturx"]["file_name"].clone(), r["facturx"]["hybrid"].clone()), (json!("invoice.xml"), json!(false)), "{r}");
    assert!(a.call("einvoice_render_pdf", &json!({ "text": "<a/>", "out": "x.pdf" })).is_err(), "no invoice");
}

#[test]
fn einvoice_create_writes_an_invoice_checks_it_and_never_replaces_a_file_unasked() {
    let dir = tempfile::tempdir().expect("dir");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let invoice = json!({
        "number": "RE-1", "issue_date": "2026-11-01", "due_date": "2026-12-01",
        "seller": { "name": "Beispiel GmbH", "street": "Weg 1", "postcode": "10115", "city": "Berlin", "country": "DE", "vat_id": "DE123456789" },
        "buyer": { "name": "Kunde AG", "city": "Hamburg", "country": "DE" },
        "payment": { "iban": "DE02120300000000202051" },
        "lines": [{ "name": "Beratung", "quantity": 2, "unit": "HUR", "net_price": "50.00", "vat_rate": 19 }]
    });
    let create = |a: &mut Automation, args: Value| a.call("einvoice_create", &args);
    let made = match create(&mut a, json!({ "invoice": invoice, "output": "re-1.xml" })).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        other => panic!("JSON, not {other:?}"),
    };
    assert_eq!((made["valid"].clone(), made["totals"]["due"].clone()), (json!(true), json!("119.00")), "{made}");
    let xml = std::fs::read_to_string(dir.path().join("re-1.xml")).expect("written");
    assert!(xml.contains("<ram:DuePayableAmount>119.00</ram:DuePayableAmount>"), "{xml}");
    // A file is replaced only when asked; the root confines the output; a wrong term writes nothing.
    assert!(create(&mut a, json!({ "invoice": invoice, "output": "re-1.xml" })).is_err());
    assert!(create(&mut a, json!({ "invoice": invoice, "output": "re-1.xml", "overwrite": true })).is_ok());
    assert!(create(&mut a, json!({ "invoice": invoice, "output": "../out.xml" })).is_err());
    assert!(create(&mut a, json!({ "invoice": { "numbr": "1" }, "output": "n.xml" })).is_err());
    assert!(!dir.path().join("n.xml").exists());
    // What is missing is written as it is and named by its rules.
    let thin = match create(&mut a, json!({ "invoice": {}, "output": "thin.xml" })).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        other => panic!("JSON, not {other:?}"),
    };
    assert_eq!(thin["valid"], json!(false));
    assert!(thin["findings"].as_array().is_some_and(|f| f.iter().any(|f| f["rule"] == json!("BR-02"))), "{thin}");
}

#[test]
fn einvoice_check_pdf_finds_what_the_xml_says_on_the_pages_and_what_it_does_not() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("i.xml"), CII_INVOICE).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    render(&mut a, json!({ "path": "i.xml", "out": "i.pdf" }));
    let check = |a: &mut Automation, args: Value| match a.call("einvoice_check_pdf", &args).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        other => panic!("JSON, not {other:?}"),
    };
    // The hybrid PDF alone: its own XML against its own pages.
    let own = check(&mut a, json!({ "path": "i.pdf" }));
    assert_eq!((own["agrees"].clone(), own["different"].clone(), own["missing"].clone()), (json!(true), json!(0), json!(0)), "{own}");
    assert!(own["found"].as_u64().is_some_and(|n| n > 20), "{own}");
    // Another XML held against that PDF: the amount and the account were changed.
    let changed = CII_INVOICE
        .replace("<ram:DuePayableAmount>119.00<", "<ram:DuePayableAmount>911.00<")
        .replace("DE02120300000000202051", "DE89370400440532013000");
    std::fs::write(dir.path().join("changed.xml"), &changed).expect("writes");
    let other = check(&mut a, json!({ "path": "changed.xml", "pdf": "i.pdf" }));
    assert_eq!((other["agrees"].clone(), other["different"].clone()), (json!(false), json!(2)), "{other}");
    let due = other["values"].as_array().expect("values").iter().find(|v| v["path"] == "totals.payable").expect("the amount due");
    assert_eq!((due["status"].clone(), due["on_page"].clone(), due["page"].clone()), (json!("different"), json!("119,00"), json!(1)), "{due}");
    let line = changed.lines().position(|l| l.contains("DuePayableAmount")).expect("there") + 1;
    assert_eq!(due["line"], json!(line));
    assert_eq!(other["extra_accounts"][0]["value"], json!("DE02120300000000202051"));
    // XML on its own has no pages; the root confines both files.
    assert!(a.call("einvoice_check_pdf", &json!({ "path": "i.xml" })).is_err());
    assert!(a.call("einvoice_check_pdf", &json!({ "path": "i.xml", "pdf": "../i.pdf" })).is_err());
    assert!(a.call("einvoice_check_pdf", &json!({ "text": "<a/>", "pdf": "i.pdf" })).is_err(), "no invoice");
}

#[test]
fn einvoice_check_folder_gives_a_row_for_every_file_and_writes_the_table() {
    let dir = tempfile::tempdir().expect("dir");
    let other = CII_INVOICE.replace("DE02120300000000202051", "DE89370400440532013000");
    std::fs::create_dir(dir.path().join("2026")).expect("folder");
    std::fs::write(dir.path().join("a.xml"), CII_INVOICE).expect("writes");
    std::fs::write(dir.path().join("2026/again.xml"), &other).expect("writes");
    std::fs::write(dir.path().join("notes.xml"), "<notes/>").expect("writes");
    std::fs::write(dir.path().join("broken.pdf"), "junk").expect("writes");
    std::fs::write(dir.path().join("read.me"), "not looked at").expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let check = |a: &mut Automation, args: Value| match a.call("einvoice_check_folder", &args).expect("runs").into_iter().next() {
        Some(Content::Json(v)) => v,
        other => panic!("JSON, not {other:?}"),
    };
    let all = check(&mut a, json!({ "path": ".", "csv": "table.csv" }));
    let results: Vec<(String, String, usize)> = all["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|f| {
            (f["file"].as_str().unwrap_or("").to_owned(), f["result"].as_str().unwrap_or("").to_owned(), f["flags"].as_array().map_or(0, Vec::len))
        })
        .collect();
    let expected = [("a.xml", "valid", 2), ("broken.pdf", "unreadable", 0), ("notes.xml", "no invoice", 0), ("2026/again.xml", "valid", 2)];
    assert_eq!(results, expected.map(|(f, r, n)| (f.to_owned(), r.to_owned(), n)), "{all}");
    let table = std::fs::read_to_string(dir.path().join("table.csv")).expect("written");
    assert!(table.contains("a.xml;valid;Beispiel Lieferant GmbH;DE123456789;RE-2026-0001;2026-11-01;EUR;119,00;DE02120300000000202051;"), "{table}");
    // The table is not written over unasked, and the root confines the folder and the table.
    assert!(a.call("einvoice_check_folder", &json!({ "path": ".", "csv": "table.csv" })).is_err());
    assert!(a.call("einvoice_check_folder", &json!({ "path": ".", "csv": "table.csv", "overwrite": true, "english": true })).is_ok());
    assert!(a.call("einvoice_check_folder", &json!({ "path": ".." })).is_err());
    assert!(a.call("einvoice_check_folder", &json!({ "path": ".", "csv": "../t.csv" })).is_err());
    assert!(a.call("einvoice_check_folder", &json!({ "path": "a.xml" })).is_err(), "not a folder");
}
