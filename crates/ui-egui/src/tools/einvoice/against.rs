//! The PDF check tab: the values of the XML held against what the pages of the invoice PDF show
//! (`xmlcraft_engine::invoice_check`), on a thread. What differs comes first; a click selects the value in the XML and marks it on the
//! page beside the list.

use std::sync::atomic::AtomicBool;

use xmlcraft_engine::ai::opinion::{Opinion, Quote};
use xmlcraft_engine::invoice_check::{Check, Place, Row, Status as Verdict};
use xmlcraft_pdf_render::text::DocumentText;

use super::*;
use crate::kit::PillKind;

/// The height of a row, and of one that also says what the page has.
const ONE: f32 = 36.0;
const TWO: f32 = 52.0;
/// The most bank accounts the XML does not have that are shown as banners.
const EXTRA_SHOWN: usize = 3;

/// A comparison: what it compared and what it found, with the text of the pages.
type Compared = (Key, Arc<Vec<u8>>, Result<(Arc<Check>, Arc<DocumentText>), String>);

/// The state of the tab.
#[derive(Debug, Default)]
pub(super) struct CheckTab {
    /// A PDF chosen by hand: for which document, its name and its bytes.
    chosen: Option<(u64, String, Arc<Vec<u8>>)>,
    /// Why the chosen file was not read.
    refused: Option<String>,
    /// The comparison being waited for, and what it compares.
    waiting: Option<(u64, Key, Arc<Vec<u8>>)>,
    /// The last comparison, and what it compared.
    result: Option<Compared>,
    /// The path of the row clicked.
    selected: Option<String>,
    /// A model's second opinion, and what it is about.
    opinion: Option<(Key, Arc<Vec<u8>>, Opinion)>,
}

/// What a second opinion is asked about: a comparison of the text as it is now.
pub(crate) struct Comparison {
    pub pdf: Arc<Vec<u8>>,
    pub check: Arc<Check>,
    pub pages: Arc<DocumentText>,
}

impl CheckTab {
    /// For `ui.state`.
    pub(super) fn state(&self) -> serde_json::Value {
        let check = self.result.as_ref().and_then(|(_, _, r)| r.as_ref().ok()).map(|(check, _)| check);
        serde_json::json!({
            "comparing": self.waiting.is_some(),
            "found": check.map(|c| c.count(Verdict::Found)),
            "different": check.map(|c| c.count(Verdict::Different)),
            "missing": check.map(|c| c.count(Verdict::Missing)),
            "extra": check.map(|c| c.extra.len()),
            "observations": self.opinion.as_ref().map(|(_, _, o)| o.observations.len()),
        })
    }
}

impl XmlCraftApp {
    /// A PDF was chosen to compare the document with.
    pub(crate) fn picked_invoice_check_pdf(&mut self, path: &Path) {
        let Some(doc) = self.session.active_document().map(|d| d.id()) else { return };
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let limit = xmlcraft_pdf_render::MAX_FILE_BYTES;
        let read = std::fs::metadata(path).map_err(|e| e.to_string()).and_then(|m| {
            if m.len() > limit as u64 {
                return Err(fmt(tl!("the file is over {megabytes} MB"), &[("megabytes", &(limit / (1024 * 1024)).to_string())]));
            }
            std::fs::read(path).map_err(|e| e.to_string())
        });
        let tab = &mut self.einvoice.check;
        match read {
            Ok(bytes) => {
                tab.chosen = Some((doc, name, Arc::new(bytes)));
                tab.refused = None;
                tab.result = None;
                tab.selected = None;
                tab.opinion = None;
            }
            Err(why) => tab.refused = Some(fmt(tl!("{name} was not read: {why}"), &[("name", &name), ("why", &why)])),
        }
    }

    /// Start the comparison of the invoice read from version `key` with `pdf`, on a thread.
    pub(super) fn start_invoice_check(&mut self, key: Key, invoice: Invoice, pdf: Arc<Vec<u8>>) {
        let Some(xml) = self.session.active_document().map(|d| d.editor().text()) else { return };
        let serial = self.next_http_serial();
        let bytes = pdf.clone();
        let started = self.spawn_worker("invoice-check", Some(xmlcraft_pdf_render::STACK_BYTES), move || {
            let result = xmlcraft_engine::invoice_check::check_pdf_with_text(&xml, &invoice, bytes, Arc::new(AtomicBool::new(false)));
            Outcome::InvoiceChecked { serial, result: Box::new(result) }
        });
        let tab = &mut self.einvoice.check;
        match started {
            Ok(()) => tab.waiting = Some((serial, key, pdf)),
            Err(why) => tab.result = Some((key, pdf, Err(why))),
        }
    }

    /// The answer of the comparing thread.
    pub(crate) fn invoice_checked(&mut self, serial: u64, result: Result<(Check, DocumentText), String>) {
        let tab = &mut self.einvoice.check;
        if tab.waiting.as_ref().is_some_and(|(wanted, ..)| *wanted == serial)
            && let Some((_, key, pdf)) = tab.waiting.take()
        {
            tab.result = Some((key, pdf, result.map(|(check, pages)| (Arc::new(check), Arc::new(pages)))));
        }
    }

    /// The comparison of the active document as it is now, if there is one, with its version.
    pub(crate) fn invoice_comparison(&self) -> Option<(u64, u64, Comparison)> {
        let doc = self.session.active_document()?;
        let key = (doc.id(), doc.editor().version());
        let (of, pdf, result) = self.einvoice.check.result.as_ref().filter(|(of, ..)| *of == key)?;
        let (check, pages) = result.as_ref().ok()?;
        Some((of.0, of.1, Comparison { pdf: pdf.clone(), check: check.clone(), pages: pages.clone() }))
    }

    /// Show a model's opinion on the PDF `pdf` and the text of version `version` of document `id`.
    pub(crate) fn put_opinion(&mut self, id: u64, version: u64, pdf: Arc<Vec<u8>>, opinion: Opinion) {
        self.einvoice.check.opinion = Some(((id, version), pdf, opinion));
        self.einvoice.check.selected = None;
    }
}

/// The PDF the document is compared with: the one chosen for it, else the one it was opened from; with its name.
fn pdf_of(tab: &CheckTab, key: Key, facts: &DocFacts) -> Option<(String, Arc<Vec<u8>>)> {
    match &tab.chosen {
        Some((doc, name, bytes)) if *doc == key.0 => Some((name.clone(), bytes.clone())),
        _ => facts.file.as_ref().map(|file| (facts.name.clone(), file.clone())),
    }
}

/// The comparison to start this frame, when the invoice is read and it is not the one shown or under way.
pub(super) fn wanted(tool: &EInvoiceTool, key: Key, facts: &DocFacts) -> Option<(Invoice, Arc<Vec<u8>>)> {
    let (_, pdf) = pdf_of(&tool.check, key, facts)?;
    let same = |k: Key, p: &Arc<Vec<u8>>| k == key && Arc::ptr_eq(p, &pdf);
    if tool.check.waiting.as_ref().is_some_and(|(_, k, p)| same(*k, p)) || tool.check.result.as_ref().is_some_and(|(k, p, _)| same(*k, p)) {
        return None;
    }
    let (read_for, reading) = tool.model.shown.as_ref()?;
    let invoice = reading.as_ref().ok().filter(|_| *read_for == key)?.invoice.clone()?;
    Some((invoice, pdf))
}

/// Draw the tab.
pub(super) fn show(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, facts: &DocFacts, asked: &mut Asked) {
    let pdf = pdf_of(&tool.check, key, facts);
    if let Some(why) = tool.check.refused.as_ref() {
        kit::banner(ui, Tone::Bad, why);
    }
    let Some((name, pdf)) = pdf else {
        tools::needs(
            ui,
            tl!("No PDF to compare with"),
            tl!("Open a hybrid invoice PDF, or choose the PDF that was sent with this XML. The values of the XML are then looked for on its pages."),
        );
        ui.vertical_centered(|ui| {
            if ui.button(tl!("Choose a PDF…")).clicked() {
                asked.pick_check_pdf = true;
            }
        });
        return;
    };
    ui.horizontal(|ui| {
        kit::help(ui, &fmt(tl!("Compared with {name}"), &[("name", &name)]));
        if ui.button(tl!("Choose another PDF…")).clicked() {
            asked.pick_check_pdf = true;
        }
    });
    let Some((from, of, result)) = tool.check.result.as_ref().filter(|(_, p, _)| Arc::ptr_eq(p, &pdf)) else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Reading the pages…"));
        });
        return;
    };
    let live = *from == key;
    let check = match result {
        Ok((check, _)) => check,
        Err(why) => {
            kit::banner(ui, Tone::Bad, &fmt(tl!("The PDF was not compared: {why}"), &[("why", why)]));
            return;
        }
    };
    let of = of.clone();
    summary(ui, check);
    if !live {
        kit::help(ui, tl!("The text has changed since this was compared."));
    }
    let opinion = tool.check.opinion.as_ref().filter(|(k, p, _)| *k == key && Arc::ptr_eq(p, &of)).map(|(_, _, o)| o);
    if live {
        let (label, hint) = match opinion {
            None => (tl!("Second opinion with AI…"), tl!("Ask a model to read the pages and say what disagrees with the XML")),
            Some(_) => (tl!("Ask again…"), tl!("Ask for another second opinion")),
        };
        if kit::pill(ui, PillKind::Ghost, Some("sparkles"), label).on_hover_text(hint).clicked() {
            asked.second_opinion = true;
        }
    }
    ui.add_space(4.0);
    let mut picked = None;
    let mut point: Option<(usize, Place)> = None;
    let selected = tool.check.selected.clone();
    let preview = &mut tool.preview;
    let scrolled = |ui: &mut egui::Ui, height: f32, picked: &mut Option<Row>, point: &mut Option<(usize, Place)>| {
        egui::ScrollArea::vertical().id_salt("xmlcraft-einvoice-check").max_height(height).auto_shrink([false, height.is_finite()]).show(ui, |ui| {
            if let Some(opinion) = opinion {
                *point = opinion_ui(ui, opinion, selected.as_deref());
                ui.add_space(kit::GAP);
            }
            *picked = list(ui, check, selected.as_deref(), live);
        });
    };
    if ui.available_width() >= tools::TWO_COLUMNS {
        tools::columns(
            ui,
            &mut (),
            |ui, _| scrolled(ui, f32::INFINITY, &mut picked, &mut point),
            |ui, _| asked.draw = einvoice_pages::show(ui, preview, &of),
        );
    } else if selected.is_some() {
        // A narrow window: the list above, the page with the value marked below.
        scrolled(ui, (ui.available_height() * 0.45).max(3.0 * TWO), &mut picked, &mut point);
        ui.add_space(kit::GAP);
        asked.draw = einvoice_pages::show(ui, preview, &of);
    } else {
        kit::help(ui, tl!("Click a value to see it on the page."));
        scrolled(ui, f32::INFINITY, &mut picked, &mut point);
    }
    if let Some((index, place)) = point {
        preview.point_at(&of, place.page, place.rect);
        tool.check.selected = Some(format!("opinion:{index}"));
    }
    if let Some(row) = picked {
        if live {
            asked.jump = Some(row.range.clone());
        }
        match row.place {
            Some(place) => preview.point_at(&of, place.page, place.rect),
            None => preview.unmark(),
        }
        tool.check.selected = Some(row.path);
    }
}

pub(super) fn summary(ui: &mut egui::Ui, check: &Check) {
    let (found, different, missing) = (check.count(Verdict::Found), check.count(Verdict::Different), check.count(Verdict::Missing));
    if check.agrees() {
        kit::banner(ui, Tone::Good, &fmt(tl!("All {count} values of the XML are on the pages."), &[("count", &found.to_string())]));
    } else {
        let tone = if different > 0 || !check.extra.is_empty() { Tone::Bad } else { Tone::Warn };
        let text = fmt(
            tl!("{different} different · {missing} not found · {found} found"),
            &[("different", &different.to_string()), ("missing", &missing.to_string()), ("found", &found.to_string())],
        );
        kit::banner(ui, tone, &text);
    }
    for extra in check.extra.iter().take(EXTRA_SHOWN) {
        let text = fmt(tl!("The pages name a bank account the XML does not have: {account}"), &[("account", &extra.value)]);
        kit::banner(ui, Tone::Bad, &text);
    }
    for note in &check.notes {
        kit::help(ui, note);
    }
}

/// What a model said, above the values: each observation with the words it quotes, which are looked for on the pages. Returns the
/// place of the one clicked.
fn opinion_ui(ui: &mut egui::Ui, opinion: &Opinion, selected: Option<&str>) -> Option<(usize, Place)> {
    let t = Tokens::get(ui.ctx());
    let mut picked = None;
    ui.label(egui::RichText::new(tl!("AI second opinion")).font(theme::medium(12.0)).color(t.text));
    if !opinion.summary.is_empty() {
        ui.label(egui::RichText::new(&opinion.summary).font(theme::regular(12.5)).color(t.text));
    }
    if opinion.observations.is_empty() {
        kit::help(ui, tl!("Nothing on the pages is said to disagree with the XML."));
    }
    for (index, o) in opinion.observations.iter().enumerate() {
        let (icon, tone) = if o.serious { ("triangle-alert", Tone::Bad) } else { ("info", Tone::Neutral) };
        let (color, _) = kit::tone_colors(&t, tone);
        let on = match (o.quoted, o.page) {
            (Quote::On(place), _) => fmt(tl!("On page {page}"), &[("page", &(place.page + 1).to_string())]),
            (Quote::Missing, _) => tl!("These words are not on the pages: take it with care").to_owned(),
            (Quote::Unchecked, Some(page)) => fmt(tl!("Page {page} is a picture: the words were not checked"), &[("page", &(page + 1).to_string())]),
            (Quote::Unchecked | Quote::None, _) => String::new(),
        };
        let fill = if selected == Some(format!("opinion:{index}").as_str()) { t.selected } else { egui::Color32::TRANSPARENT };
        let response = egui::Frame::NONE
            .fill(fill)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let (at, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    crate::icons::paint(ui, at, icon, 14.0, color);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&o.topic).font(theme::medium(12.5)).color(t.text));
                        ui.label(egui::RichText::new(&o.note).font(theme::regular(12.0)).color(t.text));
                        if !o.quote.is_empty() {
                            ui.label(egui::RichText::new(format!("„{}“", o.quote)).font(theme::regular(12.0)).italics().color(t.text_muted));
                        }
                        if !on.is_empty() {
                            let tone = if matches!(o.quoted, Quote::Missing) { Tone::Warn } else { Tone::Neutral };
                            ui.label(egui::RichText::new(&on).font(theme::regular(11.0)).color(kit::tone_colors(&t, tone).0));
                        }
                    });
                });
            })
            .response;
        if let Quote::On(place) = o.quoted {
            let response = response.interact(egui::Sense::click());
            let spoken = format!("{}: {}", o.topic, on);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));
            if theme::hand(response).clicked() {
                picked = Some((index, place));
            }
        }
    }
    if opinion.left_out > 0 {
        kit::help(ui, &fmt(tl!("{count} more are not shown."), &[("count", &opinion.left_out.to_string())]));
    }
    kit::help(ui, tl!("A model's opinion, not a check. The XML is what counts."));
    if !opinion.model.is_empty() {
        ui.label(egui::RichText::new(fmt(tl!("Answered by {model}"), &[("model", &opinion.model)])).small().color(t.text_faint));
    }
    egui::CollapsingHeader::new(tl!("What was sent")).id_salt("xmlcraft-opinion-sent").show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("xmlcraft-opinion-sent-text").max_height(160.0).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(&opinion.sent).font(theme::mono(11.0)).color(t.text_muted)).wrap());
        });
    });
    picked
}

/// The values: what differs first, then what is not found, then the rest. Returns the row clicked.
fn list(ui: &mut egui::Ui, check: &Check, selected: Option<&str>, live: bool) -> Option<Row> {
    let t = Tokens::get(ui.ctx());
    let mut picked = None;
    ui.spacing_mut().item_spacing.y = 2.0;
    for wanted in [Verdict::Different, Verdict::Missing, Verdict::Found] {
        for row in check.rows.iter().filter(|r| r.status == wanted) {
            let height = if row.page_value.is_some() { TWO } else { ONE };
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
            let (icon, tone, word) = match row.status {
                Verdict::Found => ("circle-check", Tone::Good, tl!("on the page")),
                Verdict::Different => ("circle-x", Tone::Bad, tl!("different on the page")),
                Verdict::Missing => ("circle-help", Tone::Warn, tl!("not found on the pages")),
            };
            let spoken = format!("{}: {}, {word}", row.label, row.value);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));
            if !ui.is_rect_visible(rect) {
                if response.clicked() {
                    picked = Some(row.clone());
                }
                continue;
            }
            if selected == Some(row.path.as_str()) {
                ui.painter().rect_filled(rect, 6.0, t.selected);
            } else if response.hovered() {
                ui.painter().rect_filled(rect, 6.0, t.hover);
            }
            let (color, _) = kit::tone_colors(&t, tone);
            let icon_at = egui::Rect::from_min_size(egui::pos2(rect.left() + 6.0, rect.top() + 10.0), egui::vec2(16.0, 16.0));
            crate::icons::paint(ui, icon_at, icon, 14.0, color);
            let text = egui::Rect::from_min_max(egui::pos2(rect.left() + 30.0, rect.top()), rect.right_bottom() - egui::vec2(4.0, 0.0));
            let paint = ui.painter().with_clip_rect(text);
            let value_color = if live { t.text } else { t.text_muted };
            paint.text(egui::pos2(text.left(), rect.top() + 10.0), egui::Align2::LEFT_CENTER, &row.label, theme::medium(11.0), t.text_muted);
            paint.text(egui::pos2(text.left(), rect.top() + 25.0), egui::Align2::LEFT_CENTER, shown(&row.value), theme::regular(12.5), value_color);
            if let Some(other) = &row.page_value {
                let line = fmt(tl!("On the page: {value}"), &[("value", other)]);
                paint.text(egui::pos2(text.left(), rect.top() + 42.0), egui::Align2::LEFT_CENTER, line, theme::medium(12.0), color);
            }
            if theme::hand(response).clicked() {
                picked = Some(row.clone());
            }
        }
    }
    picked
}
