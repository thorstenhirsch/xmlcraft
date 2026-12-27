//! E-Rechnung, the tool window of electronic invoices (XRechnung, ZUGFeRD / Factur-X, Peppol BIS, plain UBL and CII, FatturaPA). It
//! follows the document being shown and has four tabs:
//!
//! - **Overview**: a summary card (syntax, standard and profile, number, dates, seller and buyer, currency, amount due, lines) and the
//!   invoice as a person reads it (parties, lines, VAT breakdown, totals, payment, notes), from the neutral model of
//!   `xmlcraft_einvoice::model`, worked out on a thread a moment after the text stood still. Every value keeps where it is in the text:
//!   a click selects it there.
//! - **Validate**: the stages of the e-invoice validation (well-formedness, detection, XML Schema, EN 16931, the CIUS) and their rule
//!   findings. It is the same result as F8's (`Validator::submit_with_invoice_rules`): the button here runs F8.
//! - **PDF**: a hybrid PDF made from the invoice (`xmlcraft_invoice_pdf`, on a thread), and, for a PDF document, what is inside it.
//! - **Pages**: the pages of that hybrid PDF, or of the PDF document being shown, drawn on a thread (`einvoice_pages`). Making a PDF
//!   brings this tab up.
//!
//! Everything a result says belongs to the document and the version of its text it was made from: after an edit it is shown as out of
//! date, and its clicks no longer select anything (the ranges would be wrong).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod against;
mod branding;
mod overview;
mod pdf;
mod validate;

pub(crate) use branding::BrandingForm;

use xmlcraft_einvoice::model::{Address, Field, Invoice, Party};
use xmlcraft_einvoice::validate::{Report, Severity, Stage, Status};
use xmlcraft_einvoice::{Detection, Standard, Syntax};
use xmlcraft_engine::invoice_check::Check;

use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::tools;
use crate::tools::einvoice_pages::{self, Preview, Source};
use crate::{Panel, XmlCraftApp, widgets};

/// The most bytes of a document the tool reads.
const MAX_BYTES: usize = 32 * 1024 * 1024;
/// How long the text is left alone before the overview is worked out again, in seconds.
const DEBOUNCE: f64 = 0.3;
/// The most invoice lines the overview lists (the others are counted).
const LINES_SHOWN: usize = 300;
/// How long the form and the text are left alone before the preview is made again, in seconds.
const PREVIEW_WAIT: f64 = 0.4;
/// The height of a row of the findings.
const ROW: f32 = 26.0;
/// The most characters of a value shown (the text keeps all of it).
const VALUE_CHARS: usize = 240;

/// A document and a version of its text.
pub(crate) type Key = (u64, u64);

/// Which part of the tool is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Overview,
    Validate,
    Pdf,
    Pages,
    /// The XML held against the pages of its PDF.
    Check,
}

/// What the thread found the document to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    pub detection: Option<Detection>,
    pub invoice: Option<Invoice>,
}

/// The overview being worked out or shown.
#[derive(Debug, Default)]
struct ModelState {
    /// What the overview is for now; a change starts the wait.
    key: Option<Key>,
    /// When (egui time, seconds) the wait for a quiet moment ends.
    due: Option<f64>,
    /// The request being waited for, and what it was asked for.
    waiting: Option<(u64, Key)>,
    /// The last answer, and what it was for.
    shown: Option<(Key, Result<Reading, String>)>,
}

/// The template of a hybrid PDF.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Template {
    #[default]
    German,
    English,
    File,
}

/// What a rendering made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Made {
    pub path: PathBuf,
    pub pages: usize,
    pub bytes: usize,
    pub hybrid: bool,
    pub profile: Option<String>,
    pub file_name: String,
    pub relationship: String,
    pub reason: Option<String>,
    pub pdfa: bool,
    pub pdfa_reason: Option<String>,
    pub warnings: Vec<String>,
    /// The pages are those of the person's own PDF, and how they came through; `None` for pages made from a template.
    pub kept: Option<Kept>,
    /// The PDF as written, for the Pages tab.
    pub pdf: Arc<Vec<u8>>,
}

/// How a person's own pages came through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kept {
    /// Added to: every byte of their file is in the result.
    AsTheyWere,
    /// Their file was damaged: repaired and written anew.
    Repaired,
}

/// Where the pages of the PDF to make come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PagesFrom {
    #[default]
    Template,
    /// A PDF the person has already: its pages stay as they are.
    Own,
}

/// The form of the PDF tab.
#[derive(Debug, Default)]
struct PdfForm {
    from: PagesFrom,
    /// That PDF. It belongs to one invoice: another document starts without it.
    own: Option<PathBuf>,
    template: Template,
    template_file: Option<PathBuf>,
    /// The PDF to write, as typed or chosen.
    out: String,
    /// The document the output path was suggested for (another document gets its own suggestion).
    out_for: Option<u64>,
    open_result: bool,
    /// The file exists: the next click replaces it only after "Replace".
    confirm: Option<PathBuf>,
    /// The rendering being waited for, and what it is made from.
    waiting: Option<(u64, Key)>,
    /// The last rendering, and the document and version it was made from.
    result: Option<(Key, Result<Made, String>)>,
    /// What the sender adds to the page; kept between documents.
    branding: BrandingForm,
    live: Live,
}

/// A preview as its thread answers it.
pub(crate) type PreviewResult = Result<Preview0, String>;

/// The PDF, what was said in making it, and for a PDF of the person's own what its pages say beside the XML.
pub(crate) struct Preview0 {
    pub(crate) pdf: Vec<u8>,
    pub(crate) warnings: Vec<String>,
    own: Option<Own>,
}

/// What a PDF is made with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    from: PagesFrom,
    own: Option<PathBuf>,
    template: Template,
    template_file: Option<PathBuf>,
    branding: BrandingForm,
}

/// What a PDF of the person's own is, beside the XML that goes into it.
#[derive(Debug)]
struct Own {
    /// Its pages held against the XML.
    check: Result<Check, String>,
    /// Why the result is not PDF/A-3, when it is not.
    not_pdfa: Option<String>,
}

/// A preview as it is kept.
#[derive(Debug)]
struct Page {
    pdf: Arc<Vec<u8>>,
    warnings: Vec<String>,
    own: Option<Arc<Own>>,
}

/// A preview, or why there is none.
type Previewed = Result<Page, String>;

/// The preview of the PDF the form would make: made in memory, written nowhere.
#[derive(Debug, Default)]
struct Live {
    /// What the preview should show, and when (egui time) it is made: after the form and the text stood still.
    wanted: Option<(Key, Choice)>,
    due: f64,
    /// The preview being waited for, and what it is of.
    waiting: Option<(u64, (Key, Choice))>,
    /// The last preview, and what it is of.
    shown: Option<((Key, Choice), Previewed)>,
}

impl PdfForm {
    fn choice(&self) -> Choice {
        let template_file = self.template_file.clone().filter(|_| self.template == Template::File);
        let own = self.own.clone().filter(|_| self.from == PagesFrom::Own);
        Choice { from: self.from, own, template: self.template, template_file, branding: self.branding.clone() }
    }
}

/// The state of the E-Rechnung tool window. A hidden tool keeps it, and the threads' answers land in it whatever is shown.
#[derive(Debug, Default)]
pub(crate) struct EInvoiceTool {
    tab: Tab,
    model: ModelState,
    /// The validation (F8 or the button) being waited for.
    waiting: Option<Key>,
    /// The last validation report of an invoice, and what it was made from.
    report: Option<(Key, Box<Report>)>,
    /// The text the findings are filtered by.
    filter: String,
    pdf: PdfForm,
    pub(crate) preview: Preview,
    /// The pages of the preview on the PDF tab.
    pub(crate) live_pages: Preview,
    check: against::CheckTab,
}

impl EInvoiceTool {
    /// What the sender adds to the page, as it is kept between runs.
    pub(crate) fn branding(&self) -> &BrandingForm {
        &self.pdf.branding
    }

    pub(crate) fn set_branding(&mut self, branding: BrandingForm) {
        self.pdf.branding = branding;
    }

    /// The last report, for `ui.state`.
    pub(crate) fn state(&self) -> serde_json::Value {
        let report = self.report.as_ref().map(|((doc, version), r)| {
            serde_json::json!({
                "document": doc,
                "version": version,
                "valid": r.valid(),
                "findings": r.findings_total,
                "not_evaluated": r.not_evaluated_total,
                "stages": r.stages.iter().map(|s| serde_json::json!({ "stage": s.stage.key(), "status": status_word(&s.status) })).collect::<Vec<_>>(),
            })
        });
        let tab = match self.tab {
            Tab::Overview => "overview",
            Tab::Validate => "validate",
            Tab::Pdf => "pdf",
            Tab::Pages => "pages",
            Tab::Check => "check",
        };
        serde_json::json!({
            "tab": tab,
            "validating": self.waiting.is_some(),
            "report": report,
            "rendering": self.pdf.waiting.is_some(),
            "own_pdf": self.pdf.choice().own.map(|p| p.display().to_string()),
            "out": self.pdf.out,
            "previewing": self.pdf.live.waiting.is_some(),
            "preview": self.live_pages.state(),
            "pages": self.preview.state(),
            "check": self.check.state(),
        })
    }
}

fn status_word(status: &Status) -> &'static str {
    match status {
        Status::Passed => "passed",
        Status::Failed => "failed",
        Status::NotRun(_) => "not run",
        Status::Error(_) => "error",
    }
}

fn syntax_name(syntax: Syntax) -> &'static str {
    match syntax {
        Syntax::Ubl => "UBL",
        Syntax::Cii => "UN/CEFACT CII",
        Syntax::CiiLegacy => "UN/CEFACT CII (ZUGFeRD 1.0)",
        Syntax::FatturaPa => "FatturaPA",
        Syntax::OrderX => "Order-X",
    }
}

/// The standard, its version and its profile in a few words: `XRechnung 3.0`, `Factur-X / ZUGFeRD 2.1+ (EN 16931)`.
fn standard_line(d: &Detection) -> String {
    let mut line = if d.standard == Standard::Unspecified { tl!("no standard named").to_owned() } else { d.standard.name().to_owned() };
    if let Some(v) = &d.version {
        line.push(' ');
        line.push_str(v);
    }
    if let Some(p) = &d.profile {
        line.push_str(&format!(" ({p})"));
    }
    line
}

/// What a stage is called in the list.
fn stage_name(stage: Stage, detection: Option<&Detection>) -> String {
    match stage {
        Stage::WellFormedness => tl!("Well-formed").to_owned(),
        Stage::Detection => tl!("Detection").to_owned(),
        Stage::Schema => tl!("XSD").to_owned(),
        Stage::En16931 => tl!("EN 16931").to_owned(),
        Stage::Cius => match detection.map(|d| d.standard) {
            Some(Standard::XRechnung | Standard::XRechnungExtension) => tl!("CIUS (XRechnung)").to_owned(),
            Some(Standard::PeppolBis) => tl!("CIUS (Peppol BIS)").to_owned(),
            _ => tl!("CIUS").to_owned(),
        },
    }
}

/// The chip of a stage: its tone and its words.
fn stage_chip(report: &xmlcraft_einvoice::validate::StageReport) -> (Tone, String) {
    match &report.status {
        Status::Passed => (Tone::Good, tl!("passed").to_owned()),
        Status::Failed => {
            let failed = report.totals.map_or(report.findings, |t| t.failed);
            (Tone::Bad, fmt(tl!("{count} failed"), &[("count", &failed.to_string())]))
        }
        Status::NotRun(_) => (Tone::Neutral, tl!("not run").to_owned()),
        Status::Error(_) => (Tone::Warn, tl!("error").to_owned()),
    }
}

fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Fatal => tl!("fatal"),
        Severity::Warning => tl!("warning"),
        Severity::Information => tl!("information"),
    }
}

/// The report as plain text, for "Copy report".
pub(crate) fn report_text(name: &str, report: &Report) -> String {
    let mut out = fmt(tl!("E-invoice validation of {name}"), &[("name", name)]);
    out.push('\n');
    if let Some(d) = &report.detection {
        out.push_str(&format!("{}: {}, {}\n", d.document, syntax_name(d.syntax), standard_line(d)));
    }
    out.push_str(if report.valid() { tl!("Valid: no stage that ran failed.") } else { tl!("Not valid.") });
    out.push('\n');
    for s in &report.stages {
        let name = stage_name(s.stage, report.detection.as_ref());
        let (_, chip) = stage_chip(s);
        match &s.status {
            Status::NotRun(why) | Status::Error(why) => out.push_str(&format!("{name}: {chip} ({why})\n")),
            _ => match &s.against {
                Some(against) => out.push_str(&format!("{name}: {chip} ({against})\n")),
                None => out.push_str(&format!("{name}: {chip}\n")),
            },
        }
    }
    out.push_str(&counts_line(report));
    out.push('\n');
    out.push_str(&fmt(tl!("Findings: {count}"), &[("count", &report.findings_total.to_string())]));
    out.push('\n');
    for f in &report.findings {
        let rule = f.rule.as_deref().unwrap_or("-");
        out.push_str(&format!("  [{}] {rule} (line {}, column {}): {}\n", severity_word(f.severity), f.line, f.column, f.message));
    }
    if report.findings_total > report.findings.len() {
        out.push_str(&fmt(tl!("  and {more} more"), &[("more", &(report.findings_total - report.findings.len()).to_string())]));
        out.push('\n');
    }
    if report.not_evaluated_total > 0 {
        out.push_str(&fmt(tl!("Not evaluated: {count}"), &[("count", &report.not_evaluated_total.to_string())]));
        out.push('\n');
        for n in &report.not_evaluated {
            out.push_str(&format!("  {}: {}\n", n.rule.as_deref().unwrap_or(&n.test), n.reason));
        }
    }
    out
}

/// "N checks: X fired, Y passed, Z failed, W not evaluated".
fn counts_line(report: &Report) -> String {
    let t = &report.totals;
    fmt(
        tl!("Rules: {checks} checks, {fired} fired, {passed} passed, {failed} failed, {not} not evaluated"),
        &[
            ("checks", &t.checks.to_string()),
            ("fired", &t.checks.saturating_sub(t.not_fired).to_string()),
            ("passed", &t.passed.to_string()),
            ("failed", &t.failed.to_string()),
            ("not", &t.not_evaluated.to_string()),
        ],
    )
}

/// Where a hybrid PDF of the document goes unless another place is chosen: beside it, `<name>.pdf` (`<name>-hybrid.pdf` for a PDF
/// document, which is not to be written over).
fn suggested_out(path: Option<&Path>, name: &str) -> String {
    let file = path.and_then(Path::file_name).map_or_else(|| name.to_owned(), |n| n.to_string_lossy().into_owned());
    let (stem, ext) = file.rsplit_once('.').unwrap_or((file.as_str(), ""));
    let out = if ext.eq_ignore_ascii_case("pdf") { format!("{stem}-hybrid.pdf") } else { format!("{stem}.pdf") };
    match path.and_then(Path::parent) {
        Some(dir) => dir.join(out).to_string_lossy().into_owned(),
        None => out,
    }
}

/// Where the e-invoice made with the pages of `source` goes: beside it, under a name of its own.
fn beside(source: &Path) -> String {
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    source.with_file_name(format!("{stem}-e-invoice.pdf")).to_string_lossy().into_owned()
}

/// A finding passes the filter when its rule or its message has the text (any case).
fn admits(filter: &str, rule: Option<&str>, message: &str) -> bool {
    let wanted = filter.trim().to_lowercase();
    wanted.is_empty() || rule.is_some_and(|r| r.to_lowercase().contains(&wanted)) || message.to_lowercase().contains(&wanted)
}

/// At most [`VALUE_CHARS`] characters of `text`, on one line.
fn shown(text: &str) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut out: String = flat.chars().take(VALUE_CHARS).collect();
    if flat.chars().count() > VALUE_CHARS {
        out.push('…');
    }
    out
}

/// What a field says: its date in ISO form, an amount or quantity with its currency or unit.
fn field_text(f: &Field) -> String {
    match (&f.date, &f.unit) {
        (Some(_), _) => f.normalized(),
        (None, Some(unit)) if f.decimal.is_some() => format!("{} {unit}", shown(&f.text)),
        _ => shown(&f.text),
    }
}

impl XmlCraftApp {
    /// What `ui.state` says of the E-Rechnung tool.
    pub fn einvoice_state(&self) -> serde_json::Value {
        self.einvoice.state()
    }

    /// Whether the preview on the PDF tab shows the form and the text as they are now.
    pub fn pdf_preview_is_current(&self) -> bool {
        let Some(key) = self.session.active_document().map(|d| (d.id(), d.editor().version())) else { return false };
        let now = (key, self.einvoice.pdf.choice());
        self.einvoice.pdf.live.shown.as_ref().is_some_and(|(of, _)| *of == now)
    }

    /// E-Rechnung…: show the tool window.
    pub(crate) fn open_einvoice(&mut self) {
        self.show_tool(Panel::EInvoice);
    }

    /// Validate Invoice: show the tool window on its Validate tab and validate (what F8 does).
    pub(crate) fn validate_invoice(&mut self) {
        if self.show_tool(Panel::EInvoice) {
            self.einvoice.tab = Tab::Validate;
        }
        self.validate_now();
    }

    /// F8 asked for the validation of an invoice: the tool waits for it.
    pub(crate) fn invoice_validation_asked(&mut self, key: Key) {
        self.einvoice.waiting = Some(key);
    }

    /// A validation of document `id` at `version` arrived, with the report of its invoice rules when it is an invoice. Called for every
    /// validation, whatever is shown.
    pub(crate) fn invoice_validated(&mut self, id: u64, version: u64, report: Option<Box<Report>>) {
        let waited = self.einvoice.waiting.is_some_and(|(doc, v)| doc == id && version >= v);
        if waited {
            self.einvoice.waiting = None;
        }
        if let Some(report) = report {
            self.einvoice.report = Some(((id, version), report));
            self.workbench.set_attention(Panel::EInvoice);
        }
    }

    /// Work out the overview on a thread.
    fn start_reading(&mut self, key: Key) {
        let Some(doc) = self.session.active_document() else { return };
        let text = doc.editor().text();
        if text.len() > MAX_BYTES {
            let limit = (MAX_BYTES / (1024 * 1024)).to_string();
            self.einvoice.model.shown = Some((key, Err(fmt(tl!("The document is larger than {limit} MB."), &[("limit", &limit)]))));
            return;
        }
        let serial = self.next_http_serial();
        let started = self.spawn_http(move || {
            let result =
                xmlcraft_engine::guard(|| Reading { detection: xmlcraft_einvoice::detect(&text), invoice: xmlcraft_einvoice::model::read(&text) })
                    .map(Box::new)
                    .map_err(|_| tl!("Reading the invoice failed (a bug); nothing was changed.").to_owned());
            Outcome::InvoiceReading { serial, result }
        });
        match started {
            Ok(()) => self.einvoice.model.waiting = Some((serial, key)),
            Err(why) => self.einvoice.model.shown = Some((key, Err(why))),
        }
    }

    /// The answer of an overview thread, whatever is shown. An answer for an older request is dropped.
    pub(crate) fn invoice_read(&mut self, serial: u64, result: Result<Box<Reading>, String>) {
        let model = &mut self.einvoice.model;
        let Some((_, key)) = model.waiting.take_if(|(s, _)| *s == serial) else { return };
        model.shown = Some((key, result.map(|r| *r)));
    }

    /// The PDF whose pages are kept, chosen with "Choose…".
    pub(crate) fn picked_invoice_own(&mut self, path: &Path) {
        let form = &mut self.einvoice.pdf;
        // `rechnung.xml` suggests `rechnung.pdf`, which is often the very file chosen here: that one is never written over.
        if same_file(path, Path::new(form.out.trim())) {
            form.out = beside(path);
            form.confirm = None;
        }
        form.own = Some(path.to_path_buf());
        form.from = PagesFrom::Own;
    }

    /// The XML of the document shown was just made from the pages of `source`: the PDF tab starts with those pages.
    pub(crate) fn invoice_made_from(&mut self, source: &Path) {
        let Some(doc) = self.session.active_document() else { return };
        let id = doc.id();
        let form = &mut self.einvoice.pdf;
        form.out = beside(source);
        form.out_for = Some(id);
        form.confirm = None;
        form.from = PagesFrom::Own;
        form.own = Some(source.to_path_buf());
    }

    /// A template file chosen with "Choose…".
    pub(crate) fn picked_invoice_template(&mut self, path: &Path) {
        self.einvoice.pdf.template_file = Some(path.to_path_buf());
        self.einvoice.pdf.template = Template::File;
    }

    /// Where the PDF goes, chosen with the save panel (which asked about a file that is there).
    pub(crate) fn picked_invoice_logo(&mut self, path: &Path) {
        match path.to_str() {
            Some(path) => self.einvoice.pdf.branding.logo = Some(path.to_owned()),
            None => self.status = tl!("The logo's path is not text that can be kept.").to_owned(),
        }
    }

    pub(crate) fn picked_invoice_out(&mut self, path: &Path) {
        self.einvoice.pdf.out = path.to_string_lossy().into_owned();
        self.einvoice.pdf.confirm = None;
    }

    /// Make the hybrid PDF with the form; `replace`: the person said a file that is there may be replaced.
    fn make_pdf(&mut self, replace: bool) {
        let out_text = self.einvoice.pdf.out.trim().to_owned();
        if out_text.is_empty() {
            self.einvoice.pdf.confirm = None;
            self.status = tl!("Give the PDF to write.").to_owned();
            return;
        }
        let out = PathBuf::from(out_text);
        let Some(doc) = self.session.active_document() else { return };
        let key = (doc.id(), doc.editor().version());
        let itself = doc.path().is_some_and(|p| p == out);
        let lossy = doc.is_lossy();
        // The XML embedded: the document's text in its encoding (for a file that was not edited, its bytes as they are on disk).
        let bytes = doc.to_bytes().map_err(|e| e.to_string());
        let text = doc.editor().text();
        let choice = self.einvoice.pdf.choice();
        let refused = if itself {
            Some(tl!("That is the document itself: choose another file.").to_owned())
        } else if lossy {
            Some(tl!("The document has bytes that are not valid in its encoding; it would not be embedded unchanged.").to_owned())
        } else if choice.from == PagesFrom::Template && choice.template == Template::File && choice.template_file.is_none() {
            Some(tl!("Choose a template file, or one of the built-in templates.").to_owned())
        } else if choice.from == PagesFrom::Own && choice.own.is_none() {
            Some(tl!("Choose the PDF whose pages to keep, or make them from a template.").to_owned())
        } else if choice.own.as_deref().is_some_and(|own| same_file(own, &out)) {
            Some(tl!("That is the PDF whose pages are kept: choose another file.").to_owned())
        } else {
            None
        };
        if let Some(why) = refused {
            self.einvoice.pdf.result = Some((key, Err(why)));
            return;
        }
        if !replace && out.exists() {
            self.einvoice.pdf.confirm = Some(out);
            return;
        }
        self.einvoice.pdf.confirm = None;
        let bytes = match bytes {
            Ok(b) => b,
            Err(why) => {
                self.einvoice.pdf.result = Some((key, Err(fmt(tl!("The XML cannot be written in its encoding: {why}"), &[("why", &why)]))));
                return;
            }
        };
        let serial = self.next_http_serial();
        let started = self.spawn_http(move || {
            let result = xmlcraft_engine::guard(|| pdf::render(&text, &bytes, &choice, &out, replace))
                .unwrap_or_else(|_| Err(tl!("Making the PDF failed (a bug); nothing was written.").to_owned()));
            Outcome::InvoicePdf { serial, result: Box::new(result) }
        });
        match started {
            Ok(()) => {
                self.einvoice.pdf.waiting = Some((serial, key));
                self.einvoice.pdf.result = None;
            }
            Err(why) => self.einvoice.pdf.result = Some((key, Err(why))),
        }
    }

    /// The preview to make this frame, when the form or the text changed and has stood still for a moment.
    fn invoice_preview_wanted(&mut self, ctx: &egui::Context, key: Key) -> Option<(Key, Choice)> {
        let now = ctx.input(|i| i.time);
        let form = &mut self.einvoice.pdf;
        let wanted = (key, form.choice());
        if form.live.wanted.as_ref() != Some(&wanted) {
            form.live.wanted = Some(wanted.clone());
            // (Typing in the footer makes no PDF for every letter.)
            form.live.due = now + PREVIEW_WAIT;
        }
        let shown = form.live.shown.as_ref().is_some_and(|(of, _)| *of == wanted);
        let unfinished = match wanted.1.from {
            PagesFrom::Template => wanted.1.template == Template::File && wanted.1.template_file.is_none(),
            PagesFrom::Own => wanted.1.own.is_none(),
        };
        if shown || form.live.waiting.is_some() || unfinished {
            return None;
        }
        if now < form.live.due {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(form.live.due - now));
            return None;
        }
        Some(wanted)
    }

    /// Make the preview on a thread.
    fn start_invoice_preview(&mut self, wanted: (Key, Choice)) {
        let Some(doc) = self.session.active_document() else { return };
        let text = doc.editor().text();
        let bytes = doc.to_bytes().map_err(|e| e.to_string());
        let serial = self.next_http_serial();
        let choice = wanted.1.clone();
        // (The pages of a PDF of one's own are read, which takes a deep stack.)
        let started = self.spawn_worker("invoice-preview", Some(xmlcraft_pdf_render::STACK_BYTES), move || {
            let result = bytes.and_then(|bytes| {
                xmlcraft_engine::guard(|| pdf::preview(&text, &bytes, &choice))
                    .unwrap_or_else(|_| Err(tl!("Making the preview failed (a bug).").to_owned()))
            });
            Outcome::InvoicePreview { serial, result: Box::new(result) }
        });
        let live = &mut self.einvoice.pdf.live;
        match started {
            Ok(()) => live.waiting = Some((serial, wanted)),
            Err(why) => live.shown = Some((wanted, Err(why))),
        }
    }

    /// The answer of a preview thread.
    pub(crate) fn invoice_previewed(&mut self, serial: u64, result: PreviewResult) {
        let live = &mut self.einvoice.pdf.live;
        let Some((_, of)) = live.waiting.take_if(|(s, _)| *s == serial) else { return };
        live.shown = Some((of, result.map(|p| Page { pdf: Arc::new(p.pdf), warnings: p.warnings, own: p.own.map(Arc::new) })));
    }

    /// The answer of a rendering thread, whatever is shown.
    pub(crate) fn invoice_pdf_made(&mut self, serial: u64, result: Result<Made, String>) {
        let Some((_, key)) = self.einvoice.pdf.waiting.take_if(|(s, _)| *s == serial) else { return };
        let open = match &result {
            Ok(made) if self.einvoice.pdf.open_result => Some(made.path.clone()),
            _ => None,
        };
        if let Ok(made) = &result {
            self.status = fmt(tl!("Wrote {path}"), &[("path", &made.path.display().to_string())]);
            // The person asked for the PDF: its pages come up, if that invoice is still the one shown.
            self.einvoice.preview.source = Source::Made;
            if self.einvoice.tab == Tab::Pdf && self.session.active_document().is_some_and(|d| d.id() == key.0) {
                self.einvoice.tab = Tab::Pages;
            }
        }
        self.einvoice.pdf.result = Some((key, result));
        self.workbench.set_attention(Panel::EInvoice);
        if let Some(path) = open {
            self.open_path(&path);
        }
    }

    /// Save the XML of the document being shown (a PDF's embedded invoice) as a file of its own.
    pub(crate) fn save_invoice_xml(&mut self, path: &Path) {
        let Some(doc) = self.session.active_document() else { return };
        let written =
            doc.to_bytes().map_err(|e| e.to_string()).and_then(|bytes| xmlcraft_platform::files::write_file(path, &bytes).map_err(|e| e.to_string()));
        self.status = match written {
            Ok(written) => match written.not_flushed {
                None => fmt(tl!("Saved the XML as {path}"), &[("path", &path.display().to_string())]),
                Some(warning) => warning,
            },
            Err(why) => fmt(tl!("The XML was not saved: {why}"), &[("why", &why)]),
        };
    }
}

/// Whether the two paths name one file.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
}

/// What a frame of the tool asked for.
#[derive(Default)]
struct Asked {
    jump: Option<Range<usize>>,
    validate: bool,
    make: Option<bool>,
    pick_template: bool,
    pick_out: bool,
    save_xml: bool,
    copy: Option<String>,
    show_pages: bool,
    /// Back to the PDF tab.
    show_details: bool,
    /// Choose the PDF to compare with.
    pick_check_pdf: bool,
    pick_logo: bool,
    /// Choose the PDF whose pages are kept, or compare it value by value.
    pick_own: bool,
    compare_own: bool,
    /// A page of the preview to draw.
    draw_live: Option<einvoice_pages::Draw>,
    /// Ask a model for a second opinion on the PDF.
    second_opinion: bool,
    draw: Option<einvoice_pages::Draw>,
}

/// What the PDF tab knows of the document.
struct DocFacts {
    name: String,
    path: Option<PathBuf>,
    /// For a PDF document: the embedded file, its relationship, its size and the size of the PDF.
    pdf: Option<(String, Option<String>, usize, usize)>,
    /// The PDF the document came from, whose pages the Pages tab shows.
    file: Option<Arc<Vec<u8>>>,
    /// The text differs from what was saved.
    dirty: bool,
}

/// The body of the E-Rechnung panel.
/// The two ways to an invoice when there is none to work on.
fn starting(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 8)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if kit::pill(ui, kit::PillKind::Primary, Some("receipt-text"), tl!("New E-Invoice…")).clicked() {
                app.new_invoice();
            }
            if kit::pill(ui, kit::PillKind::Secondary, Some("file-text"), tl!("From a PDF…")).clicked() {
                app.pick_invoice_read(ui.ctx());
            }
        });
    });
}

pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let bound = tools::bound(app);
    let invoice = app.active_bar_kind(ui.ctx()) == Some(crate::bar_actions::BarKind::Invoice);
    let facts = app.session.active_document().map(|d| DocFacts {
        name: d.name().to_owned(),
        path: d.path().map(Path::to_path_buf),
        pdf: d.pdf_embedded().map(|e| (e.name.to_owned(), e.relationship.map(str::to_owned), e.xml_bytes, e.pdf_bytes)),
        file: d.pdf_file(),
        dirty: d.is_dirty(),
    });
    let key = app.session.active_document().map(|d| (d.id(), d.editor().version()));
    let (Some(bound), Some(key), Some(facts)) = (bound, key, facts) else {
        kit::tool_body(ui, false, |ui| {
            tools::needs(
                ui,
                tl!("E-Rechnung needs an invoice"),
                tl!("Open an XRechnung, ZUGFeRD / Factur-X, Peppol, UBL or CII invoice, or a PDF that carries one."),
            );
            starting(ui, app);
        });
        return;
    };
    if !invoice {
        kit::tool_body(ui, false, |ui| {
            tools::bound_line(ui, &bound.name);
            tools::needs(
                ui,
                tl!("This document is no e-invoice"),
                tl!("E-Rechnung works on UBL and CII invoices and credit notes, FatturaPA, and PDFs that carry one."),
            );
            starting(ui, app);
        });
        return;
    }
    // A new document gets its own suggestion of where its PDF goes.
    if app.einvoice.pdf.out_for != Some(key.0) {
        app.einvoice.pdf.out_for = Some(key.0);
        app.einvoice.pdf.from = PagesFrom::Template;
        app.einvoice.pdf.own = None;
        app.einvoice.pdf.out = suggested_out(facts.path.as_deref(), &facts.name);
        app.einvoice.pdf.confirm = None;
    }
    // The overview: a new text starts the wait for a quiet moment; when it is over, the thread starts.
    let now = ui.input(|i| i.time);
    let model = &mut app.einvoice.model;
    if model.key != Some(key) {
        model.key = Some(key);
        model.due = Some(now + DEBOUNCE);
    }
    if let Some(due) = model.due {
        if now >= due && model.waiting.is_none() {
            model.due = None;
            app.start_reading(key);
        } else if now < due {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(due - now));
        }
    }
    let mut asked = Asked::default();
    let tab = app.einvoice.tab;
    let footer = match tab {
        Tab::Overview | Tab::Pages | Tab::Check => None,
        Tab::Validate => Some((tl!("Validate invoice"), "receipt-text", app.einvoice.waiting.is_none(), tl!("The invoice is being validated."))),
        Tab::Pdf => Some((tl!("Make hybrid PDF"), "file-text", app.einvoice.pdf.waiting.is_none(), tl!("The PDF is being made."))),
    };
    if let Some((label, icon, enabled, why_not)) = footer
        && kit::tool_footer(ui, label, Some(icon), enabled, why_not)
    {
        match tab {
            Tab::Validate => asked.validate = true,
            _ => asked.make = Some(false),
        }
    }
    if tab == Tab::Check
        && let Some((invoice, pdf)) = against::wanted(&app.einvoice, key, &facts)
    {
        app.start_invoice_check(key, invoice, pdf);
    }
    if tab == Tab::Pdf
        && let Some(wanted) = app.invoice_preview_wanted(ui.ctx(), key)
    {
        app.start_invoice_preview(wanted);
    }
    let tool = &mut app.einvoice;
    kit::tool_body(ui, false, |ui| {
        tools::bound_line(ui, &bound.name);
        ui.add_space(kit::GAP);
        // Five tabs: closer together in a narrow window rather than cut off.
        kit::segmented_fit(
            ui,
            &mut tool.tab,
            &[
                (Tab::Overview, tl!("Overview")),
                (Tab::Validate, tl!("Validate")),
                (Tab::Pdf, tl!("PDF")),
                (Tab::Pages, tl!("Pages")),
                (Tab::Check, tl!("PDF check")),
            ],
        );
        ui.add_space(kit::GAP);
        match tool.tab {
            Tab::Overview => overview::overview(ui, tool, key, &mut asked),
            Tab::Validate => validate::validate(ui, tool, key, &facts.name, &mut asked),
            Tab::Pdf => pdf::pdf(ui, tool, key, &facts, &mut asked),
            Tab::Pages => {
                tool.preview.unmark();
                pdf::pages(ui, tool, key, &facts, &mut asked);
            }
            Tab::Check => against::show(ui, tool, key, &facts, &mut asked),
        }
    });
    if let Some(range) = asked.jump {
        app.jump_to(range);
    }
    if asked.validate {
        app.validate_now();
    }
    if let Some(replace) = asked.make {
        app.make_pdf(replace);
    }
    if asked.pick_check_pdf {
        app.pick_invoice_check_pdf(ui.ctx());
    }
    if asked.second_opinion {
        app.second_opinion_with_ai();
    }
    if asked.pick_template {
        app.pick_invoice_template(ui.ctx());
    }
    if asked.pick_out {
        let suggested = Path::new(app.einvoice.pdf.out.trim()).to_path_buf();
        app.pick_invoice_out(ui.ctx(), &suggested);
    }
    if asked.save_xml {
        app.pick_invoice_xml(ui.ctx());
    }
    if asked.show_pages {
        app.einvoice.tab = Tab::Pages;
    }
    if asked.show_details {
        app.einvoice.tab = Tab::Pdf;
    }
    if let Some(draw) = asked.draw {
        app.draw_pdf_page(draw);
    }
    if let Some(draw) = asked.draw_live {
        app.draw_preview_page(draw);
    }
    if asked.pick_logo {
        app.pick_invoice_logo(ui.ctx());
    }
    if asked.pick_own {
        app.pick_invoice_own(ui.ctx());
    }
    if asked.compare_own
        && let Some(own) = app.einvoice.pdf.own.clone()
    {
        app.picked_invoice_check_pdf(&own);
        app.einvoice.tab = Tab::Check;
    }
    if let Some(text) = asked.copy {
        ui.ctx().copy_text(text);
        app.status = tl!("Copied the validation report").to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pdf_goes_beside_the_document_and_a_pdf_is_not_written_over() {
        assert_eq!(suggested_out(Some(Path::new("/w/rechnung.xml")), "rechnung.xml"), Path::new("/w").join("rechnung.pdf").to_string_lossy());
        assert_eq!(suggested_out(Some(Path::new("/w/r.PDF")), "r.PDF"), Path::new("/w").join("r-hybrid.pdf").to_string_lossy());
        assert_eq!(suggested_out(None, "Untitled-1"), "Untitled-1.pdf");
        assert_eq!(suggested_out(None, "a.b.xml"), "a.b.pdf");
    }

    #[test]
    fn the_filter_looks_at_the_rule_and_the_message_in_any_case() {
        assert!(admits("", None, "x"));
        assert!(admits("br-co", Some("BR-CO-15"), "x"));
        assert!(admits("TOTAL", Some("BR-CO-15"), "Invoice total amount"));
        assert!(!admits("BR-DE", Some("BR-CO-15"), "Invoice total amount"));
        assert!(admits("  ", Some("A"), ""), "white space is no filter");
    }

    #[test]
    fn a_value_is_one_line_of_bounded_length_and_an_amount_has_its_currency() {
        assert_eq!(shown("a\nb"), "a b");
        let long = shown(&"é".repeat(VALUE_CHARS + 5));
        assert!(long.ends_with('…') && long.chars().count() == VALUE_CHARS + 1);
        let amount = Field {
            text: "119.00".into(),
            range: 0..6,
            decimal: xmlcraft_einvoice::model::Decimal::parse("119.00"),
            date: None,
            unit: Some("EUR".into()),
        };
        assert_eq!(field_text(&amount), "119.00 EUR");
        let id = Field { text: "RE-1".into(), range: 0..4, decimal: None, date: None, unit: Some("0088".into()) };
        assert_eq!(field_text(&id), "RE-1", "a scheme is not a unit");
    }

    #[test]
    fn the_report_text_names_every_stage_and_finding() {
        let text = include_str!("../../../einvoice/tests/fixtures/xrechnung-ubl.xml").replace(
            "<cbc:PayableAmount currencyID=\"EUR\">119.00</cbc:PayableAmount>",
            "<cbc:PayableAmount currencyID=\"EUR\">118.00</cbc:PayableAmount>",
        );
        let report = xmlcraft_engine::einvoice::einvoice_validate(&text, "", None, 100).expect("no panic");
        let out = report_text("r.xml", &report);
        assert!(out.starts_with("E-invoice validation of r.xml"), "{out}");
        for word in ["Well-formed: passed", "XSD: passed", "EN 16931: ", "CIUS (XRechnung)", "Not valid."] {
            assert!(out.contains(word), "{word}: {out}");
        }
        assert!(report.findings.iter().all(|f| f.rule.as_deref().is_none_or(|r| out.contains(r))), "{out}");
    }
}
