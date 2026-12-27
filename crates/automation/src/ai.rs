//! The AI tools: what would answer (`ai_status`), which models a provider has (`ai_models`), what a problem means (`ai_explain`),
//! putting problems right (`ai_fix`), an XPath expression for a question in words (`ai_query`), a transformation for a
//! result described in words (`ai_transform`), realistic values for a sample (`ai_fill_values`), a second opinion on an
//! invoice PDF (`ai_check_invoice`) and the terms of an invoice read from its PDF (`ai_read_invoice`).
//!
//! Nothing is sent to a provider unless the program gave the session [`AiAccess`] (`xmlcraft-cli … --allow-ai`): the person who
//! starts the tools decides that text may leave the computer, as `AGENTS.md` §4 says.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use xmlcraft_ai::{Choice, Config, Provider, Transport};
use xmlcraft_engine::ai::explain;
use xmlcraft_engine::ai::fix;
use xmlcraft_engine::ai::grammar::{Check, Grammar, Kind as GrammarKindGiven};
use xmlcraft_engine::ai::opinion;
use xmlcraft_engine::ai::query;
use xmlcraft_engine::ai::read_invoice;
use xmlcraft_engine::ai::transform;
use xmlcraft_engine::ai::values;
use xmlcraft_engine::generate::{GrammarKind, grammar_kind};
use xmlcraft_engine::invoice_check;
use xmlcraft_engine::language::Language;
use xmlcraft_syntax::{Diagnostic, Severity};
use xmlcraft_text::{Buffer, apply_edits};

use crate::documents::{index_of, json_result, language_source_properties, source, text_arg};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// Reads an environment variable.
pub type Environment = Box<dyn Fn(&str) -> Option<String> + Send>;

/// What the tools ask providers with.
pub struct AiAccess {
    pub transport: Box<dyn Transport + Send>,
    /// Where the keys and the choice of provider come from.
    pub environment: Environment,
}

/// What a person is told when their text would go to the free gateway.
pub const FREE_GATEWAY_WARNING: &str =
    "no API key was found, so this goes to the free Kilo gateway without an account; the providers behind it may log and keep what is sent";

const NOT_ALLOWED: &str = "this session may not ask AI providers: the program that serves these tools has to be started with --allow-ai";

pub(crate) fn tools() -> Vec<ToolDef> {
    let provider = json!({
        "type": "string",
        "enum": Provider::ALL.iter().map(|p| p.id()).collect::<Vec<_>>(),
        "description": "The provider to use instead of the one the environment names (XMLCRAFT_AI_PROVIDER, else the first provider whose key is set, else the free Kilo gateway)"
    });
    let mut fix_properties = language_source_properties();
    if let Some(map) = fix_properties.as_object_mut() {
        map.insert("line".into(), json!({ "type": "integer", "minimum": 1, "description": "Only the problems that start on this line" }));
        map.insert(
            "apply".into(),
            json!({ "type": "boolean", "description": "Make the changes: an open document is edited as one undo step (not saved), otherwise the new `text` is returned" }),
        );
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let mut explain_properties = language_source_properties();
    if let Some(map) = explain_properties.as_object_mut() {
        map.insert(
            "line".into(),
            json!({ "type": "integer", "minimum": 1, "description": "Explain the first problem that starts on this line, not the document's first" }),
        );
        map.insert(
            "answer_in".into(),
            json!({ "type": "string", "enum": explain::ANSWER_LANGUAGES.iter().map(|(code, ..)| *code).collect::<Vec<_>>(), "description": "The language of the explanation (default: en)" }),
        );
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let mut query_properties = language_source_properties();
    if let Some(map) = query_properties.as_object_mut() {
        map.insert("wish".into(), json!({ "type": "string", "minLength": 1, "description": "What is looked for, in words" }));
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let mut transform_properties = language_source_properties();
    if let Some(map) = transform_properties.as_object_mut() {
        map.insert("wish".into(), json!({ "type": "string", "minLength": 1, "description": "What should come out, in words" }));
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let mut values_properties = language_source_properties();
    if let Some(map) = values_properties.as_object_mut() {
        map.insert("description".into(), json!({ "type": "string", "description": "What the document is about, to steer the values" }));
        map.insert("schema_path".into(), json!({ "type": "string", "description": "An XML Schema, DTD or JSON Schema to hold the values against, for a document that does not name its own" }));
        map.insert(
            "apply".into(),
            json!({ "type": "boolean", "description": "Write the values: into an open document as one undo step, else returned as `text`" }),
        );
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let mut check_properties = crate::einvoice::check_properties();
    if let Some(map) = check_properties.as_object_mut() {
        map.insert(
            "answer_in".into(),
            json!({ "type": "string", "enum": explain::ANSWER_LANGUAGES.iter().map(|(code, ..)| *code).collect::<Vec<_>>(), "description": "The language of the observations (default: en)" }),
        );
        map.insert("show_sent".into(), json!({ "type": "boolean", "description": "Also return everything that was sent to the provider" }));
        map.insert("provider".into(), provider.clone());
        map.insert("model".into(), json!({ "type": "string", "description": "The model to ask instead of the provider's default" }));
    }
    let read_properties = json!({
        "pdf": { "type": "string", "description": "The invoice to read, a PDF (inside the root)" },
        "output": { "type": "string", "description": "Also write the invoice as CII XML to this file" },
        "overwrite": { "type": "boolean" },
        "profile": { "type": "string", "enum": ["en16931", "xrechnung"] },
        "show_sent": { "type": "boolean", "description": "Also return everything that was sent to the provider" },
        "provider": provider.clone(),
        "model": { "type": "string", "description": "The model to ask instead of the provider's default" }
    });
    vec![
        ToolDef {
            name: "ai_read_invoice",
            title: "Read an invoice PDF into an e-invoice with AI",
            description: "Ask a model for the terms of an invoice from its PDF (the text of its pages, and pictures of pages that have no text, are sent to the provider; needs --allow-ai). The answer is read strictly, the sums are computed by XmlCraft and never taken from the model, and every value of the XML made of it is looked for on the pages (`values`: found, different or missing), so check what is not found before using it. With `output`, the CII XML is written and held against the rules. `einvoice_create` writes an invoice from terms you give yourself.",
            input_schema: json!({ "type": "object", "properties": read_properties, "required": ["pdf"], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: ai_read_invoice,
        },
        ToolDef {
            name: "ai_check_invoice",
            title: "A second opinion on an invoice PDF with AI",
            description: "Ask a model where the pages of an invoice PDF disagree with its XML, or show something that matters and the XML lacks (a discount, other payment terms, another account). The values of the XML, the text of the pages, and pictures of pages that have no text are sent to the provider; needs --allow-ai. Every quote of the answer is looked for on the pages (`on_page`; null where the page is a picture). Give the hybrid PDF as `path`, or the XML as `id`, `path` or `text` and the PDF as `pdf`. An opinion, not a check: `einvoice_check_pdf` compares the values offline.",
            input_schema: json!({ "type": "object", "properties": check_properties, "required": [], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_check_invoice,
        },
        ToolDef {
            name: "ai_fill_values",
            title: "Fill in realistic values with AI",
            description: "Ask a model for realistic values for an XML or JSON document such as a generated sample, keep those the grammar it names still accepts (the others stay as they were, after one more try) and say what changes. Nothing is changed unless `apply` is true. The values with their paths are sent to the provider, not the rest of the document; needs --allow-ai.",
            input_schema: json!({ "type": "object", "properties": values_properties, "required": [], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: ai_fill_values,
        },
        ToolDef {
            name: "ai_transform",
            title: "Transform with AI",
            description: "Ask a model for an XQuery 3.1 program that makes what `wish` says of an XML, JSON or YAML document, run it here (it can read nothing but the document) and return the program with what it makes. The model is sent the document's outline (each path, how often it occurs, one value), not the document; needs --allow-ai.",
            input_schema: json!({ "type": "object", "properties": transform_properties, "required": ["wish"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_transform,
        },
        ToolDef {
            name: "ai_query",
            title: "Write a query with AI",
            description: "Ask a model for an XPath 3.1 expression that gives what `wish` says of an XML document, run it and return it with how many items it finds. The model is sent the document's outline (each path, how often it occurs, one value), not the document; needs --allow-ai.",
            input_schema: json!({ "type": "object", "properties": query_properties, "required": ["wish"], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_query,
        },
        ToolDef {
            name: "ai_explain",
            title: "Explain a problem with AI",
            description: "Ask a model what one problem of a document means and how to put it right. The problem and the part of the document around it are sent to the provider; needs --allow-ai.",
            input_schema: json!({ "type": "object", "properties": explain_properties, "required": [], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_explain,
        },
        ToolDef {
            name: "ai_fix",
            title: "Fix problems with AI",
            description: "Ask a model to put right what is wrong with a document (its syntax, and the grammar it names: DTD, XML Schema, RELAX NG, Schematron, JSON Schema, e-invoice rules), check the changed text the same way and say what it found: how many of the problems are gone, what would be new, and each change. Nothing is changed unless `apply` is true. The document, or the parts around the problems, is sent to the provider; needs --allow-ai.",
            input_schema: json!({ "type": "object", "properties": fix_properties, "required": [], "additionalProperties": false }),
            read_only: false,
            destructive: false,
            handler: ai_fix,
        },
        ToolDef {
            name: "ai_status",
            title: "Which AI provider answers",
            description: "Which provider and model the AI tools would ask, where its key comes from (never the key), and whether this session may ask at all. Sends nothing.",
            input_schema: json!({ "type": "object", "properties": { "provider": provider }, "required": [], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_status,
        },
        ToolDef {
            name: "ai_models",
            title: "List a provider's models",
            description: "The names of the models the provider offers. Asks the provider, so the session must allow AI (--allow-ai); no document is sent.",
            input_schema: json!({ "type": "object", "properties": { "provider": provider }, "required": [], "additionalProperties": false }),
            read_only: true,
            destructive: false,
            handler: ai_models,
        },
    ]
}

/// The provider, model and key that answer, from the environment, or the reason there is none.
pub(crate) fn config(access: &AiAccess, args: &Value) -> Result<Config> {
    let choice = Choice {
        provider: text_arg(args, "provider").and_then(Provider::from_id),
        model: text_arg(args, "model").unwrap_or_default().to_owned(),
        ..Choice::default()
    };
    xmlcraft_ai::config::resolve(&choice, &*access.environment, &|_| None).map_err(|e| ToolError::Failed(e.to_string()))
}

/// The session's access, or why it has none.
pub(crate) fn access(a: &Automation) -> Result<&AiAccess> {
    a.ai.as_ref().ok_or_else(|| ToolError::Failed(NOT_ALLOWED.to_owned()))
}

fn ai_status(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let Some(access) = a.ai.as_ref() else {
        return json_result(json!({ "allowed": false, "why": NOT_ALLOWED }));
    };
    let config = config(access, args)?;
    let mut out = json!({
        "allowed": true,
        "provider": config.provider.id(),
        "model": config.model,
        "address": config.base_url,
        "key": match config.key_source {
            xmlcraft_ai::config::KeySource::Saved => "saved",
            xmlcraft_ai::config::KeySource::Environment => "environment",
            xmlcraft_ai::config::KeySource::None => "none",
        },
        "free_gateway": config.is_free_gateway(),
    });
    if config.is_free_gateway() {
        out["warning"] = json!(FREE_GATEWAY_WARNING);
    }
    json_result(out)
}

fn ai_models(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let access = access(a)?;
    let config = config(access, args)?;
    let models = xmlcraft_ai::list_models(&*access.transport, &config).map_err(|e| ToolError::Failed(e.to_string()))?;
    json_result(json!({ "provider": config.provider.id(), "count": models.len(), "models": models }))
}

/// Problems as a tool lists them: where they are in `text`, and what is wrong.
fn listed(text: &Buffer, problems: &[Diagnostic]) -> Vec<Value> {
    problems.iter().map(|d| json!({ "line": text.position(d.span.start.min(text.len())).line + 1, "message": d.message() })).collect()
}

/// The grammar in the file at `path` (inside the root the session is confined to).
fn given_grammar(a: &Automation, path: &str) -> Result<Grammar> {
    let read = source(a, &json!({ "path": path }))?;
    let kind = match read.language {
        Language::Json(_) | Language::Yaml => GrammarKindGiven::JsonSchema,
        _ => match grammar_kind(&read.text) {
            GrammarKind::Xsd => GrammarKindGiven::Xsd,
            GrammarKind::Dtd => GrammarKindGiven::Dtd,
        },
    };
    let location = read.path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Grammar { kind, text: read.text, location })
}

fn ai_fill_values(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let source = source(a, args)?;
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = crate::validate::schema_resolver(a);
    let language = source.language;
    let given = match text_arg(args, "schema_path") {
        Some(path) => Some(given_grammar(a, path)?),
        None => None,
    };
    let grammar = given.is_some() || fix::check(&resolver, language, &source.text, &location, false).validity.is_some();
    let mut check: Check<'_> = match &given {
        Some(grammar) => grammar.checker(&resolver).map_err(|why| ToolError::Failed(format!("the schema cannot be used: {why}")))?,
        None => Box::new(|text| fix::check(&resolver, language, text, &location, false).all().cloned().collect()),
    };
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let filled = values::fill(
        language,
        &source.text,
        text_arg(args, "description").unwrap_or_default(),
        &mut |prompt| xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {}),
        &mut *check,
    )
    .map_err(|e| ToolError::Failed(e.to_string()))?;
    drop(check);
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false) && !filled.edits.is_empty();
    let changes: Vec<Value> = filled.changes.iter().map(|c| json!({ "path": c.path, "before": c.before, "after": c.after })).collect();
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if filled.model.is_empty() { config.model.as_str() } else { filled.model.as_str() },
        "asked": filled.asked,
        "more": filled.more,
        "refused": filled.refused,
        "attempts": filled.attempts,
        "checked_against_grammar": grammar,
        "changes": changes,
        "applied": apply,
    });
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(filled.sent);
    }
    if apply {
        match source.id {
            Some(id) => {
                let index = index_of(a, id)?;
                let changed = a.session.document_mut(index).is_some_and(|doc| doc.editor_mut().apply_edits(&filled.edits));
                if !changed {
                    return Err(ToolError::Failed("the text could not be changed".to_owned()));
                }
            }
            None => out["text"] = json!(apply_edits(&source.text, &filled.edits)),
        }
    }
    json_result(out)
}

fn ai_transform(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let source = source(a, args)?;
    let input = transform::Input::of(source.language, &source.text).map_err(ToolError::Failed)?;
    let Some(wish) = text_arg(args, "wish").map(str::trim).filter(|w| !w.is_empty()) else {
        return Err(ToolError::InvalidArgs("wish says what should come out".into()));
    };
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let made = transform::propose(&input, wish, &mut |prompt| xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {}))
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if made.model.is_empty() { config.model.as_str() } else { made.model.as_str() },
        "program": made.program,
        "why": made.why,
        "attempts": made.attempts,
    });
    match &made.output {
        Ok(output) => out["output"] = json!(output),
        Err(why) => out["error"] = json!(why),
    }
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(made.sent);
    }
    json_result(out)
}

fn ai_check_invoice(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let (xml, pdf) = crate::einvoice::xml_and_pdf(a, args, "ai_check_invoice")?;
    let invoice = crate::einvoice::invoice_of(&xml)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let (check, pages) = invoice_check::check_pdf_with_text(&xml, &invoice, pdf.clone(), cancel.clone())
        .map_err(|why| ToolError::Failed(format!("reading the PDF failed: {why}")))?;
    let pictures = opinion::pictures(&pdf, &pages, &cancel);
    let answer_in = explain::language_name(text_arg(args, "answer_in").unwrap_or("en"));
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let found = opinion::second_opinion(&check, &pages, &pictures, answer_in, &mut |prompt| {
        xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {})
    })
    .map_err(|e| ToolError::Failed(e.to_string()))?;
    let observations: Vec<Value> = found
        .observations
        .iter()
        .map(|o| {
            let on_page = match o.quoted {
                opinion::Quote::On(_) => Some(true),
                opinion::Quote::Missing => Some(false),
                opinion::Quote::Unchecked | opinion::Quote::None => None,
            };
            json!({ "topic": o.topic, "note": o.note, "quote": o.quote, "on_page": on_page, "page": o.page.map(|p| p + 1), "serious": o.serious })
        })
        .collect();
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if found.model.is_empty() { config.model.as_str() } else { found.model.as_str() },
        "summary": found.summary,
        "observations": observations,
        "left_out": found.left_out,
        "pictures_sent": pictures.iter().map(|(p, _)| p + 1).collect::<Vec<_>>(),
    });
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(found.sent);
    }
    json_result(out)
}

fn ai_read_invoice(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let Some(path) = text_arg(args, "pdf") else { return Err(ToolError::InvalidArgs("pdf is the path of the invoice to read".into())) };
    let output = text_arg(args, "output");
    let overwrite = crate::einvoice::overwrite_arg(args)?;
    let profile = text_arg(args, "profile");
    let pdf = Arc::new(crate::einvoice::read_side_file_any(a, path)?);
    let cancel = Arc::new(AtomicBool::new(false));
    let (pages, pictures) = read_invoice::pages(&pdf, &cancel).map_err(|why| ToolError::Failed(format!("reading the PDF failed: {why}")))?;
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let found =
        read_invoice::read_invoice(&pages, &pictures, &mut |prompt| xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {}))
            .map_err(|e| ToolError::Failed(e.to_string()))?;
    let mut draft = xmlcraft_engine::einvoice_draft::draft_from_json(&found.terms)
        .map_err(|why| ToolError::Failed(format!("the model's answer is not complete: {why}. It read: {}", found.terms)))?;
    if profile == Some("xrechnung") {
        draft.profile = xmlcraft_einvoice::write::Profile::XRechnung;
    }
    let made = read_invoice::against_pages(&draft, &pages).map_err(ToolError::Failed)?;
    let values: Vec<Value> = made
        .check
        .rows
        .iter()
        .map(|r| {
            json!({ "label": r.label, "path": r.path, "value": r.value, "status": r.status.name(), "on_page": r.page_value, "page": r.place.map(|p| p.page + 1) })
        })
        .collect();
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if found.model.is_empty() { config.model.as_str() } else { found.model.as_str() },
        "invoice": found.terms,
        "unsure": found.unsure,
        "totals": crate::einvoice::draft_totals_json(&made.totals),
        "values": values,
        "pictures_sent": pictures.iter().map(|(p, _)| p + 1).collect::<Vec<_>>(),
    });
    if let Some(output) = output {
        let written = crate::einvoice::write_invoice(a, &made.xml, output, overwrite)?;
        if let (Some(out), Some(written)) = (out.as_object_mut(), written.as_object()) {
            out.extend(written.clone());
        }
    }
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(found.sent);
    }
    json_result(out)
}

fn ai_query(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let source = source(a, args)?;
    if !source.language.is_xml() {
        return Err(ToolError::Failed("ai_query reads XML documents".to_owned()));
    }
    let Some(wish) = text_arg(args, "wish").map(str::trim).filter(|w| !w.is_empty()) else {
        return Err(ToolError::InvalidArgs("wish says what is looked for".into()));
    };
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let found = query::propose(&source.text, wish, &mut |prompt| xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {}))
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if found.model.is_empty() { config.model.as_str() } else { found.model.as_str() },
        "expression": found.expression,
        "why": found.why,
        "attempts": found.attempts,
    });
    match &found.found {
        Ok(count) => {
            out["count"] = json!(count);
            out["first"] = json!(found.first);
        }
        Err(why) => out["error"] = json!(why),
    }
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(found.sent);
    }
    json_result(out)
}

fn ai_explain(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let source = source(a, args)?;
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = crate::validate::schema_resolver(a);
    let buffer = Buffer::from_text(&source.text);
    let line = args.get("line").and_then(Value::as_u64);
    let checked = fix::check(&resolver, source.language, &source.text, &location, true);
    let on_line = |d: &&Diagnostic| line.is_none_or(|l| u64::try_from(buffer.position(d.span.start.min(buffer.len())).line).ok() == l.checked_sub(1));
    // An error before a warning, then the order they are listed in.
    let problem = checked.all().filter(on_line).min_by_key(|d| d.severity() != Severity::Error).cloned();
    let Some(problem) = problem else {
        return json_result(json!({ "message": "nothing is found wrong there, so nobody was asked" }));
    };
    let answer_in = explain::language_name(text_arg(args, "answer_in").unwrap_or("en"));
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let found = explain::explain(source.language, &source.text, &problem, answer_in, &mut |prompt| {
        xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {})
    })
    .map_err(|e| ToolError::Failed(e.to_string()))?;
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if found.model.is_empty() { config.model.as_str() } else { found.model.as_str() },
        "line": buffer.position(problem.span.start.min(buffer.len())).line + 1,
        "problem": problem.message(),
        "explanation": found.text,
    });
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(found.sent);
    }
    json_result(out)
}

fn ai_fix(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let config = config(access(a)?, args)?;
    let source = source(a, args)?;
    let location = source.path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let resolver = crate::validate::schema_resolver(a);
    let buffer = Buffer::from_text(&source.text);
    let line = args.get("line").and_then(Value::as_u64);
    let checked = fix::check(&resolver, source.language, &source.text, &location, true);
    let on_line = |d: &&Diagnostic| line.is_none_or(|l| u64::try_from(buffer.position(d.span.start.min(buffer.len())).line).ok() == l.checked_sub(1));
    let asked: Vec<Diagnostic> = checked.all().filter(on_line).take(fix::MAX_PROBLEMS_ASKED).cloned().collect();
    if asked.is_empty() {
        return json_result(json!({ "asked": 0, "message": "nothing is found wrong there, so nobody was asked" }));
    }
    let task = fix::Task { language: source.language, text: &source.text, location: &location, invoice_rules: true, asked: &asked };
    let access = access(a)?;
    let stop = AtomicBool::new(false);
    let found = fix::fix(&resolver, &task, &mut |prompt| xmlcraft_ai::complete(&*access.transport, &config, prompt, &stop, &mut |_| {}))
        .map_err(|e| ToolError::Failed(e.to_string()))?;
    let changes: Vec<Value> = found
        .proposal
        .changes
        .iter()
        .map(|c| json!({ "line": c.line, "replaces": source.text.get(c.edit.range.clone()), "with": c.edit.text, "why": c.why }))
        .collect();
    let after = Buffer::from_text(&found.text);
    // Changes that drop the document's own schema are never applied unasked: nothing has verified them.
    let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false) && !found.proposal.changes.is_empty() && !found.outcome.grammar_changed;
    let mut out = json!({
        "provider": config.provider.id(),
        "model": if found.model.is_empty() { config.model.as_str() } else { found.model.as_str() },
        "asked": asked.len(),
        "fixed": found.outcome.fixed,
        "still_there": found.outcome.left,
        "grammar_changed": found.outcome.grammar_changed,
        "added": listed(&after, &found.outcome.added),
        "newly_checked": listed(&after, &found.outcome.revealed),
        "changes": changes,
        "left_out": found.proposal.left_out,
        "attempts": found.attempts,
        "applied": apply,
    });
    if args.get("show_sent").and_then(Value::as_bool).unwrap_or(false) {
        out["sent"] = json!(found.sent);
    }
    if apply {
        match source.id {
            Some(id) => {
                let index = index_of(a, id)?;
                let changed = a.session.document_mut(index).is_some_and(|doc| doc.editor_mut().apply_edits(&found.proposal.edits(|_| true)));
                if !changed {
                    return Err(ToolError::Failed("the text could not be changed".to_owned()));
                }
            }
            None => out["text"] = json!(found.text),
        }
    }
    json_result(out)
}
