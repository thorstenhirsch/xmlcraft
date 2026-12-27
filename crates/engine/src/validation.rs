//! What is known about a document against its DTD or its XML Schema: whether it is valid, and the problems if it is not.
//!
//! A document with a DOCTYPE is checked against the grammar of its DTD. One with none that names a schema (`xsi:schemaLocation` or
//! `xsi:noNamespaceSchemaLocation` on its root element) is checked against that XML Schema, which is loaded, with the documents it
//! includes and imports, through a [`SchemaLoader`]. [`validate`] is pure and total, given a way to read the external parts of the DTD
//! and the schema documents. [`Validator`] runs it on a worker thread so that
//! asking for it (F8) never makes the window wait: a request replaces any older one for the same document, a panic becomes a failed
//! result, and a result says which version of the text it is about.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use xmlcraft_dtd::{ResolvingSubsetLoader, SubsetLoader};
use xmlcraft_resolve::{Buffers, Consulted, Lookup, Resolver, normalized};
use xmlcraft_syntax::{Code, Diagnostic, Severity, SyntaxKind, SyntaxNode, parse};
use xmlcraft_text::Buffer;
use xmlcraft_validate::{SchemaOutcome, check_against_schema_with, schema_hints};
use xmlcraft_xsd::{ResolvingLoader, SchemaLoader, XsdVersion, assemble, load_with};

use crate::analysis::{MAX_ANALYSED_BYTES, Skipped};
use crate::language::Language;
pub use crate::rule_places::DeclarationPlace;
use crate::rule_places::Recording;
use crate::stream_validation::{BufferPieces, LargeRequest, StrPieces, validate_large};
use crate::worker::Worker;

/// The most problems kept.
pub const MAX_PROBLEMS: usize = 10_000;

/// One thing found wrong, or worth saying, about a document and its DTD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidityProblem {
    /// What, and where: a byte range of the document, or of the external text named by `file`.
    pub diagnostic: Diagnostic,
    /// The external text of the DTD, or the schema document, the problem is in (where it was read from); none when it is in the document.
    pub file: Option<String>,
    /// Where the rule that was broken is declared; none when that is not known, or the problem comes from no declaration.
    pub declaration: Option<DeclarationPlace>,
}

/// How the validation of a document came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Well-formed, and no validity error (there may be notes).
    Valid,
    /// Well-formed, and at least one validity error.
    Invalid,
    /// Not well-formed: it is not validated (the analysis lists what is wrong).
    NotWellFormed,
    /// Not validated, and why.
    Skipped(Skipped),
}

/// The result of validating one version of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Validation {
    /// The version of the text this is about (`Editor::version`).
    pub version: u64,
    pub verdict: Verdict,
    /// The validity problems, and the notes about the DTD (a part of it that could not be read), document first, in order of position.
    pub problems: Vec<ValidityProblem>,
    /// There were more than are listed (at most [`MAX_PROBLEMS`]).
    pub truncated: bool,
    /// How many problems were found, listed or not.
    pub found: usize,
    /// For an electronic invoice validated with its rules ([`with_invoice_rules`]: F8 on an invoice), the whole report of the e-invoice
    /// pipeline: the stages, the findings, the checks that were not evaluated. The app hands it to the E-Rechnung tool.
    pub invoice: Option<Box<xmlcraft_einvoice::validate::Report>>,
    /// The files that were read, or looked for, to validate ([`Validator`] fills it in; empty from the functions, whose caller reads).
    pub consulted: Vec<Consulted>,
}

impl Validation {
    pub fn error_count(&self) -> usize {
        self.problems.iter().filter(|p| p.diagnostic.severity() == Severity::Error).count()
    }

    pub fn warning_count(&self) -> usize {
        self.problems.iter().filter(|p| p.diagnostic.severity() == Severity::Warning).count()
    }

    pub fn is_valid(&self) -> bool {
        self.verdict == Verdict::Valid
    }

    /// The problems that are in the document itself, in order of position.
    pub fn in_document(&self) -> impl Iterator<Item = &Diagnostic> {
        self.problems.iter().filter(|p| p.file.is_none()).map(|p| &p.diagnostic)
    }

    pub(crate) fn skipped(version: u64, why: Skipped) -> Self {
        Self { version, verdict: Verdict::Skipped(why), problems: Vec::new(), truncated: false, found: 0, invoice: None, consulted: Vec::new() }
    }
}

/// How a document is validated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ValidationOptions {
    /// The version of XML Schema a schema is read by: `None` (the default) is the version the schema asks for, which is 1.0 unless its
    /// `vc:minVersion` is above 1.0; a plain 1.0 schema is never read as 1.1 unless this says so.
    pub xsd_version: Option<XsdVersion>,
}

impl ValidationOptions {
    /// The options with the XSD version written as `auto`, `1.0` or `1.1`; `None` for anything else.
    pub fn with_xsd_version_named(name: &str) -> Option<Self> {
        let xsd_version = match name.trim() {
            "auto" => None,
            other => Some(XsdVersion::from_name(other)?),
        };
        Some(Self { xsd_version })
    }
}

/// Give every XML Schema this process assembles the XPath engine of `xmlcraft-query` for the expressions of XSD 1.1 (assertions, type
/// alternatives; [`xmlcraft_query::SchemaXPath`], with its default limits). Called by the validation entry points here; a tool that
/// assembles schemas itself calls it once at start. (The schema layer is below the engine's, so the engine is installed from above.)
pub fn install_schema_xpath() {
    // `false` when it is installed already, which is the same.
    let _ = xmlcraft_xsd::xdm::install_default_host(std::sync::Arc::new(xmlcraft_query::SchemaXPath::default()));
}

/// Validate `text` (version `version` of a document at `location`, which relative identifiers in its DOCTYPE, or the locations of its
/// schemas, are taken from; empty when it has none). `loader` reads the external parts of the DTD, `schemas` the schema documents.
/// A text longer than [`MAX_ANALYSED_BYTES`] is validated as it is read, with no syntax tree of it (see [`crate::stream_validation`]).
pub fn validate(text: &str, version: u64, location: &str, loader: &mut dyn SubsetLoader, schemas: &mut dyn SchemaLoader) -> Validation {
    validate_with(text, version, location, loader, schemas, &ValidationOptions::default())
}

/// [`validate`] with `options`.
pub fn validate_with(
    text: &str,
    version: u64,
    location: &str,
    loader: &mut dyn SubsetLoader,
    schemas: &mut dyn SchemaLoader,
    options: &ValidationOptions,
) -> Validation {
    if text.len() > MAX_ANALYSED_BYTES {
        let request =
            LargeRequest { length: text.len() as u64, version, location, invoice_rules: false, schema: None, list_syntax: false, options: *options };
        return validate_large(&mut StrPieces(text), &request, loader, schemas, &mut |_| true);
    }
    install_schema_xpath();
    let parsed = parse(text);
    let root = parsed.syntax();
    // A DOCTYPE is the document's own say; a schema is looked for only when there is none.
    let has_doctype = root.children().any(|c| c.kind() == SyntaxKind::Doctype);
    if !has_doctype && !schema_hints(&root).is_empty() {
        return validate_with_schema(&root, parsed.diagnostics(), version, location, None, schemas, options);
    }
    // A document that names no grammar but is an electronic invoice of a syntax whose schema ships with XmlCraft is checked against that.
    if !has_doctype && let Some(schema) = implicit_schema(text) {
        return validate_with_schema(&root, parsed.diagnostics(), version, location, Some(&schema), schemas, options);
    }
    let mut loader = Recording::new(loader);
    let found = xmlcraft_validate::check(&root, text, parsed.diagnostics(), location, &mut loader);
    let well_formed = found.well_formedness.iter().all(|p| p.diagnostic.severity() != Severity::Error);
    if !well_formed {
        return Validation {
            version,
            verdict: Verdict::NotWellFormed,
            problems: Vec::new(),
            truncated: false,
            found: 0,
            invoice: None,
            consulted: Vec::new(),
        };
    }
    let declaration = |found_at: &Option<xmlcraft_validate::Declaration>| match found_at {
        // A declaration of the internal subset is in the document.
        Some(at) if at.document == 0 => Some(DeclarationPlace { file: None, range: at.range.clone(), text: None }),
        _ => loader.place(found_at, &found.sources),
    };
    let declarations = found.declarations.iter().map(declaration).chain(std::iter::repeat(None));
    let problems: Vec<ValidityProblem> = found
        .validity
        .iter()
        // What is not an error in the well-formedness list (a part of the DTD that was not read) is worth saying.
        .chain(found.well_formedness.iter())
        .zip(declarations)
        .map(|(p, declaration)| ValidityProblem {
            diagnostic: p.diagnostic.clone(),
            file: (p.source != 0).then(|| found.sources.get(p.source).cloned()).flatten(),
            declaration,
        })
        .collect();
    finish(version, problems)
}

/// Check `text`, a DTD file on its own (`.dtd`, `.mod`, `.ent`) at `location`: it is read as an external subset, with the external
/// parameter entities it references (its other modules) read through `loader`, and its declarations are put together as a grammar. What
/// is found in those other texts, the validity constraints the declarations break (an element declared twice, say) and what could not
/// be read are listed; the file's own syntax errors are the analysis's ([`crate::analysis::analyze_as`] with
/// [`Language::Dtd`]): with one, the verdict is [`Verdict::NotWellFormed`] and nothing is listed, as for a document.
pub fn check_dtd_file(text: &str, version: u64, location: &str, loader: &mut dyn SubsetLoader) -> Validation {
    if text.len() > MAX_ANALYSED_BYTES {
        return Validation::skipped(version, Skipped::TooLarge);
    }
    const FILE: usize = 1;
    let parsed = xmlcraft_dtd::parse_dtd_file(text, location, loader);
    let compiled = xmlcraft_dtd::compile(&parsed.dtd, None);
    let in_the_file = |p: &xmlcraft_dtd::DtdDiagnostic| {
        p.source == FILE && !p.diagnostic.code.is_validity() && !crate::dtd_analysis::is_about_what_was_not_read(p.diagnostic.code)
    };
    if parsed.diagnostics.iter().any(|p| in_the_file(p) && p.diagnostic.severity() == Severity::Error) {
        return Validation {
            version,
            verdict: Verdict::NotWellFormed,
            problems: Vec::new(),
            truncated: false,
            found: 0,
            invoice: None,
            consulted: Vec::new(),
        };
    }
    let problems = parsed
        .diagnostics
        .iter()
        .chain(compiled.diagnostics.iter())
        .filter(|p| !in_the_file(p))
        .map(|p| {
            let file = (p.source != FILE).then(|| parsed.sources.get(p.source).cloned()).flatten();
            let mut diagnostic = p.diagnostic.clone();
            if file.is_none() {
                let start = diagnostic.span.start.min(text.len());
                diagnostic.span = start..diagnostic.span.end.clamp(start, text.len());
            }
            ValidityProblem { diagnostic, file, declaration: None }
        })
        .collect();
    finish(version, problems)
}

/// Check that `text`, an XML Schema document, is itself a valid schema: that it is well-formed, that every document it includes or imports
/// can be read, and that its components assemble (a type it names exists, a group it refers to is defined, and so on). `schemas` reads
/// the other documents of the schema. Problems in the document itself have no [`ValidityProblem::file`]; those in another document name
/// the location it was read from.
pub fn check_schema(text: &str, version: u64, location: &str, schemas: &mut dyn SchemaLoader) -> Validation {
    check_schema_with(text, version, location, schemas, &ValidationOptions::default())
}

/// [`check_schema`] with `options` (the version of XML Schema the schema is read by).
pub fn check_schema_with(text: &str, version: u64, location: &str, schemas: &mut dyn SchemaLoader, options: &ValidationOptions) -> Validation {
    if text.len() > MAX_ANALYSED_BYTES {
        return Validation::skipped(version, Skipped::TooLarge);
    }
    install_schema_xpath();
    let parsed = parse(text);
    if parsed.diagnostics().iter().any(|d| d.severity() == Severity::Error) {
        // What is wrong with the syntax is the answer: a schema that is not well-formed is not assembled, but the reasons are kept.
        let problems: Vec<ValidityProblem> =
            parsed.diagnostics().iter().map(|d| ValidityProblem { diagnostic: d.clone(), file: None, declaration: None }).collect();
        let found = problems.len();
        return Validation {
            version,
            verdict: Verdict::NotWellFormed,
            problems: problems.into_iter().take(MAX_PROBLEMS).collect(),
            truncated: found > MAX_PROBLEMS,
            found,
            invoice: None,
            consulted: Vec::new(),
        };
    }
    let documents = load_with(text, location, schemas, options.xsd_version);
    let assembly = assemble(&documents);
    let problems = documents
        .diagnostics
        .iter()
        .chain(assembly.diagnostics.iter())
        .map(|found| ValidityProblem {
            diagnostic: found.diagnostic.clone(),
            file: (found.source != 0).then(|| documents.list.get(found.source).map(|d| d.location.clone())).flatten(),
            declaration: None,
        })
        .collect();
    finish(version, problems)
}

/// [`check_schema`], with a panic turned into a failed result (the last-resort guard: a bug must not take the app down).
pub fn check_schema_guarded(text: &str, version: u64, location: &str, schemas: &mut dyn SchemaLoader) -> Validation {
    crate::guard(|| check_schema(text, version, location, schemas)).unwrap_or_else(|message| {
        log::error!("schema check failed: {message}");
        Validation::skipped(version, Skipped::Failed)
    })
}

/// The bundled schema (as a `bundled:/` URI) of an electronic invoice that names none, if XmlCraft ships it.
pub fn implicit_schema(text: &str) -> Option<String> {
    // (Only UBL and CII documents have a schema of their own to find; looking costs a second reading of the text, so the others are not
    // read.)
    if !text.contains("urn:oasis:names:specification:ubl:schema:xsd:")
        && !text.contains("urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100")
    {
        return None;
    }
    let detection = xmlcraft_einvoice::detect(text)?;
    xmlcraft_einvoice::bundled_schema(&detection).map(|path| format!("bundled:/{path}"))
}

/// The check against the XML Schema the document names (or, where `explicit` is a location, that one).
fn validate_with_schema(
    root: &SyntaxNode,
    syntax: &[Diagnostic],
    version: u64,
    location: &str,
    explicit: Option<&str>,
    schemas: &mut dyn SchemaLoader,
    options: &ValidationOptions,
) -> Validation {
    let mut schemas = Recording::new(schemas);
    let found = check_against_schema_with(root, syntax, location, explicit, &mut schemas, options.xsd_version);
    match &found.outcome {
        SchemaOutcome::NotWellFormed => Validation {
            version,
            verdict: Verdict::NotWellFormed,
            problems: Vec::new(),
            truncated: false,
            found: 0,
            invoice: None,
            consulted: Vec::new(),
        },
        SchemaOutcome::NoSchema(why) => {
            // Where the schema is named: the root element's name.
            let span = root_name_span(root);
            let diagnostic = Diagnostic::new(Code::XsdSchemaUnavailable, span, vec![why.clone()]);
            let problem = ValidityProblem { diagnostic, file: None, declaration: None };
            finish(version, vec![problem])
        }
        SchemaOutcome::Validated => {
            let declarations = found.declarations.iter().map(|d| schemas.place(d, &found.sources)).chain(std::iter::repeat(None));
            let own = found.validity.iter().chain(found.well_formedness.iter()).zip(declarations).map(|(d, declaration)| ValidityProblem {
                diagnostic: d.clone(),
                file: None,
                declaration,
            });
            let schema = found.schema_problems.iter().map(|p| ValidityProblem {
                diagnostic: p.diagnostic.clone(),
                file: found.sources.get(p.source).cloned(),
                declaration: None,
            });
            finish(version, own.chain(schema).collect())
        }
    }
}

/// The byte range of the name of the root element (empty at the start when there is none).
fn root_name_span(root: &SyntaxNode) -> std::ops::Range<usize> {
    root.children()
        .find(|c| c.kind() == SyntaxKind::Element)
        .and_then(|e| e.children().find(|c| c.kind() == SyntaxKind::StartTag))
        .and_then(|t| t.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name))
        .map(|t| usize::from(t.text_range().start())..usize::from(t.text_range().end()))
        .unwrap_or(0..0)
}

/// Order the problems (the document's own first, by position; then those in the external texts, by file and position), cap them, and
/// say whether any is an error.
pub(crate) fn finish(version: u64, mut problems: Vec<ValidityProblem>) -> Validation {
    problems.sort_by(|a, b| {
        (a.file.is_some(), &a.file, a.diagnostic.span.start, a.diagnostic.span.end).cmp(&(
            b.file.is_some(),
            &b.file,
            b.diagnostic.span.start,
            b.diagnostic.span.end,
        ))
    });
    let found = problems.len();
    // (Before the list is cut: an error past the most that are listed makes the document invalid all the same.)
    let invalid = problems.iter().any(|p| p.diagnostic.severity() == Severity::Error);
    problems.truncate(MAX_PROBLEMS);
    Validation {
        version,
        verdict: if invalid { Verdict::Invalid } else { Verdict::Valid },
        problems,
        truncated: found > MAX_PROBLEMS,
        found,
        invoice: None,
        consulted: Vec::new(),
    }
}

/// The validation of an electronic invoice with the rules of its standard, added to what the grammar found: the whole report of the
/// e-invoice pipeline (`xmlcraft_einvoice::validate`: the XML Schema, EN 16931, the CIUS it claims) in [`Validation::invoice`], and its
/// rule findings among the problems ([`invoice_problems`]). A text that is no invoice is left as it is. What F8 runs on an invoice (and
/// the E-Rechnung tool, which runs F8): the rules of a long invoice take seconds, so validating while typing does not.
pub fn with_invoice_rules(mut validation: Validation, text: &str, location: &str) -> Validation {
    // (A large document is not read whole again: its validation says that the rules are not run.)
    if text.len() > MAX_ANALYSED_BYTES || crate::einvoice::detect_einvoice(text).is_none() {
        return validation;
    }
    let report = match crate::einvoice::einvoice_validate(text, location, None, xmlcraft_einvoice::validate::MAX_FINDINGS) {
        Ok(report) => report,
        Err(message) => {
            log::error!("the e-invoice rules failed: {message}");
            return validation;
        }
    };
    // (A document that is not well-formed has its syntax problems listed by the analysis; the report says why nothing else ran.)
    if matches!(validation.verdict, Verdict::Valid | Verdict::Invalid) {
        let truncated = validation.truncated;
        // (The rules are the grammar an invoice has: "it names no DTD" is not a finding for one, a FatturaPA invoice say.)
        let mut all: Vec<ValidityProblem> =
            std::mem::take(&mut validation.problems).into_iter().filter(|p| p.diagnostic.code != Code::VcNoDtd).collect();
        all.extend(invoice_problems(&report));
        validation = finish(validation.version, all);
        validation.truncated |= truncated;
    }
    validation.invoice = Some(Box::new(report));
    validation
}

/// The rule findings of an e-invoice report as problems: `BR-CO-15: …` at the node the rule is about, as serious as the rule's flag
/// says, with the rule set they come from (`EN 16931`, `XRechnung`) as the third argument. The findings of the other stages are not:
/// the analysis lists the syntax, the grammar's validation the XML Schema. Checks that were not evaluated are no problems.
pub fn invoice_problems(report: &xmlcraft_einvoice::validate::Report) -> Vec<ValidityProblem> {
    use xmlcraft_einvoice::validate::{Severity as RuleSeverity, Stage};
    let cius = match report.detection.as_ref().map(|d| d.standard) {
        Some(xmlcraft_einvoice::Standard::XRechnung | xmlcraft_einvoice::Standard::XRechnungExtension) => "XRechnung",
        Some(xmlcraft_einvoice::Standard::PeppolBis) => "Peppol BIS",
        _ => "CIUS",
    };
    report
        .findings
        .iter()
        .filter_map(|f| {
            let source = match f.stage {
                Stage::En16931 => "EN 16931",
                Stage::Cius => cius,
                _ => return None,
            };
            let code = match f.severity {
                RuleSeverity::Fatal => Code::EinvoiceRuleFatal,
                RuleSeverity::Warning => Code::EinvoiceRuleWarning,
                RuleSeverity::Information => Code::EinvoiceRuleInfo,
            };
            let rule = f.rule.clone().unwrap_or_else(|| "rule".to_owned());
            let message = plain_message(&rule, &f.message);
            let diagnostic = Diagnostic::new(code, f.span.clone(), vec![rule, message, source.to_owned()]);
            Some(ValidityProblem { diagnostic, file: None, declaration: None })
        })
        .collect()
}

/// A rule's message without the `[BR-CO-15]-` the rule sets begin it with (the problem says the rule first).
pub fn plain_message(rule: &str, message: &str) -> String {
    let trimmed = message.trim();
    let rest = trimmed.strip_prefix('[').and_then(|r| r.strip_prefix(rule)).and_then(|r| r.strip_prefix(']'));
    match rest {
        Some(rest) => rest.trim_start_matches(|c: char| c == '-' || c == ':' || c.is_whitespace()).to_owned(),
        None => trimmed.to_owned(),
    }
}

/// [`validate`], with a panic turned into a failed result (the last-resort guard: a bug must not take the app down).
pub fn validate_guarded(text: &str, version: u64, location: &str, loader: &mut dyn SubsetLoader, schemas: &mut dyn SchemaLoader) -> Validation {
    crate::guard(|| validate(text, version, location, loader, schemas)).unwrap_or_else(|message| {
        log::error!("validation failed: {message}");
        Validation::skipped(version, Skipped::Failed)
    })
}

/// Makes the resolver the external parts of the DTD and the schema documents of one validation are found with. It is given the documents
/// that are open, so that a DTD or a schema being edited is validated against as it is, not as it was saved.
pub type ResolverFactory = Arc<dyn Fn(Arc<dyn Buffers>) -> Resolver + Send + Sync>;

/// The documents that are open, by their paths (as they were when a validation was asked for).
pub struct OpenDocuments(Vec<(String, Buffer)>);

impl OpenDocuments {
    /// The documents `open` are open, by their paths.
    pub fn new(open: Vec<(String, Buffer)>) -> Self {
        Self(open)
    }
}

impl Buffers for OpenDocuments {
    fn text(&self, location: &str) -> Option<Arc<str>> {
        // The spellings of one place differ (the verbatim `\\?\C:\…` a Windows path has when the system gave it, `C:/…` when it was joined).
        let wanted = normalized(location);
        self.0.iter().find(|(l, _)| normalized(l) == wanted).map(|(_, buffer)| Arc::from(buffer.text().as_str()))
    }
}

struct Request {
    version: u64,
    text: Buffer,
    location: String,
    open: Vec<(String, Buffer)>,
    language: Language,
    /// Check the text as an XML Schema document itself, rather than as an XML document against a grammar.
    self_check: bool,
    /// An electronic invoice is checked with the rules of its standard too ([`with_invoice_rules`]).
    invoice_rules: bool,
}

/// How far the validation of a large document has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The bytes of the text that have been read.
    pub done: u64,
    /// The bytes of the text.
    pub total: u64,
}

impl Progress {
    /// How much is done, from 0 to 100.
    pub fn percent(self) -> u64 {
        self.done.saturating_mul(100).checked_div(self.total).unwrap_or(0).min(100)
    }
}

/// What a running validation of a large document shares with whoever asked for it.
struct Control {
    done: AtomicU64,
    total: u64,
    cancel: AtomicBool,
}

type Running = Mutex<HashMap<u64, Arc<Control>>>;

fn lock(running: &Running) -> MutexGuard<'_, HashMap<u64, Arc<Control>>> {
    running.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs [`validate`] on a worker thread. `submit` returns at once; `poll` collects what has finished. A document longer than
/// [`MAX_ANALYSED_BYTES`] is validated on a thread of its own, so that the others do not wait for it, and says how far it has come
/// ([`Validator::progress`]); it can be stopped ([`Validator::cancel`]).
pub struct Validator {
    worker: Worker<Request, Validation>,
    large: Worker<(Request, Arc<Control>), (Validation, Arc<Control>)>,
    /// The validations of large documents that are asked for and not collected, by document.
    running: Running,
}

impl Drop for Validator {
    fn drop(&mut self) {
        for control in lock(&self.running).values() {
            control.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Validator {
    /// A validator whose requests find the external parts of DTDs and the schema documents with the resolvers `resolvers` makes.
    pub fn new(resolvers: ResolverFactory) -> Self {
        let for_large = resolvers.clone();
        Self {
            worker: Worker::new("validation", move |request| run(&resolvers, request)),
            large: Worker::new("validation-large", move |(request, control)| run_large(&for_large, request, control)),
            running: Running::default(),
        }
    }

    /// A validator with no thread: `submit` validates in the caller's thread (what the web does, and handy for tests).
    pub fn inline(resolvers: ResolverFactory) -> Self {
        let for_large = resolvers.clone();
        Self {
            worker: Worker::inline(move |request| run(&resolvers, request)),
            large: Worker::inline(move |(request, control)| run_large(&for_large, request, control)),
            running: Running::default(),
        }
    }

    /// Called whenever a result is ready (the app asks for a repaint).
    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        let notify = Arc::new(notify);
        let large = notify.clone();
        self.worker.on_done(move || notify());
        self.large.on_done(move || large());
    }

    /// Whatever is asked for a document takes the place of a validation of a large one that is running for it.
    fn send(&self, document: u64, request: Request) {
        self.cancel_and_forget(document);
        if request.language != Language::Xml || request.self_check || request.text.len() <= MAX_ANALYSED_BYTES {
            self.worker.submit(document, request);
            return;
        }
        let control = Arc::new(Control { done: AtomicU64::new(0), total: request.text.len() as u64, cancel: AtomicBool::new(false) });
        lock(&self.running).insert(document, control.clone());
        self.large.submit(document, (request, control));
    }

    fn cancel_and_forget(&self, document: u64) {
        if let Some(old) = lock(&self.running).remove(&document) {
            old.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// How far the validation of the large document with this id has come; none when none is running.
    pub fn progress(&self, document: u64) -> Option<Progress> {
        lock(&self.running).get(&document).map(|c| Progress { done: c.done.load(Ordering::Relaxed), total: c.total })
    }

    /// Ask the validation of the large document with this id to stop: its result is then [`Skipped::Cancelled`]. `false` when none
    /// is running.
    pub fn cancel(&self, document: u64) -> bool {
        let running = lock(&self.running);
        let Some(control) = running.get(&document) else { return false };
        control.cancel.store(true, Ordering::Relaxed);
        true
    }

    /// The document with this id is closed: stop what is running for it, and do not report it.
    pub fn forget(&self, document: u64) {
        self.cancel_and_forget(document);
    }

    /// Ask for `text` (version `version` of the document with this id, saved at `path` if it is) to be validated. `open` are the
    /// documents that are open, by their paths. A request that has not started is replaced by a newer one for the same document.
    pub fn submit(&self, document: u64, version: u64, text: &Buffer, path: Option<&Path>, open: Vec<(String, Buffer)>) {
        self.submit_as(document, version, text, path, open, Language::Xml);
    }

    /// [`Self::submit`] for a document written in `language`: XML is checked against its DTD or XML Schema, JSON and YAML against the JSON
    /// Schema they name (see [`crate::json_validation`]).
    pub fn submit_as(&self, document: u64, version: u64, text: &Buffer, path: Option<&Path>, open: Vec<(String, Buffer)>, language: Language) {
        let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.send(document, Request { version, text: text.clone(), location, open, language, self_check: false, invoice_rules: false });
    }

    /// Ask for `text`, an XML Schema document, to be checked as a schema itself: its components and the documents it includes or imports,
    /// rather than as an XML document against a grammar.
    pub fn submit_schema(&self, document: u64, version: u64, text: &Buffer, path: Option<&Path>, open: Vec<(String, Buffer)>) {
        let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.send(document, Request { version, text: text.clone(), location, open, language: Language::Xml, self_check: true, invoice_rules: false });
    }

    /// [`Self::submit`] for F8 and the E-Rechnung tool: an electronic invoice is checked with the rules of its standard as well
    /// ([`with_invoice_rules`]; seconds for a long invoice, so validating while typing asks with [`Self::submit_as`]). Any other text is
    /// validated as [`Self::submit`] does.
    pub fn submit_with_invoice_rules(&self, document: u64, version: u64, text: &Buffer, path: Option<&Path>, open: Vec<(String, Buffer)>) {
        let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.send(document, Request { version, text: text.clone(), location, open, language: Language::Xml, self_check: false, invoice_rules: true });
    }

    /// The validations that finished since the last call, oldest first.
    pub fn poll(&self) -> Vec<(u64, Validation)> {
        let mut finished = self.worker.poll();
        for (document, (validation, control)) in self.large.poll() {
            let mut running = lock(&self.running);
            // (One that another request has taken the place of is not reported.)
            if running.get(&document).is_some_and(|c| Arc::ptr_eq(c, &control)) {
                running.remove(&document);
                finished.push((document, validation));
            }
        }
        finished
    }
}

fn run(resolvers: &ResolverFactory, mut request: Request) -> Validation {
    let resolver = resolvers(Arc::new(OpenDocuments(std::mem::take(&mut request.open))));
    let mut validation = run_with(&resolver, request);
    // (Whatever was checked: a DTD file's modules are listed like a document's grammar.)
    validation.consulted = resolver.consulted();
    validation
}

fn run_large(resolvers: &ResolverFactory, mut request: Request, control: Arc<Control>) -> (Validation, Arc<Control>) {
    let resolver = resolvers(Arc::new(OpenDocuments(std::mem::take(&mut request.open))));
    let mut subsets = ResolvingSubsetLoader::new(&resolver);
    let mut schemas = ResolvingLoader::new(&resolver);
    let mut pieces = BufferPieces::new(&request.text);
    let large = LargeRequest {
        length: control.total,
        version: request.version,
        location: &request.location,
        invoice_rules: request.invoice_rules,
        schema: None,
        list_syntax: false,
        options: ValidationOptions::default(),
    };
    let mut progress = |done| {
        control.done.store(done, Ordering::Relaxed);
        !control.cancel.load(Ordering::Relaxed)
    };
    let mut validation = crate::guard(|| validate_large(&mut pieces, &large, &mut subsets, &mut schemas, &mut progress)).unwrap_or_else(|message| {
        log::error!("validation failed: {message}");
        Validation::skipped(request.version, Skipped::Failed)
    });
    validation.consulted = resolver.consulted();
    (validation, control)
}

/// Everything validating `text` asks `resolver` for, in the order it is first asked: the grammar the document names, what a schema
/// includes and imports, the external parts of a DTD. (The verdict is of no interest here and is dropped.)
pub fn lookups_of(resolver: &Resolver, text: &Buffer, location: &str, language: Language) -> Vec<Lookup> {
    let request = Request {
        version: 0,
        text: text.clone(),
        location: location.to_owned(),
        open: Vec::new(),
        language,
        self_check: false,
        invoice_rules: false,
    };
    let _ = run_with(resolver, request);
    resolver.lookups()
}

/// Validate `text` as the window does in the background, but in this thread: the grammar it names (a DTD, an XML Schema, RELAX NG,
/// Schematron rules, a JSON Schema), and with `invoice_rules` the rules of an electronic invoice.
pub fn validate_now(resolver: &Resolver, text: &str, location: &str, language: Language, invoice_rules: bool) -> Validation {
    let request = Request {
        version: 0,
        text: Buffer::from_text(text),
        location: location.to_owned(),
        open: Vec::new(),
        language,
        self_check: false,
        invoice_rules,
    };
    run_with(resolver, request)
}

fn run_with(resolver: &Resolver, request: Request) -> Validation {
    if request.language == Language::Dtd {
        let (text, version, location) = (request.text.text(), request.version, request.location);
        let mut subsets = ResolvingSubsetLoader::new(resolver);
        return crate::guard(|| check_dtd_file(&text, version, &location, &mut subsets)).unwrap_or_else(|message| {
            log::error!("checking the DTD failed: {message}");
            Validation::skipped(version, Skipped::Failed)
        });
    }
    if request.language == Language::RelaxNgCompact {
        let (text, version, location) = (request.text.text(), request.version, request.location);
        let checked = || {
            let mut checked = crate::relaxng::check_schema(&text, version, &location, crate::relaxng::Syntax::Compact, resolver).0;
            // (The window lists the syntax problems from its analysis of the same text; they are not listed twice.)
            if checked.verdict == Verdict::NotWellFormed {
                checked.problems.clear();
                checked.truncated = false;
            }
            checked
        };
        return crate::guard(checked).unwrap_or_else(|message| {
            log::error!("checking the RELAX NG schema failed: {message}");
            Validation::skipped(version, Skipped::Failed)
        });
    }
    if request.language != Language::Xml {
        let (text, version, location, language) = (request.text.text(), request.version, request.location, request.language);
        return crate::guard(|| crate::json_validation::validate_data(&text, language, version, &location, resolver)).unwrap_or_else(|message| {
            log::error!("validation failed: {message}");
            Validation::skipped(version, Skipped::Failed)
        });
    }
    let mut subsets = ResolvingSubsetLoader::new(resolver);
    let mut schemas = ResolvingLoader::new(resolver);
    let text = request.text.text();
    if request.self_check {
        let mut checked = check_schema_guarded(&text, request.version, &request.location, &mut schemas);
        if checked.verdict == Verdict::NotWellFormed {
            // (The window lists the syntax problems from its analysis of the same text; they are not listed twice.)
            checked.problems.clear();
            checked.truncated = false;
        }
        return checked;
    }
    let mut validation = validate_guarded(&text, request.version, &request.location, &mut subsets, &mut schemas);
    // Schematron rules the document names add to what the grammar found (a document that is not well-formed or was not read is left).
    if matches!(validation.verdict, Verdict::Valid | Verdict::Invalid) && text.contains("xml-model") {
        let extra = crate::guard(|| crate::schematron::problems(&text, &request.location, resolver)).unwrap_or_else(|message| {
            log::error!("the Schematron check failed: {message}");
            Vec::new()
        });
        if !extra.is_empty() {
            // (The rules are the grammar the document has: "it names none" is no longer true.)
            let mut all: Vec<ValidityProblem> =
                std::mem::take(&mut validation.problems).into_iter().filter(|p| p.diagnostic.code != Code::VcNoDtd).collect();
            all.extend(extra);
            validation = finish(request.version, all);
        }
    }
    // RELAX NG: the schemas the document names, and, for a document that is a schema, whether it is a correct one.
    if matches!(validation.verdict, Verdict::Valid | Verdict::Invalid) && (text.contains("xml-model") || text.contains(xmlcraft_relaxng::NAMESPACE)) {
        let checked = || crate::relaxng::with_problems(validation.clone(), request.version, &text, &request.location, resolver);
        validation = crate::guard(checked).unwrap_or_else(|message| {
            log::error!("the RELAX NG check failed: {message}");
            validation
        });
    }
    // An XBRL instance or Inline XBRL document is checked for what the specification says of the instance itself (its taxonomy is its
    // grammar, and is not read here, so "it names no DOCTYPE" is not a finding for it).
    if matches!(validation.verdict, Verdict::Valid | Verdict::Invalid) && crate::xbrl::recognised(&text) {
        let extra = crate::guard(|| crate::xbrl::problems(&text, &request.location, resolver)).unwrap_or_else(|message| {
            log::error!("the XBRL check failed: {message}");
            Vec::new()
        });
        let mut all: Vec<ValidityProblem> =
            std::mem::take(&mut validation.problems).into_iter().filter(|p| p.diagnostic.code != Code::VcNoDtd).collect();
        all.extend(extra);
        validation = finish(request.version, all);
    }
    if request.invoice_rules {
        validation = with_invoice_rules(validation, &text, &request.location);
    }
    validation
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use xmlcraft_dtd::{LoadRequest, Loaded, NoLoader};
    use xmlcraft_resolve::{Environment, FileAccess, FixedClock, Policy};
    use xmlcraft_syntax::Code;
    use xmlcraft_xsd::{LoadRequest as SchemaRequest, Loaded as SchemaLoaded};

    use super::*;

    /// No schema document can be found.
    struct NoSchemas;

    impl SchemaLoader for NoSchemas {
        fn load(&mut self, request: &SchemaRequest<'_>) -> Result<SchemaLoaded, String> {
            Err(format!("{}: no such file", request.location.unwrap_or("?")))
        }
    }

    /// Schema documents by the location they are asked for with.
    struct Schemas(HashMap<&'static str, String>);

    impl SchemaLoader for Schemas {
        fn load(&mut self, request: &SchemaRequest<'_>) -> Result<SchemaLoaded, String> {
            let wanted = request.location.unwrap_or_default();
            self.0
                .get(wanted)
                .map(|text| SchemaLoaded { text: text.clone(), location: format!("mem:{wanted}") })
                .ok_or_else(|| format!("{wanted}: no such file"))
        }
    }

    const XS: &str = "http://www.w3.org/2001/XMLSchema";
    const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";

    fn order_schema() -> String {
        format!(
            "<xs:schema xmlns:xs=\"{XS}\"><xs:element name=\"order\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:int\"/></xs:sequence></xs:complexType></xs:element></xs:schema>"
        )
    }

    fn named(body: &str) -> String {
        format!("<order {XSI} xsi:noNamespaceSchemaLocation=\"order.xsd\">{body}</order>")
    }

    struct Files(HashMap<String, String>);

    impl SubsetLoader for Files {
        fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
            self.0
                .get(request.system)
                .map(|text| Loaded { text: text.clone(), location: format!("mem:{}", request.system) })
                .ok_or_else(|| "not there".to_owned())
        }
    }

    fn codes(v: &Validation) -> Vec<Code> {
        v.problems.iter().map(|p| p.diagnostic.code).collect()
    }

    struct NoFiles;

    impl FileAccess for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("{path}: no such file"))
        }
    }

    fn no_resolvers() -> ResolverFactory {
        Arc::new(|buffers| {
            let env = Environment { buffers, files: Arc::new(NoFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, xmlcraft_resolve::Policy { auto_download: false, ..Policy::default() }, &[])
        })
    }

    #[test]
    fn a_document_that_names_a_schema_is_checked_against_it() {
        let mut schemas = Schemas(HashMap::from([("order.xsd", order_schema())]));
        let valid = validate(&named("<id>7</id>"), 1, "", &mut NoLoader, &mut schemas);
        assert_eq!((valid.verdict, valid.problems.len()), (Verdict::Valid, 0), "{:?}", codes(&valid));
        let text = named("<id>seven</id>");
        let invalid = validate(&text, 2, "", &mut NoLoader, &mut schemas);
        assert_eq!(invalid.verdict, Verdict::Invalid);
        assert_eq!(codes(&invalid), [Code::CvcInvalidValue]);
        assert_eq!((invalid.error_count(), invalid.in_document().count()), (1, 1));
        // The problem is at the element it is about.
        let at = invalid.problems[0].diagnostic.span.clone();
        assert_eq!(text.get(at), Some("id"));
    }

    #[test]
    fn the_xsd_version_of_the_options_is_the_one_a_schema_is_read_by() {
        let asserted = order_schema().replace("</xs:sequence>", "</xs:sequence><xs:assert test=\"id gt 0\"/>");
        let mut schemas = Schemas(HashMap::from([("order.xsd", asserted)]));
        let doc = named("<id>1</id>");
        let with = |name: &str, schemas: &mut Schemas| {
            let options = ValidationOptions::with_xsd_version_named(name).expect("a version");
            validate_with(&doc, 1, "mem:doc.xml", &mut NoLoader, schemas, &options)
        };
        // `auto` reads this plain schema as 1.0, where `xs:assert` is a mistake of the schema.
        let auto = with("auto", &mut schemas);
        assert_eq!((auto.verdict, codes(&auto)), (Verdict::Invalid, vec![Code::XsdUnexpectedElement]));
        assert_eq!(codes(&with("1.0", &mut schemas)), codes(&auto));
        // As 1.1 the assertion is checked by the engine's XPath engine, on the typed values (`id` is an xs:int).
        let v11 = with("1.1", &mut schemas);
        assert_eq!((v11.verdict, codes(&v11)), (Verdict::Valid, vec![]));
        let zero = named("<id>0</id>");
        let options = ValidationOptions::with_xsd_version_named("1.1").expect("a version");
        let v = validate_with(&zero, 1, "mem:doc.xml", &mut NoLoader, &mut schemas, &options);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Invalid, vec![Code::CvcAssertion]));
        assert_eq!(ValidationOptions::with_xsd_version_named("1.2"), None);
        assert_eq!(ValidationOptions::default().xsd_version, None);
    }

    #[test]
    fn xsd_1_1_expressions_are_evaluated_end_to_end_and_a_runaway_one_is_not_checked() {
        let schema = format!(
            r#"<xs:schema xmlns:xs="{XS}" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning" vc:minVersion="1.1">
                 <xs:element name="order"><xs:complexType><xs:sequence><xs:element ref="item" maxOccurs="unbounded"/></xs:sequence>
                   <xs:assert test="sum(item[@kind = 'n']) le 10"/></xs:complexType></xs:element>
                 <xs:element name="item">
                   <xs:alternative test="@kind = 'n'" type="small"/>
                   <xs:alternative test="@kind = 'loop'" type="runaway"/>
                 </xs:element>
                 <xs:complexType name="small"><xs:simpleContent><xs:extension base="xs:int"><xs:attribute name="kind"/></xs:extension></xs:simpleContent></xs:complexType>
                 <xs:complexType name="runaway"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="kind"/>
                   <xs:assert test="count(for $i in 1 to 100000, $j in 1 to 100000 return $i) gt 0"/></xs:extension></xs:simpleContent></xs:complexType>
               </xs:schema>"#
        );
        let mut schemas = Schemas(HashMap::from([("order.xsd", schema)]));
        let check = |body: &str, schemas: &mut Schemas| validate(&named(body), 1, "", &mut NoLoader, schemas);
        let v = check(r#"<item kind="n">4</item><item>text</item><item kind="n">5</item>"#, &mut schemas);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Valid, vec![]));
        // The alternative made the item an xs:int, and the sum of the typed values is too large.
        let v = check(r#"<item kind="n">4</item><item kind="n">7</item>"#, &mut schemas);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Invalid, vec![Code::CvcAssertion]));
        let v = check(r#"<item kind="n">four</item>"#, &mut schemas);
        assert_eq!(v.verdict, Verdict::Invalid);
        // An assertion that runs past the budget is not checked, and the document is not valid.
        let v = check(r#"<item kind="loop">x</item>"#, &mut schemas);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Invalid, vec![Code::CvcNotChecked]));
    }

    #[test]
    fn a_doctype_comes_before_a_schema_the_root_names() {
        let text = format!("<!DOCTYPE order [<!ELEMENT order EMPTY>]><order {XSI} xsi:noNamespaceSchemaLocation=\"order.xsd\"/>");
        let mut schemas = Schemas(HashMap::from([("order.xsd", order_schema())]));
        let v = validate(&text, 1, "", &mut NoLoader, &mut schemas);
        // The DTD decided: it does not declare the two attributes, which the schema would not have minded (it would have found `id` missing).
        assert_eq!(codes(&v), [Code::VcAttributeNotDeclared, Code::VcAttributeNotDeclared]);
    }

    #[test]
    fn a_schema_that_cannot_be_loaded_is_a_problem_at_the_root_and_not_a_pass() {
        let text = named("<id>7</id>");
        let v = validate(&text, 1, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!(v.verdict, Verdict::Invalid);
        assert_eq!(codes(&v), [Code::XsdSchemaUnavailable]);
        let problem = &v.problems[0];
        assert_eq!(text.get(problem.diagnostic.span.clone()), Some("order"));
        assert!(
            problem.diagnostic.message().contains("order.xsd") && problem.diagnostic.message().contains("no such file"),
            "{}",
            problem.diagnostic.message()
        );
    }

    #[test]
    fn the_problems_of_a_schema_name_its_file_and_come_after_the_documents() {
        let schema = format!(
            "<xs:schema xmlns:xs=\"{XS}\"><xs:element name=\"order\" type=\"nothing\"/><xs:element name=\"b\" type=\"missing\"/></xs:schema>"
        );
        let mut schemas = Schemas(HashMap::from([("order.xsd", schema)]));
        let v = validate(&named("<id>7</id>"), 1, "", &mut NoLoader, &mut schemas);
        assert_eq!(v.verdict, Verdict::Invalid, "a schema with errors is not a pass");
        assert!(codes(&v).contains(&Code::XsdUnresolved));
        let files: Vec<Option<&str>> = v.problems.iter().map(|p| p.file.as_deref()).collect();
        assert!(files.contains(&Some("mem:order.xsd")), "{files:?}");
        // The ones in the document (none, or first) come before those in the schema.
        assert!(files.windows(2).all(|w| w[0].is_none() || w[1].is_some()), "{files:?}");
    }

    /// A small invoice that xmllint accepts against the UBL 2.1 schema.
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

    const XRECHNUNG_UBL: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-ubl.xml");

    /// The fixture with the amounts with VAT and due one euro short: BR-CO-15 is broken.
    fn broken_total() -> String {
        XRECHNUNG_UBL
            .replace(
                "<cbc:TaxInclusiveAmount currencyID=\"EUR\">119.00</cbc:TaxInclusiveAmount>",
                "<cbc:TaxInclusiveAmount currencyID=\"EUR\">118.00</cbc:TaxInclusiveAmount>",
            )
            .replace(
                "<cbc:PayableAmount currencyID=\"EUR\">119.00</cbc:PayableAmount>",
                "<cbc:PayableAmount currencyID=\"EUR\">118.00</cbc:PayableAmount>",
            )
    }

    #[test]
    fn f8_on_an_invoice_lists_its_rule_findings_and_validating_while_typing_does_not() {
        let text = broken_total();
        // What F8 asks for (and the E-Rechnung tool, which runs F8).
        let validator = Validator::inline(no_resolvers());
        validator.submit_with_invoice_rules(1, 7, &Buffer::from_text(&text), None, vec![]);
        let v = validator.poll().remove(0).1;
        assert_eq!((v.version, v.verdict), (7, Verdict::Invalid), "{:?}", v.problems);
        let rules: Vec<&ValidityProblem> = v.problems.iter().filter(|p| p.diagnostic.code.key().starts_with("einvoice.rule.")).collect();
        assert_eq!(rules.len(), 1, "{:?}", v.problems);
        let d = &rules[0].diagnostic;
        assert_eq!(d.code, Code::EinvoiceRuleFatal);
        assert!(d.message().starts_with("BR-CO-15: ") && !d.message().contains("[BR-CO-15]"), "{}", d.message());
        assert_eq!(d.args.get(2).map(String::as_str), Some("EN 16931"), "the rule set it comes from");
        assert!(text.get(d.span.clone()).is_some_and(|s| s.starts_with("<ubl:Invoice")), "at the invoice element: {:?}", d.span);
        let report = v.invoice.as_ref().expect("the whole report goes with it");
        assert!(!report.valid() && report.stages.len() == 5);
        // Validating while typing asks without the rules: the grammar only, no report.
        validator.submit_as(1, 8, &Buffer::from_text(&text), None, vec![], Language::Xml);
        let v = validator.poll().remove(0).1;
        assert!(v.invoice.is_none() && v.problems.iter().all(|p| !p.diagnostic.code.key().starts_with("einvoice.")), "{:?}", v.problems);
        // The fixed invoice: no rule findings, and a report that says it is valid.
        validator.submit_with_invoice_rules(1, 9, &Buffer::from_text(XRECHNUNG_UBL), None, vec![]);
        let v = validator.poll().remove(0).1;
        assert_eq!((v.verdict, codes(&v)), (Verdict::Valid, vec![]), "{:?}", v.problems);
        assert!(v.invoice.as_ref().is_some_and(|r| r.valid()));
        // Other XML is validated as before, with no report.
        validator.submit_with_invoice_rules(2, 1, &Buffer::from_text("<r/>"), None, vec![]);
        let v = validator.poll().remove(0).1;
        assert_eq!((codes(&v), v.invoice.is_none()), (vec![Code::VcNoDtd], true));
    }

    #[test]
    fn a_rule_message_loses_the_rule_id_it_starts_with() {
        assert_eq!(plain_message("BR-CO-15", "[BR-CO-15]-Invoice total amount with VAT"), "Invoice total amount with VAT");
        assert_eq!(plain_message("BR-DE-1", "[BR-DE-1] An invoice must have…"), "An invoice must have…");
        assert_eq!(plain_message("BR-1", "Plain text"), "Plain text");
        assert_eq!(plain_message("BR-1", "[BR-2]-other"), "[BR-2]-other", "another rule's id stays");
        assert_eq!(plain_message("X", ""), "");
    }

    fn validate_inline(text: &str) -> Validation {
        let validator = Validator::inline(no_resolvers());
        validator.submit(1, 1, &Buffer::from_text(text), None, vec![]);
        validator.poll().remove(0).1
    }

    #[test]
    fn a_ubl_invoice_that_names_no_schema_is_checked_against_the_bundled_one() {
        let v = validate_inline(UBL_INVOICE);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Valid, vec![]), "{:?}", v.problems);
        // An element the schema does not know is found, at that element.
        let bad = UBL_INVOICE.replace("<cbc:ID>RE-1</cbc:ID>", "<cbc:ID>RE-1</cbc:ID><cbc:Bogus/>");
        let v = validate_inline(&bad);
        assert_eq!(v.verdict, Verdict::Invalid, "{:?}", v.problems);
        let at = bad.find("<cbc:Bogus/>").expect("there") + 1;
        assert!(v.in_document().any(|d| d.span.start <= at + 3 && d.span.end >= at), "{:?}", v.problems);
        // A credit note has its own schema, and a required part left out is found.
        let note =
            UBL_INVOICE.replace("InvoicedQuantity", "CreditedQuantity").replace("InvoiceLine", "CreditNoteLine").replace("Invoice", "CreditNote");
        let v = validate_inline(&note);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Valid, vec![]), "{:?}", v.problems);
        assert_eq!(validate_inline(&note.replace("<cbc:IssueDate>2026-11-05</cbc:IssueDate>", "")).verdict, Verdict::Invalid);
    }

    #[test]
    fn a_document_that_names_its_own_schema_or_is_not_an_invoice_is_not_given_the_ubl_one() {
        let v = validate_inline("<order><id>1</id></order>");
        assert_eq!(codes(&v), [Code::VcNoDtd], "plain XML with no grammar has none to be valid against");
        // A schema of its own wins: this one allows an Invoice with nothing in it, which the document is not.
        let own = format!(
            "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2\"><xs:element name=\"Invoice\"><xs:complexType/></xs:element></xs:schema>"
        );
        let named_elsewhere = UBL_INVOICE.replacen(
            "<Invoice ",
            "<Invoice xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2 own.xsd\" ",
            1,
        );
        let validator = Validator::inline(no_resolvers());
        validator.submit(
            1,
            1,
            &Buffer::from_text(&named_elsewhere),
            Some(Path::new("/w/doc.xml")),
            vec![("/w/own.xsd".to_owned(), Buffer::from_text(&own))],
        );
        let v = validator.poll().remove(0).1;
        assert_eq!(v.verdict, Verdict::Invalid, "its own schema is used, not the bundled one: {:?}", v.problems);
    }

    #[test]
    fn schematron_rules_named_by_the_document_are_checked_and_found_among_the_open_documents() {
        let rules = "<schema xmlns=\"http://purl.oclc.org/dsdl/schematron\"><pattern><rule context=\"item\"><assert test=\"@qty\" flag=\"warning\" id=\"Q-1\">Item <name/> needs a quantity.</assert><assert test=\"@n\">needs n</assert></rule></pattern></schema>";
        let doc = "<?xml-model href=\"rules.sch\" schematypens=\"http://purl.oclc.org/dsdl/schematron\"?>\n<order><item n=\"1\" qty=\"2\"/><item n=\"2\"/><item/></order>";
        let validator = Validator::inline(no_resolvers());
        validator.submit(1, 1, &Buffer::from_text(doc), Some(Path::new("/w/doc.xml")), vec![("/w/rules.sch".to_owned(), Buffer::from_text(rules))]);
        let v = validator.poll().remove(0).1;
        assert_eq!(v.verdict, Verdict::Invalid, "{:?}", v.problems);
        let got: Vec<(Code, String, usize)> =
            v.problems.iter().map(|p| (p.diagnostic.code, p.diagnostic.message(), p.diagnostic.span.start)).collect();
        let at = |needle: &str| doc.find(needle).expect("there");
        assert_eq!(
            got,
            [
                (Code::SchematronWarning, "[Q-1] Item item needs a quantity.".to_owned(), at("<item n=\"2\"/>")),
                (Code::SchematronWarning, "[Q-1] Item item needs a quantity.".to_owned(), at("<item/>")),
                (Code::SchematronError, "needs n".to_owned(), at("<item/>")),
            ],
            "the \"no DOCTYPE\" complaint is gone, the findings are at their elements"
        );
        // Rules that cannot be read are a warning at the instruction, and the verdict is not spoiled.
        let validator = Validator::inline(no_resolvers());
        validator.submit(2, 1, &Buffer::from_text(doc), Some(Path::new("/w/doc.xml")), vec![]);
        let v = validator.poll().remove(0).1;
        assert!(v.problems.iter().any(|p| p.diagnostic.code == Code::SchematronUnavailable), "{:?}", v.problems);
    }

    #[test]
    fn an_xbrl_instance_is_checked_for_what_it_says_of_itself_and_is_not_blamed_for_having_no_doctype() {
        let head = "<xbrli:xbrl xmlns:xbrli=\"http://www.xbrl.org/2003/instance\" xmlns:link=\"http://www.xbrl.org/2003/linkbase\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:g=\"urn:g\"><link:schemaRef xlink:type=\"simple\" xlink:href=\"g.xsd\"/>";
        let ctx = "<xbrli:context id=\"c\"><xbrli:entity><xbrli:identifier scheme=\"s\">A</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>2025-12-31</xbrli:instant></xbrli:period></xbrli:context>";
        let ok = format!("{head}{ctx}<g:Name contextRef=\"c\">x</g:Name></xbrli:xbrl>");
        let run = |text: &str| {
            let validator = Validator::inline(no_resolvers());
            validator.submit(1, 1, &Buffer::from_text(text), None, vec![]);
            validator.poll().remove(0).1
        };
        let v = run(&ok);
        // (Its taxonomy, g.xsd, is not there to be read: a warning says so, and nothing is judged by it.)
        assert_eq!((v.verdict, codes(&v)), (Verdict::Valid, vec![Code::XbrlWarning]), "{:?}", v.problems);
        assert!(v.problems[0].diagnostic.message().contains("g.xsd"), "{}", v.problems[0].diagnostic.message());
        let bad = format!("{head}{ctx}<g:Name contextRef=\"nope\">x</g:Name></xbrli:xbrl>");
        let v = run(&bad);
        assert_eq!(
            (v.verdict, codes(&v)),
            (Verdict::Invalid, vec![Code::XbrlWarning, Code::XbrlWarning, Code::XbrlError]),
            "{:?}: the taxonomy that is not there and the unused context are warnings, the unknown context an error",
            v.problems
        );
        let at = bad.find("<g:Name").expect("there");
        let error = v.problems.iter().find(|p| p.diagnostic.code == Code::XbrlError).expect("an error");
        assert_eq!(error.diagnostic.span.start, at, "at the fact");
        assert!(error.diagnostic.message().contains("nope"), "{}", error.diagnostic.message());
    }

    #[test]
    fn the_facts_of_an_instance_are_checked_against_the_taxonomy_among_the_open_documents() {
        let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xbrli=\"http://www.xbrl.org/2003/instance\" targetNamespace=\"urn:g\"><xs:element name=\"Amount\" type=\"xbrli:monetaryItemType\" substitutionGroup=\"xbrli:item\" xbrli:periodType=\"instant\"/></xs:schema>";
        let head = "<xbrli:xbrl xmlns:xbrli=\"http://www.xbrl.org/2003/instance\" xmlns:link=\"http://www.xbrl.org/2003/linkbase\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" xmlns:g=\"urn:g\"><link:schemaRef xlink:type=\"simple\" xlink:href=\"g.xsd\"/>";
        let ctx = "<xbrli:context id=\"c\"><xbrli:entity><xbrli:identifier scheme=\"s\">A</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>2025-12-31</xbrli:instant></xbrli:period></xbrli:context>";
        let run = |facts: &str| {
            let text = format!("{head}{ctx}{facts}</xbrli:xbrl>");
            let validator = Validator::inline(no_resolvers());
            validator.submit(1, 1, &Buffer::from_text(&text), Some(Path::new("/w/i.xml")), vec![("/w/g.xsd".to_owned(), Buffer::from_text(schema))]);
            validator.poll().remove(0).1
        };
        let v = run("<g:Amount contextRef=\"c\" decimals=\"0\">1</g:Amount>");
        assert!(v.problems.iter().any(|p| p.diagnostic.message().contains("no unitRef")), "{:?}", v.problems);
        let v = run("<g:Other contextRef=\"c\">1</g:Other>");
        assert!(v.problems.iter().any(|p| p.diagnostic.message().contains("does not declare the concept")), "{:?}", v.problems);
        let v = run("<g:Amount contextRef=\"c\" unitRef=\"u\" decimals=\"0\">1</g:Amount>");
        assert!(
            v.problems.iter().all(|p| !p.diagnostic.message().contains("taxonomy")),
            "the unit is unknown, but the taxonomy has nothing to say: {:?}",
            v.problems
        );
    }

    #[test]
    fn the_dimensions_of_the_taxonomy_judge_the_facts_and_the_report_says_what_was_read() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xbrli="http://www.xbrl.org/2003/instance" xmlns:xbrldt="http://xbrl.org/2005/xbrldt" xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" targetNamespace="urn:g"><xs:annotation><xs:appinfo><link:linkbaseRef xlink:type="simple" xlink:href="def.xml" xlink:role="http://www.xbrl.org/2003/role/definitionLinkbaseRef"/></xs:appinfo></xs:annotation>
<xs:element id="g_Amount" name="Amount" type="xbrli:monetaryItemType" substitutionGroup="xbrli:item" xbrli:periodType="instant"/>
<xs:element id="g_Cube" name="Cube" type="xbrli:stringItemType" substitutionGroup="xbrldt:hypercubeItem" abstract="true" xbrli:periodType="instant"/>
<xs:element id="g_Region" name="Region" type="xbrli:stringItemType" substitutionGroup="xbrldt:dimensionItem" abstract="true" xbrli:periodType="instant"/>
<xs:element id="g_North" name="North" type="xbrli:stringItemType" substitutionGroup="xbrli:item" abstract="true" xbrli:periodType="instant"/>
<xs:element id="g_South" name="South" type="xbrli:stringItemType" substitutionGroup="xbrli:item" abstract="true" xbrli:periodType="instant"/></xs:schema>"#;
        let arc = |role: &str, from: &str, to: &str, extra: &str| {
            format!(
                r#"<link:definitionArc xlink:type="arc" xlink:arcrole="http://xbrl.org/int/dim/arcrole/{role}" xlink:from="{from}" xlink:to="{to}" {extra}/>"#
            )
        };
        let locs: String = ["Amount", "Cube", "Region", "North", "South"]
            .iter()
            .map(|c| format!(r#"<link:loc xlink:type="locator" xlink:href="g.xsd#g_{c}" xlink:label="{c}"/>"#))
            .collect();
        let def = format!(
            r#"<link:linkbase xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:xbrldt="http://xbrl.org/2005/xbrldt"><link:definitionLink xlink:type="extended" xlink:role="http://www.xbrl.org/2003/role/link">{locs}{}{}{}</link:definitionLink></link:linkbase>"#,
            arc("all", "Amount", "Cube", r#"xbrldt:contextElement="segment" xbrldt:closed="true""#),
            arc("hypercube-dimension", "Cube", "Region", ""),
            arc("dimension-domain", "Region", "North", ""),
        );
        let text = |member: &str| {
            format!(
                r#"<xbrli:xbrl xmlns:xbrli="http://www.xbrl.org/2003/instance" xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:xbrldi="http://xbrl.org/2006/xbrldi" xmlns:iso4217="http://www.xbrl.org/2003/iso4217" xmlns:g="urn:g"><link:schemaRef xlink:type="simple" xlink:href="g.xsd"/><xbrli:context id="c"><xbrli:entity><xbrli:identifier scheme="s">A</xbrli:identifier><xbrli:segment><xbrldi:explicitMember dimension="g:Region">g:{member}</xbrldi:explicitMember></xbrli:segment></xbrli:entity><xbrli:period><xbrli:instant>2025-12-31</xbrli:instant></xbrli:period></xbrli:context><xbrli:unit id="u"><xbrli:measure>iso4217:EUR</xbrli:measure></xbrli:unit><g:Amount contextRef="c" unitRef="u" decimals="0">1</g:Amount></xbrli:xbrl>"#
            )
        };
        let open = vec![("/w/g.xsd".to_owned(), Buffer::from_text(schema)), ("/w/def.xml".to_owned(), Buffer::from_text(&def))];
        let resolver = no_resolvers()(Arc::new(OpenDocuments::new(open.clone())));
        let good = crate::xbrl::report(&text("North"), "/w/i.xml", &resolver, "en").expect("reads");
        assert!(good.findings.is_empty(), "{:?}", good.findings);
        let summary = good.taxonomy.expect("a taxonomy was read");
        assert_eq!((summary.documents, summary.not_loaded, summary.hypercubes, summary.dimensions, summary.members), (2, 0, 1, 1, 1));
        assert_eq!(summary.primary_items, 1);
        let bad = crate::xbrl::report(&text("South"), "/w/i.xml", &resolver, "en").expect("reads");
        assert_eq!(bad.findings.iter().map(|f| f.code).collect::<Vec<_>>(), ["xbrl.dimension-invalid"]);
        // F8 says the same.
        let validator = Validator::inline(no_resolvers());
        validator.submit(1, 1, &Buffer::from_text(&text("South")), Some(Path::new("/w/i.xml")), open);
        let v = validator.poll().remove(0).1;
        assert!(v.problems.iter().any(|p| p.diagnostic.message().contains("not dimensionally valid")), "{:?}", v.problems);
        assert!(crate::xbrl::report("<a/>", "", &resolver, "en").is_err(), "not XBRL");
    }

    #[test]
    fn a_schema_is_found_among_the_open_documents_however_the_path_is_spelled() {
        // How a path comes back from the system on Windows, and how it is spelled once a reference has been joined to it.
        let validator = Validator::inline(no_resolvers());
        let schema = Buffer::from_text(&order_schema());
        let doc = Buffer::from_text(&named("<id>7</id>"));
        validator.submit(1, 1, &doc, Some(Path::new("\\\\?\\C:\\work\\doc.xml")), vec![("\\\\?\\C:\\work\\order.xsd".to_owned(), schema)]);
        let got = validator.poll();
        assert_eq!((got[0].1.verdict, codes(&got[0].1)), (Verdict::Valid, vec![]), "{:?}", got[0].1);
    }

    #[test]
    fn a_note_about_the_document_is_kept_when_it_is_checked_against_a_schema() {
        let mut schemas = Schemas(HashMap::from([("order.xsd", order_schema())]));
        let text = format!("<?xml version=\"1.1\"?>{}", named("<id>7</id>"));
        let v = validate(&text, 1, "", &mut NoLoader, &mut schemas);
        assert_eq!(codes(&v), [Code::UnsupportedVersion]);
        assert_eq!((v.verdict, v.error_count(), v.warning_count()), (Verdict::Valid, 0, 1));
    }

    #[test]
    fn a_document_that_is_not_well_formed_is_not_checked_against_its_schema() {
        let mut schemas = Schemas(HashMap::from([("order.xsd", order_schema())]));
        let v = validate(&named("<id>7</order>"), 1, "", &mut NoLoader, &mut schemas);
        assert_eq!((v.verdict, v.problems.len()), (Verdict::NotWellFormed, 0));
    }

    #[test]
    fn the_validator_finds_a_schema_in_an_open_document_as_it_is_edited_not_as_it_was_saved() {
        // Nothing is on disk: the schema is only in a buffer, at the path the document names it by.
        let validator = Validator::inline(no_resolvers());
        let schema = Buffer::from_text(&order_schema());
        let doc = Buffer::from_text(&named("<id>7</id>"));
        validator.submit(1, 1, &doc, Some(Path::new("/work/doc.xml")), vec![("/work/order.xsd".to_owned(), schema)]);
        let got = validator.poll();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].1.verdict, got[0].1.problems.len()), (Verdict::Valid, 0), "{:?}", codes(&got[0].1));
        // The same document with no schema open is a problem.
        validator.submit(1, 2, &doc, Some(Path::new("/work/doc.xml")), Vec::new());
        let got = validator.poll();
        assert_eq!(codes(&got[0].1), [Code::XsdSchemaUnavailable]);
    }

    #[test]
    fn a_valid_document_is_valid_and_an_invalid_one_lists_its_problems_by_position() {
        let valid = validate("<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r><a/></r>", 3, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!((valid.version, valid.verdict, valid.problems.len(), valid.is_valid()), (3, Verdict::Valid, 0, true));
        let text = "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r><b/><a>x</a></r>";
        let invalid = validate(text, 4, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!(invalid.verdict, Verdict::Invalid);
        assert_eq!(codes(&invalid), [Code::VcElementNotDeclared, Code::VcEmptyHasContent]);
        assert!(invalid.problems.windows(2).all(|w| w[0].diagnostic.span.start <= w[1].diagnostic.span.start));
        assert_eq!((invalid.error_count(), invalid.in_document().count()), (2, 2));
    }

    #[test]
    fn a_document_that_is_not_well_formed_is_not_validated() {
        let v = validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r><x></r>", 1, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!((v.verdict, v.problems.len()), (Verdict::NotWellFormed, 0));
    }

    #[test]
    fn a_dtd_file_is_checked_as_a_dtd_with_the_modules_it_reads() {
        let mut files = Files(HashMap::new());
        files.0.insert("inline.mod".into(), "<!ENTITY % inline \"#PCDATA | b\">\n<!ELEMENT b (#PCDATA)>\n<!ELEMENT b ANY>".into());
        let driver =
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!ENTITY % inline.mod SYSTEM \"inline.mod\">\n%inline.mod;\n<!ELEMENT p (%inline;)*>\n";
        let v = check_dtd_file(driver, 1, "mem:doc.dtd", &mut files);
        // The module is read: what it declares is known, and what is wrong in it is in it.
        assert_eq!(codes(&v), [Code::VcDuplicateElement], "{:?}", v.problems);
        assert_eq!(v.problems.first().and_then(|p| p.file.as_deref()), Some("mem:inline.mod"));
        assert_eq!(v.verdict, Verdict::Invalid);
        let v = check_dtd_file("<!ELEMENT p (#PCDATA)>\n<!ATTLIST p id ID #IMPLIED>", 1, "mem:ok.dtd", &mut NoLoader);
        assert_eq!((v.verdict, v.problems.len()), (Verdict::Valid, 0));
        // A module whose parts cannot be read is not wrong for that: it is said, as a warning.
        let v = check_dtd_file("<!ENTITY % m SYSTEM \"missing.mod\">\n%m;\n<!ELEMENT p (%inline;)*>", 1, "mem:m.dtd", &mut NoLoader);
        assert_eq!(v.verdict, Verdict::Valid, "{:?}", v.problems);
        assert!(v.problems.iter().all(|p| p.diagnostic.severity() == Severity::Warning) && !v.problems.is_empty());
        // Its own syntax errors are the analysis's: not listed twice.
        let v = check_dtd_file("<!ELEMENT p (a, b>", 1, "", &mut NoLoader);
        assert_eq!((v.verdict, v.problems.len()), (Verdict::NotWellFormed, 0));
    }

    #[test]
    fn a_document_without_a_doctype_is_not_valid_and_says_why() {
        let v = validate("<r/>", 1, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!((v.verdict, codes(&v)), (Verdict::Invalid, vec![Code::VcNoDtd]));
    }

    #[test]
    fn problems_in_the_external_subset_name_its_file_and_come_after_the_documents() {
        let mut files = Files(HashMap::new());
        files.0.insert("r.dtd".into(), "<!ELEMENT r ANY>\n<!ATTLIST r a ID #FIXED 'x'>".into());
        let v = validate("<!DOCTYPE r SYSTEM 'r.dtd'><r><undeclared/></r>", 1, "mem:doc.xml", &mut files, &mut NoSchemas);
        assert_eq!(codes(&v), [Code::VcElementNotDeclared, Code::VcIdAttributeDefault]);
        assert_eq!(v.problems.iter().map(|p| p.file.as_deref()).collect::<Vec<_>>(), [None, Some("mem:r.dtd")]);
        assert_eq!(v.in_document().count(), 1);
    }

    #[test]
    fn a_part_of_the_dtd_that_cannot_be_read_is_a_note_and_not_an_error() {
        let v = validate("<!DOCTYPE r SYSTEM 'missing.dtd'><r><x/></r>", 1, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!(v.verdict, Verdict::Valid);
        assert_eq!(codes(&v), [Code::DtdExternalNotRead]);
        assert_eq!((v.error_count(), v.warning_count()), (0, 1));
    }

    #[test]
    fn a_large_text_is_validated_as_it_is_read() {
        let text = |padding: usize| format!("<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]><r>{}<x/></r>", "a".repeat(padding));
        let big = text(MAX_ANALYSED_BYTES);
        let v = validate(&big, 2, "", &mut NoLoader, &mut NoSchemas);
        assert_eq!(v.verdict, Verdict::Invalid);
        // As the same document is when it is small enough for the tree.
        assert_eq!(codes(&v), codes(&validate(&text(1), 2, "", &mut NoLoader, &mut NoSchemas)));
        assert_eq!(codes(&v), [Code::VcElementNotDeclared]);
        assert_eq!(v.problems.first().map(|p| p.diagnostic.span.start), Some(big.len() - "x/></r>".len()));
    }

    #[test]
    fn an_error_past_the_most_problems_listed_still_makes_the_document_invalid() {
        let problem = |code, at| ValidityProblem {
            diagnostic: Diagnostic::new(code, at..at, vec![String::new(), String::new()]),
            file: None,
            declaration: None,
        };
        let mut problems: Vec<_> = (0..MAX_PROBLEMS).map(|at| problem(Code::DtdExternalNotRead, at)).collect();
        problems.push(problem(Code::VcElementNotDeclared, MAX_PROBLEMS));
        let v = finish(1, problems);
        assert_eq!((v.verdict, v.truncated, v.found), (Verdict::Invalid, true, MAX_PROBLEMS + 1));
    }

    #[test]
    fn a_schema_is_checked_as_a_schema() {
        let valid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="a" type="xs:string"/></xs:schema>"#;
        let v = check_schema(valid, 1, "/w/a.xsd", &mut NoSchemas);
        assert_eq!((v.verdict, v.problems.len()), (Verdict::Valid, 0));
        let invalid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="a" type="xs:notAType"/></xs:schema>"#;
        let v = check_schema(invalid, 2, "/w/a.xsd", &mut NoSchemas);
        assert_eq!(v.verdict, Verdict::Invalid);
        assert!(v.error_count() > 0, "{:?}", codes(&v));
        assert!(v.problems.iter().all(|p| p.file.is_none()));
    }

    #[test]
    fn a_schema_that_is_not_well_formed_is_not_assembled() {
        let v = check_schema("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><xs:element></xs:schema>", 1, "", &mut NoSchemas);
        assert_eq!(v.verdict, Verdict::NotWellFormed);
        assert!(!v.problems.is_empty() && v.problems.iter().all(|p| p.file.is_none()), "the syntax problems are the answer: {:?}", codes(&v));
    }

    #[test]
    fn the_validator_checks_an_xsd_as_a_schema() {
        let validator = Validator::inline(no_resolvers());
        let doc =
            Buffer::from_text(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="a" type="xs:notAType"/></xs:schema>"#);
        validator.submit_schema(1, 1, &doc, Some(Path::new("/w/a.xsd")), Vec::new());
        let got = validator.poll();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.verdict, Verdict::Invalid);
        assert!(got[0].1.error_count() > 0, "{:?}", codes(&got[0].1));
    }

    /// Files by path, for the resolver of a test.
    struct MapFiles(HashMap<String, Vec<u8>>);

    impl FileAccess for MapFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    #[test]
    fn the_validator_runs_in_the_background_with_a_resolver_of_its_own_per_request() {
        let validator = Validator::new(Arc::new(|buffers| {
            let files = HashMap::from([("r.dtd".to_owned(), b"<!ELEMENT r EMPTY>".to_vec())]);
            let env = Environment { buffers, files: Arc::new(MapFiles(files)), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, xmlcraft_resolve::Policy { auto_download: false, ..Policy::default() }, &[])
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        validator.on_done(move || {
            let _ = tx.send(());
        });
        validator.submit(1, 1, &Buffer::from_text("<!DOCTYPE r SYSTEM 'r.dtd'><r/>"), None, Vec::new());
        validator.submit(1, 2, &Buffer::from_text("<!DOCTYPE r SYSTEM 'r.dtd'><r>text</r>"), None, Vec::new());
        let mut newest = None;
        while newest.is_none() {
            rx.recv_timeout(std::time::Duration::from_secs(10)).expect("a result arrives");
            newest = validator.poll().into_iter().find(|(d, v)| *d == 1 && v.version == 2).map(|(_, v)| v);
        }
        assert_eq!(newest.map(|v| v.verdict), Some(Verdict::Invalid));
    }

    #[test]
    fn a_panic_is_a_failed_result() {
        struct Panics;
        impl SubsetLoader for Panics {
            #[allow(clippy::panic)]
            fn load(&mut self, _: &LoadRequest<'_>) -> Result<Loaded, String> {
                panic!("a bug in a loader")
            }
        }
        let v = validate_guarded("<!DOCTYPE r SYSTEM 'r.dtd'><r/>", 5, "", &mut Panics, &mut NoSchemas);
        assert_eq!((v.version, v.verdict), (5, Verdict::Skipped(Skipped::Failed)));
    }

    #[test]
    fn the_modules_of_a_dtd_file_are_listed_as_what_was_read_for_it() {
        let open = vec![("/w/part.mod".to_owned(), Buffer::from_text("<!ELEMENT q EMPTY>"))];
        let text = "<!ENTITY % part SYSTEM \"part.mod\">\n%part;\n<!ELEMENT p EMPTY>";
        let request = Request {
            text: Buffer::from_text(text),
            version: 1,
            location: "/w/driver.dtd".to_owned(),
            open,
            self_check: false,
            invoice_rules: false,
            language: Language::Dtd,
        };
        let validation = run(&no_resolvers(), request);
        assert_eq!(validation.verdict, Verdict::Valid, "{:?}", validation.problems);
        assert!(validation.consulted.iter().any(|c| c.path.ends_with("part.mod") && c.open_documents), "{:?}", validation.consulted);
    }
}
