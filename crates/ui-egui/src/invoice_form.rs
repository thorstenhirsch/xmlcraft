//! New E-Invoice: a form for the terms of an invoice, empty or read by a model from a PDF. Beside the form the pages of that PDF,
//! and at each value whether the pages have it. The sums are computed from the lines (never typed, never taken from a model), the
//! rules are checked as the terms change, and the XML opens as a new document.

mod fields;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use xmlcraft_ai::{AiError, Progress, Prompt};
use xmlcraft_einvoice::write::DraftTotals;
use xmlcraft_engine::ai::read_invoice::{self, Reading};
use xmlcraft_engine::invoice_check::{Check, Place, Row, Status};
use xmlcraft_pdf_render::text::DocumentText;
use xmlcraft_pdf_render::{Request, Scale};

use self::fields::{CHARGE, Charge, Fields, INVOICE, Kind, LINE, PARTY, PAYMENT, Spec, Terms, check_path};
use crate::ai::Job;
use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, icons, widgets};

/// How long the terms are left alone before they are worked out again, in seconds.
const DEBOUNCE: f64 = 0.35;
/// The most pages that are shown, and how wide their pictures are, in pixels.
const PAGES_SHOWN: usize = 8;
const PICTURE_WIDTH: u32 = 900;
/// Narrower than this, the pages are above the form and not beside it.
const BESIDE: f32 = 820.0;
/// The height of the sums that stay below the form.
const SUMMARY_HEIGHT: f32 = 44.0;
/// How wide the form is without a PDF beside it.
const ALONE: f32 = 880.0;
/// The most findings and lines that are shown.
const FINDINGS_SHOWN: usize = 8;
const LINES_SHOWN: usize = 200;

/// What was read of the PDF.
struct Loaded {
    document: Arc<DocumentText>,
    /// The pages without text, for a model that reads pictures.
    pictures: Arc<Vec<(usize, Vec<u8>)>>,
    images: Vec<egui::ColorImage>,
    textures: Vec<Option<egui::TextureHandle>>,
}

struct Source {
    path: PathBuf,
    loading: Option<Job<Result<Loaded, String>>>,
    loaded: Option<Result<Loaded, String>>,
    page: usize,
    mark: Option<Place>,
    /// The mark is to be scrolled into view.
    reveal: bool,
}

/// What a model was asked for, and what came of it.
#[derive(Default)]
enum Ai {
    #[default]
    Idle,
    /// The free gateway is about to be sent something.
    Consent,
    Asking(Job<Result<Reading, AiError>>),
    Read {
        unsure: Vec<String>,
        model: String,
        sent: String,
    },
    Failed(String),
}

/// The invoice the terms make.
struct Written {
    xml: String,
    totals: DraftTotals,
    /// Its values held against the pages, where there are any.
    check: Option<Check>,
    valid: bool,
    findings: Vec<String>,
}

#[derive(Default)]
pub(crate) struct InvoiceForm {
    fields: Fields,
    source: Option<Source>,
    ai: Ai,
    made: Option<Result<Written, String>>,
    working: Option<Job<Result<Written, String>>>,
    /// When the terms last changed (egui time), until they are worked out again.
    changed: Option<f64>,
    stale: bool,
    /// "Always allow, don't ask again", as it is ticked.
    remember: bool,
    /// The sections whose further fields are shown.
    more: BTreeSet<&'static str>,
    /// What keeps the invoice from passing is to be scrolled into view.
    reveal_rules: bool,
}

/// What a click in the dialog asks for.
enum Act {
    Nothing,
    Read,
    Send,
    NotNow,
    Show(Place),
    Turn(usize),
    Settings,
}

fn load(path: &Path, watch: &crate::ai::Watch) -> Result<Loaded, String> {
    let bytes = Arc::new(xmlcraft_platform::files::read_file(path).map_err(|e| e.to_string())?.bytes);
    let (document, pictures) = read_invoice::pages(&bytes, &watch.stop)?;
    let images = (0..document.pages.len().min(PAGES_SHOWN))
        .filter_map(|page| {
            let drawn = xmlcraft_pdf_render::render(bytes.clone(), &Request::new(page, Scale::Width(PICTURE_WIDTH)), watch.stop.clone()).ok()?;
            let size = [usize::try_from(drawn.width).ok()?, usize::try_from(drawn.height).ok()?];
            (drawn.rgba.len() == size[0].checked_mul(size[1])?.checked_mul(4)?).then(|| egui::ColorImage::from_rgba_unmultiplied(size, &drawn.rgba))
        })
        .collect::<Vec<_>>();
    let textures = images.iter().map(|_| None).collect();
    Ok(Loaded { document: Arc::new(document), pictures: Arc::new(pictures), images, textures })
}

/// What the terms make, or why they make no invoice.
fn work_out(terms: &serde_json::Value, document: Option<&DocumentText>) -> Result<Written, String> {
    let draft = xmlcraft_engine::einvoice_draft::draft_from_json(terms)?;
    let (xml, totals, check) = match document {
        Some(document) => {
            let made = read_invoice::against_pages(&draft, document)?;
            (made.xml, made.totals, Some(made.check))
        }
        None => {
            let xml = xmlcraft_einvoice::write::cii(&draft).map_err(|e| e.to_string())?;
            let totals = xmlcraft_einvoice::write::totals(&draft).map_err(|e| e.to_string())?;
            (xml, totals, None)
        }
    };
    let report = xmlcraft_engine::einvoice::einvoice_validate(&xml, "invoice.xml", None, FINDINGS_SHOWN)?;
    let findings =
        report.findings.iter().map(|f| f.rule.as_ref().map_or_else(|| f.message.clone(), |rule| format!("{rule}: {}", f.message))).collect();
    Ok(Written { valid: report.valid(), findings, xml, totals, check })
}

impl InvoiceForm {
    fn state(&self) -> serde_json::Value {
        let ai = match &self.ai {
            Ai::Idle => "idle",
            Ai::Consent => "consent",
            Ai::Asking(_) => "asking",
            Ai::Read { .. } => "read",
            Ai::Failed(_) => "failed",
        };
        serde_json::json!({
            "source": self.source.as_ref().map(|s| s.path.display().to_string()),
            "loading": self.source.as_ref().is_some_and(|s| s.loading.is_some()),
            "ai": ai,
            "worked_out": self.changed.is_none() && self.working.is_none() && !self.stale,
            "valid": self.made.as_ref().and_then(|m| m.as_ref().ok()).map(|w| w.valid),
            "terms": self.fields.json(),
        })
    }

    /// The row of the check for the term `key` of `group`.
    fn row(&self, group: &str, key: &str) -> Option<&Row> {
        let wanted = check_path(group, key);
        self.made.as_ref()?.as_ref().ok()?.check.as_ref()?.rows.iter().find(|r| r.path == wanted)
    }

    fn unsure(&self, group: &str, key: &str) -> bool {
        let name = if group.is_empty() { key.to_owned() } else { format!("{group}.{key}") };
        matches!(&self.ai, Ai::Read { unsure, .. } if unsure.contains(&name))
    }

    /// Take what the threads have brought, and start the next working out when the terms have been left alone.
    fn advance(&mut self, ctx: &egui::Context, repaint: Option<egui::Context>) {
        let now = ctx.input(|i| i.time);
        if let Some(source) = &mut self.source
            && let Some(result) = source.loading.as_ref().and_then(Job::poll)
        {
            source.loading = None;
            source.loaded = Some(result.unwrap_or_else(|()| Err(tl!("Reading the PDF failed. This is a bug.").to_owned())));
            self.stale = true;
        }
        if let Ai::Asking(job) = &self.ai
            && let Some(result) = job.poll()
        {
            self.ai = match result {
                Ok(Ok(reading)) => {
                    let xrechnung = self.fields.xrechnung;
                    self.fields = Fields::of(&reading.terms);
                    self.fields.xrechnung |= xrechnung;
                    self.stale = true;
                    Ai::Read { unsure: reading.unsure, model: reading.model, sent: reading.sent }
                }
                Ok(Err(e)) => Ai::Failed(e.to_string()),
                Err(()) => Ai::Failed(tl!("Asking failed. This is a bug; nothing was changed.").to_owned()),
            };
        }
        if let Some(result) = self.working.as_ref().and_then(Job::poll) {
            self.working = None;
            self.made = Some(result.unwrap_or_else(|()| Err(tl!("The invoice could not be worked out. This is a bug.").to_owned())));
        }
        let quiet = self.changed.is_none_or(|at| now >= at + DEBOUNCE);
        if (self.stale || self.changed.is_some()) && quiet && self.working.is_none() {
            self.stale = false;
            self.changed = None;
            let terms = self.fields.json();
            let document = self.source.as_ref().and_then(|s| s.loaded.as_ref()?.as_ref().ok()).map(|l| l.document.clone());
            self.working = Some(Job::start(repaint, move |_| work_out(&terms, document.as_deref())));
        } else if let Some(at) = self.changed {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((at + DEBOUNCE - now).max(0.0)));
        }
    }
}

/// The mark beside a term: what the pages say of it, or that the model was not sure.
fn mark(ui: &mut egui::Ui, form: &InvoiceForm, group: &str, key: &str, act: &mut Act) {
    let t = Tokens::get(ui.ctx());
    let row = form.row(group, key);
    let (warn, good) = (kit::tone_colors(&t, Tone::Warn).0, kit::tone_colors(&t, Tone::Good).0);
    let (icon, color, said) = match row.map(|r| r.status) {
        Some(Status::Found) if form.unsure(group, key) => ("circle-help", warn, tl!("On the page, but the model was not sure of it").to_owned()),
        Some(Status::Found) => ("circle-check", good, tl!("On the page").to_owned()),
        Some(Status::Different) => {
            let has = row.and_then(|r| r.page_value.clone()).unwrap_or_default();
            ("triangle-alert", warn, fmt(tl!("The page has {value}"), &[("value", &has)]))
        }
        Some(Status::Missing) => ("triangle-alert", warn, tl!("Not found on the pages: check it").to_owned()),
        None if form.unsure(group, key) => ("circle-help", warn, tl!("The model was not sure of this").to_owned()),
        None => return,
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    icons::paint(ui, rect, icon, 14.0, color);
    widgets::name_for_assistive_technology(ui, &response, &said);
    let place = row.and_then(|r| r.place);
    if response.on_hover_text(&said).clicked()
        && let Some(place) = place
    {
        *act = Act::Show(place);
    }
}

/// The group of terms being drawn: its name for the checks, what it is called, and where its terms are.
struct At<'a> {
    path: &'a str,
    owner: &'a str,
    terms: fn(&mut Fields, usize) -> &mut Terms,
    index: usize,
}

/// The field of one term: its label, the text and the mark.
fn field(ui: &mut egui::Ui, form: &mut InvoiceForm, at: &At, spec: &Spec, width: f32, act: &mut Act) {
    let t = Tokens::get(ui.ctx());
    let label = fields::label(spec);
    let name = if at.owner.is_empty() { label.to_owned() } else { fmt(tl!("{owner}: {field}"), &[("owner", at.owner), ("field", label)]) };
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label).font(theme::regular(11.5)).color(t.text_muted));
            mark(ui, form, at.path, spec.key, act);
        });
        let mut text = (at.terms)(&mut form.fields, at.index).get(spec.key).cloned().unwrap_or_default();
        let edit =
            if spec.kind == Kind::Lines { egui::TextEdit::multiline(&mut text).desired_rows(1) } else { egui::TextEdit::singleline(&mut text) };
        // The margin of a text field comes on top of the width asked for.
        let response =
            ui.add(edit.margin(egui::Margin::symmetric(4, 2)).desired_width(width - 8.0).align(egui::Align2::LEFT_CENTER).hint_text(tl!(spec.hint)));
        widgets::name_for_assistive_technology(ui, &response, &name);
        if response.changed() {
            (at.terms)(&mut form.fields, at.index).insert(spec.key.to_owned(), text);
            form.changed = Some(ui.input(|i| i.time));
        }
    });
}

/// The fields of one group, side by side as the width allows.
fn group(ui: &mut egui::Ui, form: &mut InvoiceForm, id: &'static str, at: &At, specs: &[Spec], act: &mut Act) {
    let shown_more = form.more.contains(id);
    let columns: u8 = if ui.available_width() >= 520.0 {
        3
    } else if ui.available_width() >= 330.0 {
        2
    } else {
        1
    };
    let gap = 8.0;
    let width = ((ui.available_width() - f32::from(columns - 1) * gap) / f32::from(columns)).floor() - 2.0;
    let terms = (at.terms)(&mut form.fields, at.index).clone();
    let visible: Vec<&Spec> = specs
        .iter()
        .filter(|spec| !spec.more || shown_more || terms.get(spec.key).is_some_and(|v| !v.is_empty()) || form.unsure(at.path, spec.key))
        .collect();
    // Rows are made here: a wrapping layout places a column whatever its width.
    for row in visible.chunks(usize::from(columns)) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for spec in row {
                field(ui, form, at, spec, width, act);
            }
        });
    }
    if specs.iter().any(|s| s.more) {
        let label = if shown_more { tl!("Fewer fields") } else { tl!("More fields") };
        let color = Tokens::get(ui.ctx()).accent_text;
        let response = ui.add(egui::Button::new(egui::RichText::new(label).font(theme::medium(11.5)).color(color)).frame(false));
        let of = if at.owner.is_empty() { tl!("Invoice") } else { at.owner };
        widgets::name_for_assistive_technology(ui, &response, &fmt(tl!("{owner}: {field}"), &[("owner", of), ("field", label)]));
        if response.clicked() && !form.more.remove(id) {
            form.more.insert(id);
        }
    }
}

fn line_terms(fields: &mut Fields, index: usize) -> &mut Terms {
    if fields.lines.len() <= index {
        fields.lines.resize_with(index.saturating_add(1), Terms::new);
    }
    // In range: made long enough above (`index` counts the lines, which are few).
    &mut fields.lines[index]
}

fn charge_terms(fields: &mut Fields, index: usize) -> &mut Terms {
    if fields.charges.len() <= index {
        fields.charges.resize_with(index.saturating_add(1), Charge::default);
    }
    // In range: made long enough above.
    &mut fields.charges[index].terms
}

/// The whole form.
fn form_ui(ui: &mut egui::Ui, form: &mut InvoiceForm, act: &mut Act) {
    kit::section(ui, tl!("Invoice"), |ui| {
        let changed = kit::segmented_fit(ui, &mut form.fields.xrechnung, &[(false, "EN 16931"), (true, "XRechnung")]);
        if changed {
            form.stale = true;
        }
        ui.add_space(4.0);
        group(ui, form, "invoice", &At { path: "", owner: "", terms: |f, _| &mut f.invoice, index: 0 }, INVOICE, act);
    });
    for (id, title, terms) in [
        ("seller", tl!("Seller"), (|f: &mut Fields, _: usize| &mut f.seller) as fn(&mut Fields, usize) -> &mut Terms),
        ("buyer", tl!("Buyer"), |f: &mut Fields, _: usize| &mut f.buyer),
    ] {
        kit::section(ui, title, |ui| group(ui, form, id, &At { path: id, owner: title, terms, index: 0 }, PARTY, act));
    }
    kit::section(ui, tl!("Lines"), |ui| {
        let mut remove = None;
        for index in 0..form.fields.lines.len().min(LINES_SHOWN) {
            let t = Tokens::get(ui.ctx());
            let owner = fmt(tl!("Line {number}"), &[("number", &(index + 1).to_string())]);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&owner).font(theme::semibold(12.0)).color(t.text));
                if icons::button(ui, "trash-2", 22.0, false, &fmt(tl!("Remove {what}"), &[("what", &owner)])).clicked() {
                    remove = Some(index);
                }
            });
            let path = format!("lines.{}", index + 1);
            ui.push_id(("line", index), |ui| group(ui, form, "line", &At { path: &path, owner: &owner, terms: line_terms, index }, LINE, act));
            ui.add_space(4.0);
        }
        if let Some(index) = remove.filter(|i| *i < form.fields.lines.len()) {
            form.fields.lines.remove(index);
            form.stale = true;
        }
        if form.fields.lines.len() < LINES_SHOWN && kit::pill(ui, PillKind::Secondary, Some("plus"), tl!("Add line")).clicked() {
            form.fields.lines.push(Terms::new());
            form.stale = true;
        }
    });
    kit::section(ui, tl!("Discounts and surcharges"), |ui| {
        let mut remove = None;
        for index in 0..form.fields.charges.len().min(LINES_SHOWN) {
            let owner = fmt(tl!("Adjustment {number}"), &[("number", &(index + 1).to_string())]);
            ui.horizontal(|ui| {
                if let Some(charge) = form.fields.charges.get_mut(index)
                    && kit::segmented_fit(ui, &mut charge.adds, &[(false, tl!("Discount")), (true, tl!("Surcharge"))])
                {
                    form.stale = true;
                }
                if icons::button(ui, "trash-2", 22.0, false, &fmt(tl!("Remove {what}"), &[("what", &owner)])).clicked() {
                    remove = Some(index);
                }
            });
            let path = format!("charges.{}", index + 1);
            ui.push_id(("charge", index), |ui| {
                group(ui, form, "charge", &At { path: &path, owner: &owner, terms: charge_terms, index }, CHARGE, act)
            });
        }
        if let Some(index) = remove.filter(|i| *i < form.fields.charges.len()) {
            form.fields.charges.remove(index);
            form.stale = true;
        }
        if form.fields.charges.len() < LINES_SHOWN && kit::pill(ui, PillKind::Secondary, Some("plus"), tl!("Add discount or surcharge")).clicked() {
            form.fields.charges.push(Charge::default());
            form.stale = true;
        }
    });
    kit::section(ui, tl!("Payment"), |ui| {
        group(ui, form, "payment", &At { path: "payment", owner: tl!("Payment"), terms: |f, _| &mut f.payment, index: 0 }, PAYMENT, act);
    });
    rules(ui, form);
}

/// The computed sums, each held against the pages, and whether the rules are met. It stays below the form.
fn summary(ui: &mut egui::Ui, form: &mut InvoiceForm, act: &mut Act) {
    let t = Tokens::get(ui.ctx());
    ui.add_space(8.0);
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0, t.divider));
    ui.add_space(8.0);
    let currency = form.fields.invoice.get("currency").map(|c| c.trim()).filter(|c| !c.is_empty()).unwrap_or("EUR").to_owned();
    let mut reveal = false;
    // With no line there is nothing to hold against the pages.
    let summed = form.fields.lines.iter().any(|line| !line.is_empty());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let Some(made) = &form.made else {
            kit::help(ui, tl!("Working it out…"));
            return;
        };
        let written = match made {
            Ok(written) => written,
            Err(_) => {
                reveal = kit::chip(ui, Tone::Warn, Some("triangle-alert"), tl!("Not an invoice yet"), true).clicked();
                return;
            }
        };
        for (label, value, path, last) in [
            (tl!("Without VAT"), written.totals.tax_basis, "tax_exclusive", false),
            (tl!("VAT"), written.totals.tax_total, "", false),
            (tl!("With VAT"), written.totals.grand_total, "tax_inclusive", false),
            (tl!("Amount due"), written.totals.payable, "payable", true),
        ] {
            ui.label(egui::RichText::new(label).font(theme::regular(12.0)).color(t.text_muted));
            let value = if last { format!("{value} {currency}") } else { value.to_string() };
            let font = if last { theme::semibold(13.5) } else { theme::mono(12.5) };
            ui.label(egui::RichText::new(value).font(font).color(t.text));
            if summed && !path.is_empty() {
                mark(ui, form, "totals", path, act);
            }
            ui.add_space(14.0);
        }
        if written.valid {
            kit::chip(ui, Tone::Good, Some("circle-check"), tl!("Passes the rules"), false);
        } else {
            reveal = kit::chip(ui, Tone::Warn, Some("triangle-alert"), tl!("Rules not met: show"), true).clicked();
        }
    });
    form.reveal_rules |= reveal;
}

/// What keeps the invoice from passing.
fn rules(ui: &mut egui::Ui, form: &mut InvoiceForm) {
    let reveal = std::mem::take(&mut form.reveal_rules);
    let (title, why, findings): (&str, Option<&str>, &[String]) = match &form.made {
        Some(Err(why)) => (tl!("Still needed"), Some(why), &[]),
        Some(Ok(written)) if !written.valid => (tl!("Rules not met yet"), None, &written.findings),
        _ => return,
    };
    let t = Tokens::get(ui.ctx());
    if reveal {
        ui.scroll_to_cursor(Some(egui::Align::TOP));
    }
    kit::section(ui, title, |ui| {
        if let Some(why) = why {
            kit::banner(ui, Tone::Warn, why);
        }
        for finding in findings.iter().take(FINDINGS_SHOWN) {
            ui.add(egui::Label::new(egui::RichText::new(finding).font(theme::regular(12.0)).color(t.text_muted)).wrap());
        }
    });
}

/// The bank accounts the pages have and the invoice has not: money must not go there unnoticed.
fn other_accounts(ui: &mut egui::Ui, form: &InvoiceForm) {
    let Some(Ok(Written { check: Some(check), .. })) = &form.made else { return };
    // Before there is an account to compare with, every account on the pages is "another".
    let has_account = form.fields.payment.get("iban").is_some_and(|iban| !iban.trim().is_empty());
    if !has_account && !matches!(form.ai, Ai::Read { .. }) {
        return;
    }
    for account in check.extra.iter().take(3) {
        let text = fmt(
            tl!("A bank account on page {page} is not in the invoice: {account}"),
            &[("page", &(account.place.page + 1).to_string()), ("account", &account.value)],
        );
        kit::banner(ui, Tone::Warn, &text);
    }
}

/// What concerns the reading: the offer, the warning, the progress, the outcome.
fn ai_ui(ui: &mut egui::Ui, form: &mut InvoiceForm, act: &mut Act) {
    let ready = form.source.as_ref().is_some_and(|s| matches!(s.loaded, Some(Ok(_))));
    match &mut form.ai {
        Ai::Idle => {
            if ready {
                ui.horizontal_wrapped(|ui| {
                    if kit::pill(ui, PillKind::Primary, Some("sparkles"), tl!("Read with AI")).clicked() {
                        *act = Act::Read;
                    }
                    kit::help(ui, tl!("The text of the pages is sent. Or type the terms yourself."));
                });
            }
        }
        Ai::Consent => {
            kit::banner(
                ui,
                Tone::Warn,
                tl!(
                    "This goes to Kilo's free gateway, without a key or an account. The companies that answer may keep what is sent: do not send confidential documents."
                ),
            );
            if let Some(Ok(loaded)) = form.source.as_ref().and_then(|s| s.loaded.as_ref()) {
                let sent = read_invoice::prompt(&loaded.document, &[]).shown();
                kit::help(ui, &fmt(tl!("The text of the pages is sent ({size})."), &[("size", &crate::preferences::human_size(sent.len() as u64))]));
                let pictured: Vec<String> = loaded.pictures.iter().map(|(p, _)| (p + 1).to_string()).collect();
                if !pictured.is_empty() {
                    kit::help(ui, &fmt(tl!("Pictures of the pages without text are sent too: page {pages}."), &[("pages", &pictured.join(", "))]));
                }
                what_is_sent(ui, tl!("What will be sent"), &sent);
            }
            ui.add(widgets::checkbox(&mut form.remember, tl!("Always allow, don't ask again")));
            ui.horizontal(|ui| {
                if kit::pill(ui, PillKind::Primary, Some("send"), tl!("Send")).clicked() {
                    *act = Act::Send;
                }
                if kit::pill(ui, PillKind::Secondary, None, tl!("Not now")).clicked() {
                    *act = Act::NotNow;
                }
                if kit::pill(ui, PillKind::Ghost, Some("settings"), tl!("Set up your own provider…")).clicked() {
                    *act = Act::Settings;
                }
            });
        }
        Ai::Asking(job) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                let received = job.received();
                let text = if received == 0 {
                    tl!("Waiting for the answer…").to_owned()
                } else {
                    fmt(tl!("Receiving the answer ({size})…"), &[("size", &crate::preferences::human_size(received as u64))])
                };
                ui.label(text);
                if kit::pill(ui, PillKind::Ghost, None, tl!("Stop")).clicked() {
                    *act = Act::NotNow;
                }
            });
        }
        Ai::Read { model, sent, .. } => {
            kit::banner(
                ui,
                Tone::Accent,
                tl!("A model read these terms. Check each one, above all those with a warning sign; the sums are computed here."),
            );
            if !model.is_empty() {
                kit::help(ui, &fmt(tl!("Answered by {model}"), &[("model", model)]));
            }
            what_is_sent(ui, tl!("What was sent"), sent);
        }
        Ai::Failed(why) => {
            kit::banner(ui, Tone::Bad, why);
            ui.horizontal(|ui| {
                if kit::pill(ui, PillKind::Secondary, Some("sparkles"), tl!("Try again")).clicked() {
                    *act = Act::Read;
                }
                if kit::pill(ui, PillKind::Ghost, Some("settings"), tl!("AI settings…")).clicked() {
                    *act = Act::Settings;
                }
            });
        }
    }
}

fn what_is_sent(ui: &mut egui::Ui, heading: &str, sent: &str) {
    let t = Tokens::get(ui.ctx());
    egui::CollapsingHeader::new(heading).id_salt("xmlcraft-invoice-sent").show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("xmlcraft-invoice-sent-text").max_height(160.0).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(sent).font(theme::mono(11.0)).color(t.text_muted)).wrap());
        });
    });
}

/// The page of the PDF with the marked place on it.
fn page_ui(ui: &mut egui::Ui, source: &mut Source, act: &mut Act) {
    let t = Tokens::get(ui.ctx());
    let loaded = match &mut source.loaded {
        None => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(tl!("Reading the PDF…"));
            });
            return;
        }
        Some(Err(why)) => {
            kit::banner(ui, Tone::Bad, why);
            return;
        }
        Some(Ok(loaded)) => loaded,
    };
    let pages = loaded.images.len();
    if pages == 0 {
        kit::help(ui, tl!("No page of this PDF can be shown."));
        return;
    }
    let page = source.page.min(pages - 1);
    ui.horizontal(|ui| {
        ui.add_enabled_ui(page > 0, |ui| {
            if icons::button(ui, "chevron-left", 24.0, false, tl!("Previous page")).clicked() {
                *act = Act::Turn(page.saturating_sub(1));
            }
        });
        ui.label(fmt(tl!("Page {page} of {count}"), &[("page", &(page + 1).to_string()), ("count", &pages.to_string())]));
        ui.add_enabled_ui(page + 1 < pages, |ui| {
            if icons::button(ui, "chevron-right", 24.0, false, tl!("Next page")).clicked() {
                *act = Act::Turn(page + 1);
            }
        });
    });
    let (Some(image), Some(texture)) = (loaded.images.get(page), loaded.textures.get_mut(page)) else { return };
    let texture = texture.get_or_insert_with(|| ui.ctx().load_texture("xmlcraft-invoice-read", image.clone(), egui::TextureOptions::LINEAR));
    let points = loaded.document.pages.get(page).map_or((595.0, 842.0), |p| p.points);
    egui::ScrollArea::vertical().id_salt("xmlcraft-invoice-page").auto_shrink([false, false]).show(ui, |ui| {
        let width = ui.available_width().max(1.0);
        let [w, h] = texture.size();
        let size = egui::vec2(width, width * h as f32 / w.max(1) as f32);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
        widgets::name_for_assistive_technology(ui, &response, tl!("The page of the PDF"));
        ui.painter().image(texture.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        if let Some(place) = source.mark.filter(|p| p.page == page) {
            let scale = width / points.0.max(1.0);
            let [left, top, right, bottom] = place.rect;
            let marked = egui::Rect::from_min_max(rect.min + egui::vec2(left, top) * scale, rect.min + egui::vec2(right, bottom) * scale).expand(3.0);
            ui.painter().rect_stroke(marked, egui::CornerRadius::same(3), egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Outside);
            if std::mem::take(&mut source.reveal) {
                ui.scroll_to_rect(marked, Some(egui::Align::Center));
            }
        }
    });
}

impl XmlCraftApp {
    /// What `ui.state` says of New E-Invoice: the PDF it reads, what a model was asked, whether the terms are worked out, and the
    /// terms; null when it is closed.
    pub fn invoice_form_state(&self) -> serde_json::Value {
        self.invoice_form.as_ref().map_or(serde_json::Value::Null, |form| form.state())
    }

    /// Open the form for a new invoice, empty.
    pub(crate) fn new_invoice(&mut self) {
        self.invoice_form = Some(Box::new(InvoiceForm { fields: Fields::new(), stale: true, ..InvoiceForm::default() }));
        self.dialog = Some(Dialog::InvoiceForm);
    }

    /// Open the form beside the pages of the PDF at `path`, to be read.
    pub(crate) fn invoice_from_pdf(&mut self, path: &Path) {
        let job = {
            let path = path.to_path_buf();
            Job::start(self.ctx.clone(), move |watch| load(&path, watch))
        };
        let source = Source { path: path.to_path_buf(), loading: Some(job), loaded: None, page: 0, mark: None, reveal: false };
        self.invoice_form = Some(Box::new(InvoiceForm { fields: Fields::new(), source: Some(source), ..InvoiceForm::default() }));
        self.dialog = Some(Dialog::InvoiceForm);
    }

    /// Send the pages to the model, or show the warning that comes first.
    fn read_with_ai(&mut self, form: &mut InvoiceForm, allowed_now: bool) {
        let config = match self.ai.backend.config(&self.ai.prefs) {
            Ok(config) => config,
            Err(e) => {
                form.ai = Ai::Failed(e.to_string());
                return;
            }
        };
        if config.is_free_gateway() && !self.ai.prefs.free_gateway_allowed && !allowed_now {
            form.ai = Ai::Consent;
            return;
        }
        let Some(Ok(loaded)) = form.source.as_ref().and_then(|s| s.loaded.as_ref()) else { return };
        let (document, pictures) = (loaded.document.clone(), loaded.pictures.clone());
        let transport = self.ai.backend.transport.clone();
        form.ai = Ai::Asking(Job::start(self.ctx.clone(), move |watch| {
            let mut ask = |prompt: &Prompt| {
                xmlcraft_ai::complete(&*transport, &config, prompt, &watch.stop, &mut |progress| {
                    if let Progress::Text(piece) = progress {
                        watch.arrived(piece.len());
                    }
                })
            };
            read_invoice::read_invoice(&document, &pictures, &mut ask)
        }));
    }

    pub(crate) fn show_invoice_form(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.invoice_form.take() else {
            self.dialog = None;
            return;
        };
        form.advance(ctx, self.ctx.clone());
        let mut act = Act::Nothing;
        let widest = if form.source.is_some() { 1180.0 } else { ALONE };
        let width = (ctx.content_rect().width() - 120.0).clamp(360.0, widest);
        let (title, subtitle) = match &form.source {
            Some(source) => {
                let name = source.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (tl!("E-Invoice from a PDF"), fmt(tl!("{name}: the terms beside the pages, then the XML."), &[("name", &name)]))
            }
            None => (tl!("New E-Invoice"), tl!("Type the terms; the sums are computed and the rules checked as you go.").to_owned()),
        };
        let ready = form.changed.is_none() && form.working.is_none() && !form.stale && matches!(form.made, Some(Ok(_)));
        let (footer, closed) = kit::dialog(ctx, "xmlcraft-invoice-form", width, "receipt-text", title, &subtitle, |ui| {
            let room = (kit::dialog_room(ui) - kit::FOOTER_HEIGHT - SUMMARY_HEIGHT).max(160.0);
            let beside = form.source.is_some() && ui.available_width() >= BESIDE;
            if beside {
                let all = ui.available_width();
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2((all * 0.42).floor(), room), egui::Layout::top_down(egui::Align::Min), |ui| {
                        if let Some(source) = &mut form.source {
                            page_ui(ui, source, &mut act);
                        }
                    });
                    ui.add_space(12.0);
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), room), egui::Layout::top_down(egui::Align::Min), |ui| {
                        egui::ScrollArea::vertical().id_salt("xmlcraft-invoice-terms").auto_shrink([false, false]).show(ui, |ui| {
                            ai_ui(ui, &mut form, &mut act);
                            other_accounts(ui, &form);
                            form_ui(ui, &mut form, &mut act);
                        });
                    });
                });
            } else {
                egui::ScrollArea::vertical().id_salt("xmlcraft-invoice-terms").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                    if let Some(source) = &mut form.source {
                        egui::CollapsingHeader::new(tl!("The PDF")).id_salt("xmlcraft-invoice-pdf").show(ui, |ui| {
                            ui.allocate_ui(egui::vec2(ui.available_width(), 320.0), |ui| page_ui(ui, source, &mut act));
                        });
                    }
                    ai_ui(ui, &mut form, &mut act);
                    other_accounts(ui, &form);
                    form_ui(ui, &mut form, &mut act);
                });
            }
            summary(ui, &mut form, &mut act);
            let primary = tl!("Create XML");
            kit::footer(ui, tl!("Cancel"), primary, Some("file-text"), ready, tl!("The invoice is not worked out yet."))
        });
        let mut keep = !closed && !matches!(footer, Footer::Cancel);
        match act {
            Act::Nothing => {}
            Act::Read => self.read_with_ai(&mut form, false),
            Act::Send => {
                if form.remember {
                    self.ai.prefs.free_gateway_allowed = true;
                }
                self.read_with_ai(&mut form, true);
            }
            Act::NotNow => form.ai = Ai::Idle,
            Act::Show(place) => {
                if let Some(source) = &mut form.source {
                    (source.page, source.mark, source.reveal) = (place.page, Some(place), true);
                }
            }
            Act::Turn(page) => {
                if let Some(source) = &mut form.source {
                    source.page = page;
                }
            }
            Act::Settings => {
                // The form waits behind the preferences and comes back when they close.
                form.ai = Ai::Idle;
                self.invoice_form = Some(form);
                self.open_ai_settings();
                return;
            }
        }
        if keep
            && matches!(footer, Footer::Primary)
            && let Some(Ok(written)) = &form.made
        {
            let name = created_name(&form);
            let xml = written.xml.clone();
            let source = form.source.as_ref().map(|s| s.path.clone());
            self.open_created_invoice(&name, &xml, source.as_deref());
            keep = false;
        }
        if keep {
            self.invoice_form = Some(form);
        } else if self.dialog == Some(Dialog::InvoiceForm) {
            self.dialog = None;
        }
    }
}

impl XmlCraftApp {
    /// Open the XML made by the form as a new document, with the E-Rechnung tool beside it; the PDF it was read from is what its
    /// PDF check compares with.
    fn open_created_invoice(&mut self, name: &str, xml: &str, source: Option<&Path>) {
        if self.open_generated(name, xml).is_none() {
            return;
        }
        if let Some(path) = source {
            self.picked_invoice_check_pdf(path);
            self.invoice_made_from(path);
        }
        self.open_einvoice();
        self.status = fmt(tl!("{name} is a new document: save it to keep it."), &[("name", name)]);
    }
}

/// The name of the new document: that of the PDF, else the invoice number.
fn created_name(form: &InvoiceForm) -> String {
    let stem = form.source.as_ref().and_then(|s| s.path.file_stem()).map(|s| s.to_string_lossy().into_owned());
    let number =
        form.fields.invoice.get("number").map(|n| n.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).collect::<String>());
    format!("{}.xml", stem.or(number).filter(|s| !s.is_empty()).unwrap_or_else(|| "invoice".to_owned()))
}
