//! `einvoice_detect`: which electronic invoice standard a document follows; `einvoice_validate`: the invoice checked stage by stage
//! against the schemas and rules that ship with the app.
//!
//! The document is an open document (`id`), a file (`path`, through the root confinement) or `text`. Nothing is changed, and nothing is
//! fetched: the validation needs no network by construction.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use xmlcraft_einvoice::{Detection, Standard, Syntax, detect};

use xmlcraft_einvoice::validate::{MAX_FINDINGS, Report, Stage, Status};
use xmlcraft_text::Buffer;

use crate::documents::{fail, json_result, language_source_properties, source, source_properties};

use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "einvoice_detect",
            title: "Recognise an electronic invoice",
            description: "Say whether a document is an electronic invoice (or a similar business document) and which standard it follows: the `syntax` (ubl, cii, \
                      cii-legacy for ZUGFeRD 1.0, fatturapa, order-x), the kind of `document` (Invoice, Credit note, Order, …), the `standard` (XRechnung, \
                      XRechnung extension, Peppol BIS Billing 3.0, Peppol PINT, Factur-X / ZUGFeRD 2.1+, ZUGFeRD 2.0, ZUGFeRD 1.0, EN 16931, OIOUBL, FatturaPA, \
                      Order-X, or `no standard named`), its `profile` (minimum, basic WL, basic, EN 16931, extended), `version`, and the `identifier` the document \
                      carries (UBL CustomizationID, CII guideline ID). It reads what the document says; it does not validate it. `recognised` is false for any \
                      other XML.",
            input_schema: json!({ "type": "object", "properties": language_source_properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: einvoice_detect,
        },
        ToolDef {
            name: "einvoice_validate",
            title: "Validate an electronic invoice",
            description: "Validate an electronic invoice stage by stage against the schemas and rules that ship with XmlCraft, downloading nothing: `well-formedness`, \
                      `detection` (syntax and the specification it claims), `schema` (the UBL 2.1 or UN/CEFACT CII D16B XML Schema), `en16931` (the CEN \
                      EN 16931 business rules for the syntax, Schematron 1.3.17) and `cius` (the XRechnung 3.0 rules when the document claims XRechnung; \
                      the Peppol BIS Billing 3 rules are not bundled, FatturaPA has an XML Schema only, which is not bundled either). A stage runs when \
                      the earlier ones did not fail fatally (schema problems do not stop the rules). Each finding has its `stage`, `rule` id (BR-CO-15, \
                      BR-DE-1), `severity` (fatal, warning, information, as the rule says), `message`, place (`start`, `end`, `line`, `column` of the \
                      node), the node's `path` and the rule's `test`. `totals` count the checks: passed, failed, not fired, and `not_evaluated` (a \
                      check the engine could not evaluate, listed with its reason; it is never counted as passed or failed).",
            input_schema: json!({
                "type": "object",
                "properties": validate_properties(),
                "additionalProperties": false
            }),
            read_only: true,
            destructive: false,
            handler: einvoice_validate,
        },
        ToolDef {
            name: "einvoice_model",
            title: "Read an electronic invoice into a neutral model",
            description: "Read a UBL Invoice or CreditNote or a UN/CEFACT Cross Industry Invoice into one model that does not depend on the syntax: \
                      `number`, `type_code`, `issue_date`, `due_date`, `currency`, `buyer_reference`, `order_reference`, `notes`, `seller` and `buyer` (and \
                      `payee`: `name`, `trading_name`, `id`, `address` with `lines`, `city`, `postcode`, `subdivision`, `country`, `vat_id`, \
                      `tax_registration`, `legal_id`, `contact` with `name`, `phone`, `email`, `electronic_address`), `delivery` (`date`, `party_name`, \
                      `address`), `payment` (`means_code`, `reference`, `iban`, `bic`, `account_name`, `mandate`), `payment_terms`, \
                      `allowances_charges`, `vat_breakdown` (`category`, `rate`, `taxable`, `tax`, `exemption_reason`), `totals` (`line_total`, \
                      `allowance_total`, `charge_total`, `tax_exclusive`, `tax_total`, `tax_inclusive`, `prepaid`, `rounding`, `payable`) and `lines` \
                      (`id`, `name`, `description`, `note`, `quantity`, `unit`, `net_price`, `line_total`, `vat_category`, `vat_rate`, \
                      `seller_item_id`, `period_start`, `period_end`). A value is left out when the document lacks it. Each value has the `text` the \
                      document has, its place (`start`, `end`, `line`, `column`), and, where it applies, the exact `decimal` (as a string, never a \
                      float), the ISO `date`, and the `unit` (currency of an amount, unit code of a quantity). At most 100,000 lines are read \
                      (`lines_total` counts them all); `cut` says what was left out. `recognised` is false for any other document.",
            input_schema: json!({ "type": "object", "properties": source_properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: einvoice_model,
        },
        ToolDef {
            name: "einvoice_create",
            title: "Write a new e-invoice",
            description: "Write a UN/CEFACT CII invoice (the XML of ZUGFeRD / Factur-X, profile EN 16931, or XRechnung) from what you say about it, and \
                      check it. Give quantities, net prices and VAT rates: the line amounts, the VAT breakdown and the totals are computed, never taken \
                      from you. The result says whether it passes the schema and the EN 16931 (and XRechnung) rules that ship with XmlCraft, and which \
                      rules it breaks (a term left out is one). An existing file is replaced only with `overwrite: true`. Make a PDF of it with \
                      `einvoice_render_pdf`.",
            input_schema: create_schema(),
            read_only: false,
            destructive: false,
            handler: einvoice_create,
        },
        ToolDef {
            name: "einvoice_check_pdf",
            title: "Check an invoice PDF against its XML",
            description: "Look for every value of an invoice's XML on the pages of its PDF, offline: number, dates, seller and buyer, VAT ids, IBAN, lines and \
                      totals, in the ways a page writes them (1.190,00 and 1,190.00, 01.11.2026 and 1. November 2026). Give the hybrid PDF as `path` (its \
                      embedded XML is compared with its pages), or the XML as `id`, `path` or `text` and the PDF as `pdf`. Each of `values` has `label`, \
                      `path` in the invoice model, `value` as the XML has it, `status` (found, different, missing), `on_page` (what the page has where it is \
                      different), `page` and `line` and `column` in the XML. `extra_accounts` are bank accounts the pages name and the XML does not. `agrees` \
                      is true when all values were found and there is no extra account. A page that is a picture has no text to compare (`notes` says so); \
                      a value found somewhere on a page is not shown to stand in the right place.",
            input_schema: json!({ "type": "object", "properties": check_properties(), "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: einvoice_check_pdf,
        },
        ToolDef {
            name: "einvoice_check_folder",
            title: "Check every invoice in a folder",
            description: "Read every `.xml` and `.pdf` below a folder (inside the root; links, hidden folders, `target` and `node_modules` are not entered) and \
                      give one row per file: `file`, `result` (valid, invalid, no invoice, unreadable), `findings` or `why`, `seller`, `seller_id`, `number`, \
                      `date`, `currency`, `amount` (due), `iban` and `flags` (the same number of one seller in two files; a seller with more than one bank \
                      account). `csv` also writes the table (`;` and decimal commas, or `,` and points with `english: true`); an existing file is replaced only \
                      with `overwrite: true`. Offline: the schemas and rules that ship with XmlCraft. At most 2000 files of at most 32 MB.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The folder (inside the root)" },
                    "csv": { "type": "string", "description": "Where to write the table as CSV (inside the root)" },
                    "english": { "type": "boolean", "description": "CSV with commas and decimal points instead of semicolons and decimal commas" },
                    "overwrite": { "type": "boolean", "description": "Replace `csv` if it exists (default false)" }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            read_only: false,
            destructive: false,
            handler: einvoice_check_folder,
        },
        ToolDef {
            name: "einvoice_render_pdf",
            title: "Make a PDF of an electronic invoice (ZUGFeRD / Factur-X hybrid)",
            description: "Make a PDF that shows an electronic invoice to people and carries its XML unchanged (byte for byte), and write it to `out` \
                      (inside the root; an existing file is replaced only with `overwrite: true`). The invoice is an open document (`id`), a file \
                      (`path`, whose bytes are embedded as they are) or `text`. `template` is `de` (the built-in German layout, address in the \
                      DIN 5008 window), `en`, or the path of a template file (the `invoice-template` format: header, body and footer of blocks, \
                      columns, fields, tables and totals with `{path|filter}` placeholders). A UN/CEFACT CII invoice with a Factur-X profile \
                      is embedded as `factur-x.xml` (`xrechnung.xml` for XRechnung) with the Factur-X XMP metadata and the `/AFRelationship` the \
                      specification gives; a UBL invoice is attached as `invoice.xml` (Factur-X is CII only). The file says it is PDF/A-3b, with the \
                      built-in sRGB profile as its output intent unless you give `icc_profile` (the path of an RGB, gray or CMYK output or \
                      display profile). Returns `pages`, `bytes`, `warnings` (placeholders that name nothing, characters the \
                      font lacks), `facturx` (`hybrid`, `profile`, `file_name`, `relationship`, `reason`) and `pdfa` (with `pdfa_reason`). \
                      No validator runs here (`verified` is false): the files XmlCraft makes from its fixture set (every Factur-X profile, \
                      UBL, 300 lines; templates `de` and `en`) pass veraPDF 1.30.4 as PDF/A-3b, and its CII hybrids \
                      pass Mustang 2.26.0 (2026-11-18, `cargo xtask \
                      pdf-oracle`); check a file that matters with a validator.",
            input_schema: json!({ "type": "object", "properties": render_properties(), "required": ["out"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: einvoice_render_pdf,
        },
        ToolDef {
            name: "einvoice_attach_pdf",
            title: "Put the invoice XML into an existing PDF (ZUGFeRD / Factur-X)",
            description: "Add the XML of an electronic invoice to a PDF you already have (`pdf`), keeping every page as it is, and write the \
                      result to `out` (inside the root; an existing file is replaced only with `overwrite: true`). The invoice is an open \
                      document (`id`), a file (`path`, whose bytes are embedded as they are) or `text`. The original bytes are the start of \
                      the result (an incremental update; a damaged PDF is repaired and written anew, and `warnings` says so). A PDF that says it is PDF/A-2 or PDF/A-3 is a PDF/A-3 hybrid afterwards; any \
                      other one gets the XML but is not PDF/A, and the result says so (`pdfa`, `pdfa_reason`, `warnings`). Refused: an \
                      encrypted or signed PDF, and one that already carries an invoice. Returns `bytes`, `warnings`, `facturx` and `pdfa`. \
                      Nothing checks that the pages say what the XML says: use `einvoice_check_pdf` for that. No validator runs here \
                      (`verified` is false).",
            input_schema: json!({ "type": "object", "properties": attach_properties(), "required": ["pdf", "out"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: einvoice_attach_pdf,
        },
    ]
}

fn validate_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "stages".into(),
            json!({ "type": "array", "items": { "type": "string", "enum": ["schema", "en16931", "cius"] }, "description": "The stages to run besides well-formedness and detection (all when left out)" }),
        );
        map.insert(
            "max_findings".into(),
            json!({ "type": "integer", "minimum": 0, "maximum": MAX_FINDINGS, "description": "The most findings listed (default and most 1000; all are counted)" }),
        );
    }
    properties
}

fn syntax_name(syntax: Syntax) -> &'static str {
    match syntax {
        Syntax::Ubl => "ubl",
        Syntax::Cii => "cii",
        Syntax::CiiLegacy => "cii-legacy",
        Syntax::FatturaPa => "fatturapa",
        Syntax::OrderX => "order-x",
    }
}

fn describe(d: &Detection) -> Value {
    json!({
        "recognised": true,
        "syntax": syntax_name(d.syntax),
        "document": d.document,
        "standard": d.standard.name(),
        "named": d.standard != Standard::Unspecified,
        "profile": d.profile,
        "version": d.version,
        "syntax_version": d.syntax_version,
        "identifier": d.identifier,
        "process": d.process,
    })
}

fn einvoice_detect(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let s = source(a, args)?;
    if !s.language.is_xml() {
        return json_result(json!({ "recognised": false, "reason": "the document is not XML" }));
    }
    match detect(&s.text) {
        Some(d) => json_result(describe(&d)),
        None => json_result(json!({ "recognised": false, "reason": "the document is not a known electronic invoice or business document" })),
    }
}

/// The most checks that were not evaluated the tool lists (all are counted).
const MAX_NOT_EVALUATED_LISTED: usize = 200;

fn status_json(status: &Status) -> Value {
    match status {
        Status::Passed => json!({ "status": "passed" }),
        Status::Failed => json!({ "status": "failed" }),
        Status::NotRun(why) => json!({ "status": "not-run", "reason": why }),
        Status::Error(why) => json!({ "status": "error", "reason": why }),
    }
}

fn totals_json(t: &xmlcraft_schematron::Totals) -> Value {
    json!({ "checks": t.checks, "passed": t.passed, "failed": t.failed, "not_fired": t.not_fired, "not_evaluated": t.not_evaluated })
}

fn report_json(report: &Report, text: &str) -> Value {
    let buffer = Buffer::from_text(text);
    let stages: Vec<Value> = report
        .stages
        .iter()
        .map(|s| {
            let mut v = status_json(&s.status);
            v["stage"] = json!(s.stage.key());
            v["against"] = json!(s.against);
            v["findings"] = json!(s.findings);
            if let Some(t) = &s.totals {
                v["totals"] = totals_json(t);
            }
            v
        })
        .collect();
    let findings: Vec<Value> = report
        .findings
        .iter()
        .map(|f| {
            let (end_line, end_column) = crate::documents::position_json(&buffer, f.span.end);
            json!({
                "stage": f.stage.key(),
                "rule": f.rule,
                "severity": f.severity.key(),
                "message": f.message,
                "start": f.span.start,
                "end": f.span.end,
                "line": f.line,
                "column": f.column,
                "end_line": end_line,
                "end_column": end_column,
                "path": f.path,
                "test": f.test,
                "context": f.context,
            })
        })
        .collect();
    let not_evaluated: Vec<Value> = report
        .not_evaluated
        .iter()
        .take(MAX_NOT_EVALUATED_LISTED)
        .map(|n| json!({ "stage": n.stage.key(), "rule": n.rule, "test": n.test, "context": n.context, "reason": n.reason }))
        .collect();
    let detection = match &report.detection {
        Some(d) => describe(d),
        None => json!({ "recognised": false }),
    };
    json!({
        "valid": report.valid(),
        "detection": detection,
        "stages": stages,
        "findings": findings,
        "findings_total": report.findings_total,
        "truncated": report.findings_total > report.findings.len(),
        "totals": totals_json(&report.totals),
        "not_evaluated": not_evaluated,
        "not_evaluated_total": report.not_evaluated_total,
    })
}

fn einvoice_validate(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let stages = match args.get("stages") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let mut stages = Vec::new();
            for item in items {
                let stage = item
                    .as_str()
                    .and_then(Stage::from_key)
                    .filter(|s| matches!(s, Stage::Schema | Stage::En16931 | Stage::Cius))
                    .ok_or_else(|| ToolError::InvalidArgs(format!("stages: {item} is not one of schema, en16931, cius")))?;
                stages.push(stage);
            }
            Some(stages)
        }
        Some(_) => return Err(ToolError::InvalidArgs("stages is a list of schema, en16931, cius".into())),
    };
    let max_findings = match args.get("max_findings") {
        None | Some(Value::Null) => MAX_FINDINGS,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n <= MAX_FINDINGS)
            .ok_or_else(|| ToolError::InvalidArgs(format!("max_findings is a whole number from 0 to {MAX_FINDINGS}")))?,
    };
    let s = source(a, args)?;
    if !s.language.is_xml() {
        return Err(ToolError::InvalidArgs("einvoice_validate reads XML documents".into()));
    }
    let location = s.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let report = xmlcraft_engine::einvoice::einvoice_validate(&s.text, &location, stages, max_findings)
        .map_err(|why| ToolError::Failed(format!("the validation failed: {why}")))?;
    let mut value = report_json(&report, &s.text);
    value["lossy"] = json!(s.lossy);
    json_result(value)
}

/// A decimal as a plain string with the document's digits (`-12.50`).
fn decimal_string(d: xmlcraft_einvoice::model::Decimal) -> String {
    let (whole, fraction) = d.digits();
    let sign = if d.is_negative() { "-" } else { "" };
    if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

fn field_json(f: &xmlcraft_einvoice::model::Field, buffer: &Buffer) -> Value {
    let (line, column) = crate::documents::position_json(buffer, f.range.start);
    let mut v = json!({ "text": f.text, "start": f.range.start, "end": f.range.end, "line": line, "column": column });
    if let Some(d) = f.decimal {
        v["decimal"] = json!(decimal_string(d));
    }
    if let Some(d) = f.date {
        v["date"] = json!(d.format("%Y-%m-%d").to_string());
    }
    if let Some(u) = &f.unit {
        v["unit"] = json!(u);
    }
    v
}

fn node_json(node: &xmlcraft_einvoice::model::Node<'_>, buffer: &Buffer) -> Value {
    use xmlcraft_einvoice::model::Node;
    match node {
        Node::Field(f) => field_json(f, buffer),
        Node::List(items) => Value::Array(items.iter().map(|n| node_json(n, buffer)).collect()),
        Node::Group(children) => Value::Object(children.iter().map(|(name, n)| ((*name).to_owned(), node_json(n, buffer))).collect()),
    }
}

fn einvoice_model(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let s = source(a, args)?;
    if !s.language.is_xml() {
        return Err(ToolError::InvalidArgs("einvoice_model reads XML documents".into()));
    }
    let model = xmlcraft_engine::einvoice::einvoice_model(&s.text).map_err(|why| ToolError::Failed(format!("reading the invoice failed: {why}")))?;
    let Some(invoice) = model else {
        return json_result(
            json!({ "recognised": false, "reason": "the document is not a UBL Invoice or CreditNote or a CII CrossIndustryInvoice" }),
        );
    };
    let buffer = Buffer::from_text(&s.text);
    let mut value = node_json(&invoice.tree(), &buffer);
    value["recognised"] = json!(true);
    value["syntax"] = json!(syntax_name(invoice.syntax));
    value["document"] = json!(invoice.document);
    value["lines_total"] = json!(invoice.lines_total);
    value["cut"] = json!(invoice.cut);
    value["lossy"] = json!(s.lossy);
    json_result(value)
}

fn create_schema() -> Value {
    let text = json!({ "type": "string" });
    let number = json!({ "type": ["string", "number"], "description": "with a decimal point" });
    let date = json!({ "type": "string", "description": "2026-11-30" });
    let party = json!({
        "type": "object",
        "properties": {
            "name": text, "trading_name": text, "id": text, "street": { "type": ["string", "array"] }, "postcode": text, "city": text,
            "country": { "type": "string", "description": "ISO code, such as DE" }, "vat_id": text,
            "tax_number": { "type": "string", "description": "Steuernummer" }, "legal_id": { "type": "string", "description": "register number" },
            "contact_name": text, "phone": text, "email": text, "electronic_address": { "type": "string", "description": "e-mail invoices go to" }
        },
        "additionalProperties": false
    });
    json!({
        "type": "object",
        "properties": {
            "invoice": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "enum": ["en16931", "xrechnung"] }, "number": text,
                    "type_code": { "type": "string", "description": "380 invoice (default), 381 credit note, 384 corrected" },
                    "issue_date": date, "delivery_date": date, "delivery_country": text, "due_date": date,
                    "currency": { "type": "string", "description": "default EUR" }, "buyer_reference": { "type": "string", "description": "Leitweg-ID" },
                    "order_reference": text, "notes": { "type": ["string", "array"] }, "seller": party, "buyer": party,
                    "payment": {
                        "type": "object",
                        "properties": { "means_code": text, "iban": text, "bic": text, "account_name": text, "reference": text, "mandate": text },
                        "additionalProperties": false
                    },
                    "payment_terms": text,
                    "lines": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": text, "description": text, "seller_item_id": text, "quantity": number,
                                "unit": { "type": "string", "description": "C62 piece (default), HUR hour, DAY day" }, "net_price": number,
                                "vat_category": { "type": "string", "description": "S (default), Z, E, AE, K, G, O" }, "vat_rate": number
                            },
                            "required": ["net_price", "vat_rate"],
                            "additionalProperties": false
                        }
                    },
                    "charges": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "charge": { "type": "boolean", "description": "true adds, false (default) takes off" }, "amount": number,
                                "reason": text, "vat_category": text, "vat_rate": number
                            },
                            "required": ["amount", "vat_rate"],
                            "additionalProperties": false
                        }
                    },
                    "exemption_reason": text, "prepaid": number
                },
                "additionalProperties": false
            },
            "output": { "type": "string", "description": "The XML file to write (inside the root)" },
            "overwrite": { "type": "boolean" }
        },
        "required": ["invoice", "output"],
        "additionalProperties": false
    })
}

/// `overwrite` of the tools that write a file.
pub(crate) fn overwrite_arg(args: &Value) -> Result<bool> {
    match args.get("overwrite") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(ToolError::InvalidArgs("overwrite is true or false".into())),
    }
}

fn einvoice_create(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let invoice = args.get("invoice").ok_or_else(|| ToolError::InvalidArgs("`invoice` is required".into()))?;
    let out = args.get("output").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`output` (the file to write) is required".into()))?;
    let overwrite = overwrite_arg(args)?;
    let draft = xmlcraft_engine::einvoice_draft::draft_from_json(invoice).map_err(ToolError::InvalidArgs)?;
    let xml = xmlcraft_einvoice::write::cii(&draft).map_err(|e| ToolError::Failed(e.to_string()))?;
    let totals = xmlcraft_einvoice::write::totals(&draft).map_err(|e| ToolError::Failed(e.to_string()))?;
    let mut result = write_invoice(a, &xml, out, overwrite)?;
    result["totals"] = draft_totals_json(&totals);
    json_result(result)
}

/// The sums of a draft, as the tools say them.
pub(crate) fn draft_totals_json(totals: &xmlcraft_einvoice::write::DraftTotals) -> Value {
    json!({
        "lines": totals.line_total.to_string(), "without_vat": totals.tax_basis.to_string(), "vat": totals.tax_total.to_string(),
        "with_vat": totals.grand_total.to_string(), "due": totals.payable.to_string(),
    })
}

/// Write the invoice XML to `out` and check it against the rules.
pub(crate) fn write_invoice(a: &mut Automation, xml: &str, out: &str, overwrite: bool) -> Result<Value> {
    let target = a.confinement.resolve_write(out)?;
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("{} is a symbolic link, and is not written through", target.display()));
    }
    if target.exists() && !overwrite {
        return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
    }
    xmlcraft_platform::files::write_file(&target, xml.as_bytes()).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    let location = target.to_string_lossy().into_owned();
    let report = xmlcraft_engine::einvoice::einvoice_validate(xml, &location, None, MAX_CREATE_FINDINGS).map_err(ToolError::Failed)?;
    let findings: Vec<Value> =
        report.findings.iter().map(|f| json!({ "rule": f.rule, "severity": f.severity.key(), "message": f.message })).collect();
    Ok(json!({ "written": location, "valid": report.valid(), "findings": findings, "not_evaluated": report.not_evaluated_total }))
}

/// The most rule findings `einvoice_create` answers with.
const MAX_CREATE_FINDINGS: usize = 50;

pub(crate) fn check_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "pdf".into(),
            json!({ "type": "string", "description": "The PDF to compare with (inside the root), when the XML is given separately" }),
        );
    }
    properties
}

/// The XML of an invoice and the PDF it is held against: the XML as `id`, `path` or `text` and the PDF as `pdf`, or the PDF it came
/// from (an open hybrid PDF, or a `path` that is one).
pub(crate) fn xml_and_pdf(a: &mut Automation, args: &Value, tool: &str) -> Result<(String, Arc<Vec<u8>>)> {
    let s = source(a, args)?;
    if !s.language.is_xml() {
        return Err(ToolError::InvalidArgs(format!("{tool} reads XML documents and invoice PDFs")));
    }
    let pdf = match args.get("pdf") {
        Some(Value::String(path)) => read_side_file_any(a, path)?,
        Some(Value::Null) | None => match (s.id.and_then(|id| a.session.documents().iter().find(|d| d.id() == id)), s.path.as_deref()) {
            (Some(document), _) if document.pdf_file().is_some() => document.pdf_file().map(|f| f.to_vec()).unwrap_or_default(),
            // (A `path` that is a PDF was read as its XML; its bytes are the pages.)
            (None, Some(path)) if args.get("path").is_some() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) => {
                xmlcraft_platform::files::read_file(path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?.bytes
            }
            _ => return Err(ToolError::InvalidArgs("the XML did not come from a PDF: give the PDF as `pdf`".into())),
        },
        Some(_) => return Err(ToolError::InvalidArgs("pdf is the path of a PDF file".into())),
    };
    Ok((s.text.to_string(), Arc::new(pdf)))
}

/// The invoice the XML holds.
pub(crate) fn invoice_of(xml: &str) -> Result<xmlcraft_einvoice::model::Invoice> {
    let model = xmlcraft_engine::einvoice::einvoice_model(xml).map_err(|why| ToolError::Failed(format!("reading the invoice failed: {why}")))?;
    match model {
        Some(invoice) => Ok(invoice),
        None => fail("the document is not a UBL Invoice or CreditNote or a CII CrossIndustryInvoice"),
    }
}

fn einvoice_check_pdf(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let (xml, pdf) = xml_and_pdf(a, args, "einvoice_check_pdf")?;
    let invoice = invoice_of(&xml)?;
    let check = xmlcraft_engine::invoice_check::check_pdf(&xml, &invoice, pdf, Arc::new(AtomicBool::new(false)))
        .map_err(|why| ToolError::Failed(format!("comparing with the PDF failed: {why}")))?;
    let buffer = Buffer::from_text(&xml);
    use xmlcraft_engine::invoice_check::Status as Verdict;
    let values: Vec<Value> = check
        .rows
        .iter()
        .map(|r| {
            let at = buffer.position(r.range.start);
            json!({
                "label": r.label, "path": r.path, "value": r.value, "status": r.status.name(), "on_page": r.page_value,
                "page": r.place.map(|p| p.page + 1), "line": at.line + 1, "column": at.col + 1,
            })
        })
        .collect();
    json_result(json!({
        "agrees": check.agrees(),
        "found": check.count(Verdict::Found),
        "different": check.count(Verdict::Different),
        "missing": check.count(Verdict::Missing),
        "values": values,
        "extra_accounts": check.extra.iter().map(|e| json!({ "value": e.value, "page": e.place.page + 1 })).collect::<Vec<_>>(),
        "notes": check.notes,
    }))
}

fn flag_arg(args: &Value, name: &str) -> Result<bool> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(ToolError::InvalidArgs(format!("{name} is true or false"))),
    }
}

fn einvoice_check_folder(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    use xmlcraft_engine::invoice_folder as folder;
    let path = args.get("path").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`path` (the folder) is required".into()))?;
    let root = a.confinement.resolve_read(path)?;
    if !root.is_dir() {
        return fail(format!("{} is not a folder", root.display()));
    }
    let (english, overwrite) = (flag_arg(args, "english")?, flag_arg(args, "overwrite")?);
    // (The table's place is settled before the work of reading the folder.)
    let out = match args.get("csv") {
        None | Some(Value::Null) => None,
        Some(Value::String(out)) => {
            let target = a.confinement.resolve_write(out)?;
            if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
                return fail(format!("{} is a symbolic link, and is not written through", target.display()));
            }
            if target.exists() && !overwrite {
                return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
            }
            Some(target)
        }
        Some(_) => return Err(ToolError::InvalidArgs("csv is the path of the file to write".into())),
    };
    let walked = xmlcraft_platform::walk::files(&root, &folder::is_candidate, folder::MAX_FILES);
    let read = |path: &std::path::Path| -> std::result::Result<Vec<u8>, String> {
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        if size > folder::MAX_FILE_BYTES {
            return Err(format!("over {} MB", folder::MAX_FILE_BYTES / (1024 * 1024)));
        }
        xmlcraft_platform::files::read_file(path).map(|l| l.bytes).map_err(|e| e.to_string())
    };
    let mut rows = Vec::new();
    folder::check(&root, &walked.files, &read, &AtomicBool::new(false), &mut |row| rows.push(row));
    folder::flag(&mut rows);
    if let Some(target) = &out {
        xmlcraft_platform::files::write_file(target, folder::csv(&rows, !english).as_bytes())
            .map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    }
    let listed: Vec<Value> = rows
        .iter()
        .map(|r| {
            let amount = r.amount.map(|d| d.to_string());
            let mut row = json!({
                "file": r.file, "result": r.verdict.name(), "seller": r.seller, "seller_id": r.seller_id, "number": r.number, "date": r.date,
                "currency": r.currency, "amount": amount, "iban": r.iban, "flags": r.flags,
            });
            match &r.verdict {
                folder::Verdict::Invalid(n) => row["findings"] = json!(n),
                folder::Verdict::Unreadable(why) => row["why"] = json!(why),
                _ => {}
            }
            row
        })
        .collect();
    json_result(json!({
        "files": listed,
        "truncated": walked.truncated,
        "unreadable_folders": walked.unreadable,
        "written": out.map(|p| p.display().to_string()),
    }))
}

fn render_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert(
            "template".into(),
            json!({ "type": "string", "description": "`de` (default), `en`, or the path of an invoice template file inside the root" }),
        );
        map.insert("out".into(), json!({ "type": "string", "description": "The PDF file to write, inside the root" }));
        map.insert("overwrite".into(), json!({ "type": "boolean", "description": "Replace `out` when it exists (default false)" }));
        map.insert(
            "icc_profile".into(),
            json!({ "type": "string", "description": "The path of an ICC output or display profile for the PDF/A-3 output intent" }),
        );
        map.insert("logo".into(), json!({ "type": "string", "description": "The path of a PNG or JPEG logo inside the root" }));
        map.insert("accent".into(), json!({ "type": "string", "description": "The colour of titles, headings and their rules (`#1a5fb4`)" }));
        map.insert("footer".into(), json!({ "type": "string", "description": "Up to six lines of your own in the footer of every page" }));
        map.insert(
            "payment_code".into(),
            json!({ "type": "boolean", "description": "Show the SEPA payment QR code (GiroCode) when the invoice is paid by credit transfer in euros" }),
        );
    }
    properties
}

fn attach_properties() -> Value {
    let mut properties = source_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert("pdf".into(), json!({ "type": "string", "description": "The PDF to add the XML to, inside the root (it is not changed)" }));
        map.insert("out".into(), json!({ "type": "string", "description": "The PDF file to write, inside the root" }));
        map.insert("overwrite".into(), json!({ "type": "boolean", "description": "Replace `out` when it exists (default false)" }));
    }
    properties
}

/// The largest template or ICC profile read.
const MAX_SIDE_FILE: usize = 4 * 1024 * 1024;

fn read_side_file(a: &Automation, path: &str, what: &str) -> Result<Vec<u8>> {
    let resolved = a.confinement.resolve_read(path)?;
    let loaded = xmlcraft_platform::files::read_file(&resolved).map_err(|e| ToolError::Failed(format!("{what} {}: {e}", resolved.display())))?;
    if loaded.bytes.len() > MAX_SIDE_FILE {
        return Err(ToolError::Failed(format!("{what} {} is larger than {} MiB", resolved.display(), MAX_SIDE_FILE / (1024 * 1024))));
    }
    Ok(loaded.bytes)
}

fn einvoice_render_pdf(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let out = args.get("out").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`out` (the PDF to write) is required".into()))?;
    let overwrite = match args.get("overwrite") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("overwrite is true or false".into())),
    };
    let template_text = match args.get("template") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) if t == "de" || t == "en" => None,
        Some(Value::String(path)) => {
            let bytes = read_side_file(a, path, "the template")?;
            Some(String::from_utf8(bytes).map_err(|_| ToolError::Failed(format!("the template {path} is not UTF-8")))?)
        }
        Some(_) => return Err(ToolError::InvalidArgs("template is `de`, `en` or the path of a template file".into())),
    };
    let template = match (args.get("template").and_then(Value::as_str), template_text.as_deref()) {
        (_, Some(t)) => xmlcraft_invoice_pdf::TemplateSource::Text(t),
        (Some("en"), None) => xmlcraft_invoice_pdf::TemplateSource::En,
        _ => xmlcraft_invoice_pdf::TemplateSource::De,
    };
    let icc = match args.get("icc_profile") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) => Some(read_side_file(a, path, "the ICC profile")?),
        Some(_) => return Err(ToolError::InvalidArgs("icc_profile is the path of an ICC profile".into())),
    };
    let logo = match args.get("logo") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) => Some(read_side_file(a, path, "the logo")?),
        Some(_) => return Err(ToolError::InvalidArgs("logo is the path of a PNG or JPEG file".into())),
    };
    let accent = match args.get("accent") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .and_then(xmlcraft_invoice_pdf::Rgb::parse)
                .ok_or_else(|| ToolError::InvalidArgs("accent is a colour such as `#1a5fb4`".into()))?,
        ),
    };
    let footer = match args.get("footer") {
        None | Some(Value::Null) => "",
        Some(Value::String(t)) => t,
        Some(_) => return Err(ToolError::InvalidArgs("footer is text".into())),
    };
    let payment_code = match args.get("payment_code") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("payment_code is true or false".into())),
    };
    let target = write_target(a, out, overwrite)?;
    let (text, bytes) = invoice_source(a, args, "einvoice_render_pdf")?;
    let time = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let branding = xmlcraft_invoice_pdf::Branding { logo: logo.as_deref(), accent, footer, payment_code };
    let options = xmlcraft_invoice_pdf::Options { template, time, icc_profile: icc.as_deref(), branding };
    let rendered = xmlcraft_engine::einvoice::einvoice_render_pdf(&text, &bytes, &options)
        .map_err(|why| ToolError::Failed(format!("rendering the invoice failed: {why}")))?
        .map_err(|e| match e {
            xmlcraft_invoice_pdf::RenderError::NotAnInvoice(why) => ToolError::InvalidArgs(why),
            other => ToolError::Failed(other.to_string()),
        })?;
    let written =
        xmlcraft_platform::files::write_file(&target, &rendered.bytes).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    let f = &rendered.facturx;
    // A file written whose folder could not be flushed is written, with one more warning.
    let warnings: Vec<&str> = rendered.warnings.iter().map(String::as_str).chain(written.not_flushed.as_deref()).collect();
    json_result(json!({
        "written": target.display().to_string(),
        "pages": rendered.pages,
        "bytes": rendered.bytes.len(),
        "warnings": warnings,
        "facturx": { "hybrid": f.hybrid, "profile": f.profile, "file_name": f.file_name, "relationship": f.relationship, "reason": f.reason },
        "pdfa": rendered.pdfa,
        "pdfa_reason": rendered.pdfa_reason,
        "verified": false,
    }))
}

/// `out` resolved for writing: never through a symbolic link, and over an existing file only when asked.
fn write_target(a: &Automation, out: &str, overwrite: bool) -> Result<std::path::PathBuf> {
    let target = a.confinement.resolve_write(out)?;
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("{} is a symbolic link, and is not written through", target.display()));
    }
    if target.exists() && !overwrite {
        return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
    }
    Ok(target)
}

/// The invoice's text and the bytes to embed: a file's own bytes (whatever its encoding), else the text as UTF-8.
fn invoice_source(a: &mut Automation, args: &Value, tool: &str) -> Result<(String, Vec<u8>)> {
    let s = source(a, args)?;
    if !s.language.is_xml() {
        return Err(ToolError::InvalidArgs(format!("{tool} reads XML documents")));
    }
    if s.lossy {
        return fail("the file has bytes that are not valid in its encoding; it would not be embedded unchanged");
    }
    let file_bytes = match args.get("path").and_then(Value::as_str) {
        Some(path) => Some(read_side_file_any(a, path)?).filter(|b| !b.starts_with(b"%PDF")),
        None => None,
    };
    let bytes = match file_bytes {
        Some(b) => b,
        None => {
            if let Some(encoding) = crate::pdf::declared_encoding(&s.text)
                && !encoding.eq_ignore_ascii_case("utf-8")
                && !encoding.eq_ignore_ascii_case("utf8")
            {
                return fail(format!(
                    "the document declares the encoding {encoding}, and its text would be embedded as UTF-8: give the file by `path` to embed its bytes"
                ));
            }
            s.text.as_bytes().to_vec()
        }
    };
    Ok((s.text.to_string(), bytes))
}

fn einvoice_attach_pdf(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let pdf =
        args.get("pdf").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`pdf` (the PDF to add the XML to) is required".into()))?;
    let out = args.get("out").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`out` (the PDF to write) is required".into()))?;
    let overwrite = match args.get("overwrite") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("overwrite is true or false".into())),
    };
    let original = read_side_file_any(a, pdf)?;
    let target = write_target(a, out, overwrite)?;
    let (text, bytes) = invoice_source(a, args, "einvoice_attach_pdf")?;
    let time = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let attached = xmlcraft_engine::einvoice::einvoice_attach_pdf(&original, &text, &bytes, time)
        .map_err(|why| ToolError::Failed(format!("adding the invoice failed: {why}")))?
        .map_err(|e| match e {
            xmlcraft_invoice_pdf::RenderError::NotAnInvoice(why) => ToolError::InvalidArgs(why),
            other => ToolError::Failed(other.to_string()),
        })?;
    let written =
        xmlcraft_platform::files::write_file(&target, &attached.bytes).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    let f = &attached.facturx;
    let warnings: Vec<&str> = attached.warnings.iter().map(String::as_str).chain(written.not_flushed.as_deref()).collect();
    json_result(json!({
        "written": target.display().to_string(),
        "bytes": attached.bytes.len(),
        "warnings": warnings,
        "facturx": { "hybrid": f.hybrid, "profile": f.profile, "file_name": f.file_name, "relationship": f.relationship, "reason": f.reason },
        "pdfa": attached.pdfa,
        "pdfa_reason": attached.pdfa_reason,
        "verified": false,
    }))
}

/// The bytes of the invoice file given by `path` (bounded like the documents the tools read).
pub(crate) fn read_side_file_any(a: &Automation, path: &str) -> Result<Vec<u8>> {
    let resolved = a.confinement.resolve_read(path)?;
    xmlcraft_platform::files::read_file(&resolved).map(|l| l.bytes).map_err(|e| ToolError::Failed(format!("{}: {e}", resolved.display())))
}
