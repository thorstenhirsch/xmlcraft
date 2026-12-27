//! Check a Folder of Invoices: every `.xml` and `.pdf` below a folder, one row each (`xmlcraft_engine::invoice_folder`), read on a
//! thread while the rows come in. What needs a look (invalid, unreadable, a number used twice, a changed bank account) is marked; a
//! click opens the file, and the table is saved as CSV. No model and no network.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use xmlcraft_engine::invoice_folder::{self as folder, Entry, Verdict};

use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, dialog::Dialog, icons};

/// The height of a row, and of one with a note below it.
const ROW: f32 = 28.0;
const NOTED: f32 = 44.0;
/// The columns after the icon, as shares of the width: file, seller, number, date, amount, account.
const COLUMNS: [f32; 6] = [0.22, 0.22, 0.14, 0.11, 0.13, 0.18];
const ICON: f32 = 28.0;
/// The most rows drawn (the CSV has them all).
const ROWS_SHOWN: usize = 1_000;

/// A check under way.
struct Run {
    serial: u64,
    stop: Arc<AtomicBool>,
    /// Rows the thread has read and the window has not taken yet.
    inbox: Arc<Mutex<Vec<Entry>>>,
    total: Arc<AtomicUsize>,
}

/// The state of the window. It stays when the window is closed, so that opening a file from it loses nothing.
#[derive(Default)]
pub(crate) struct FolderCheck {
    folder: Option<PathBuf>,
    run: Option<Run>,
    rows: Vec<Entry>,
    notes: Vec<String>,
    only_marked: bool,
    english_csv: bool,
}

impl FolderCheck {
    /// For `ui.state`.
    pub(crate) fn state(&self) -> serde_json::Value {
        serde_json::json!({
            "folder": self.folder.as_ref().map(|f| f.display().to_string()),
            "checking": self.run.is_some(),
            "files": self.rows.len(),
            "marked": self.rows.iter().filter(|r| needs_a_look(r)).count(),
        })
    }

    fn take_rows(&mut self) {
        if let Some(run) = &self.run {
            self.rows.append(&mut run.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }
}

/// Whether a row is one to look at: not a sound invoice, or flagged against the others.
fn needs_a_look(e: &Entry) -> bool {
    matches!(e.verdict, Verdict::Invalid(_) | Verdict::Unreadable(_)) || !e.flags.is_empty()
}

/// The bytes of one file, when it is not too large to be an invoice.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > folder::MAX_FILE_BYTES {
        return Err(fmt(tl!("over {megabytes} MB"), &[("megabytes", &(folder::MAX_FILE_BYTES / (1024 * 1024)).to_string())]));
    }
    xmlcraft_platform::files::read_file(path).map(|l| l.bytes).map_err(|e| e.to_string())
}

/// Read and check the files of `root` (on the checking thread).
fn check(root: &Path, stop: &AtomicBool, inbox: &Mutex<Vec<Entry>>, total: &AtomicUsize) -> Vec<String> {
    let walked = xmlcraft_platform::walk::files(root, &folder::is_candidate, folder::MAX_FILES);
    total.store(walked.files.len(), Ordering::Relaxed);
    folder::check(root, &walked.files, &read, stop, &mut |entry| {
        inbox.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
    });
    let mut notes = Vec::new();
    if stop.load(Ordering::Relaxed) {
        notes.push(tl!("Stopped: not every file was looked at.").to_owned());
    }
    if walked.truncated {
        notes.push(fmt(tl!("Only the first {count} files were looked at."), &[("count", &walked.files.len().to_string())]));
    }
    if walked.unreadable > 0 {
        notes.push(fmt(tl!("{count} folders could not be read."), &[("count", &walked.unreadable.to_string())]));
    }
    notes
}

impl XmlCraftApp {
    /// The command: show the last results, or ask for the folder first.
    pub(crate) fn open_invoice_folder(&mut self, ctx: &egui::Context) {
        if self.folder_check.folder.is_some() {
            self.dialog = Some(Dialog::InvoiceFolder);
        } else {
            self.pick_invoice_folder(ctx);
        }
    }

    /// A folder was chosen: check it on a thread.
    pub(crate) fn picked_invoice_folder(&mut self, path: &Path) {
        if let Some(run) = self.folder_check.run.take() {
            run.stop.store(true, Ordering::Relaxed);
        }
        let serial = self.next_http_serial();
        let (stop, inbox, total) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicUsize::new(0)));
        let (root, s, i, t) = (path.to_path_buf(), stop.clone(), inbox.clone(), total.clone());
        let started = self.spawn_worker("invoice-folder", Some(xmlcraft_pdf_render::STACK_BYTES), move || Outcome::FolderInvoicesChecked {
            serial,
            notes: check(&root, &s, &i, &t),
        });
        self.folder_check.folder = Some(path.to_path_buf());
        self.folder_check.rows.clear();
        self.folder_check.notes.clear();
        match started {
            Ok(()) => self.folder_check.run = Some(Run { serial, stop, inbox, total }),
            Err(why) => self.folder_check.notes.push(why),
        }
        self.dialog = Some(Dialog::InvoiceFolder);
    }

    /// The checking thread is done.
    pub(crate) fn invoice_folder_checked(&mut self, serial: u64, notes: Vec<String>) {
        if self.folder_check.run.as_ref().is_none_or(|r| r.serial != serial) {
            return;
        }
        self.folder_check.take_rows();
        self.folder_check.run = None;
        self.folder_check.notes = notes;
        folder::flag(&mut self.folder_check.rows);
    }

    /// Write the table to `path`.
    pub(crate) fn save_invoice_csv(&mut self, path: &Path) {
        let csv = folder::csv(&self.folder_check.rows, !self.folder_check.english_csv);
        self.status = match xmlcraft_platform::files::write_file(path, csv.as_bytes()) {
            Ok(_) => fmt(tl!("Saved {path}"), &[("path", &path.display().to_string())]),
            Err(why) => fmt(tl!("The table was not saved: {why}"), &[("why", &why.to_string())]),
        };
    }

    /// Draw the window.
    pub(crate) fn show_invoice_folder(&mut self, ctx: &egui::Context) {
        self.folder_check.take_rows();
        if self.folder_check.run.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let width = (ctx.content_rect().width() - 96.0).clamp(320.0, 1080.0);
        let subtitle = self.folder_check.folder.as_ref().map(|f| f.display().to_string()).unwrap_or_default();
        let state = &mut self.folder_check;
        let ((footer, open, other, stop), closed) =
            kit::dialog(ctx, "xmlcraft-invoice-folder", width, "folder", tl!("Check a folder of invoices"), &subtitle, |ui| {
                let (mut open, mut other, mut stop) = (None, false, false);
                match &state.run {
                    Some(run) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let total = run.total.load(Ordering::Relaxed);
                            let text = fmt(tl!("{done} of {total} files"), &[("done", &state.rows.len().to_string()), ("total", &total.to_string())]);
                            ui.label(text);
                            stop = ui.button(tl!("Stop")).clicked();
                        });
                    }
                    None => summary(ui, &state.rows),
                }
                for note in &state.notes {
                    kit::help(ui, note);
                }
                ui.add_space(kit::GAP);
                ui.horizontal(|ui| {
                    ui.add(crate::widgets::checkbox(&mut state.only_marked, tl!("Only what needs a look")));
                    other = ui.button(tl!("Choose another folder…")).clicked();
                });
                ui.add_space(kit::GAP);
                if state.rows.is_empty() {
                    if state.run.is_none() && state.notes.is_empty() {
                        kit::help(ui, tl!("There is no .xml or .pdf file in this folder."));
                    }
                } else {
                    open = table(ui, &state.rows, state.only_marked);
                }
                ui.add_space(kit::GAP);
                ui.add(crate::widgets::checkbox(&mut state.english_csv, tl!("CSV with commas and decimal points (not for a German spreadsheet)")));
                let ready = state.run.is_none() && !state.rows.is_empty();
                let footer = kit::footer(ui, tl!("Close"), tl!("Export CSV…"), Some("save"), ready, tl!("There is nothing to export yet."));
                (footer, open, other, stop)
            });
        if stop && let Some(run) = &self.folder_check.run {
            run.stop.store(true, Ordering::Relaxed);
        }
        if closed || footer == kit::Footer::Cancel {
            self.dialog = None;
        }
        if footer == kit::Footer::Primary {
            self.pick_invoice_csv(ctx);
        }
        if other {
            self.pick_invoice_folder(ctx);
        }
        if let Some(path) = open {
            self.dialog = None;
            self.open_path(&path);
        }
    }
}

fn summary(ui: &mut egui::Ui, rows: &[Entry]) {
    let count = |wanted: fn(&Entry) -> bool| rows.iter().filter(|r| wanted(r)).count();
    let chips: [(usize, Tone, &str, &str); 5] = [
        (count(|r| r.verdict == Verdict::Valid), Tone::Good, "circle-check", tl!("{count} valid")),
        (count(|r| matches!(r.verdict, Verdict::Invalid(_))), Tone::Bad, "circle-x", tl!("{count} invalid")),
        (count(|r| !r.flags.is_empty()), Tone::Warn, "triangle-alert", tl!("{count} to compare")),
        (count(|r| matches!(r.verdict, Verdict::Unreadable(_))), Tone::Bad, "circle-x", tl!("{count} unreadable")),
        (count(|r| r.verdict == Verdict::NoInvoice), Tone::Neutral, "file-text", tl!("Not invoices: {count}")),
    ];
    ui.horizontal_wrapped(|ui| {
        for (n, tone, icon, text) in chips {
            if n > 0 {
                kit::chip(ui, tone, Some(icon), &fmt(text, &[("count", &n.to_string())]), false);
            }
        }
    });
}

/// One cell: cut off at its width.
fn cell(ui: &egui::Ui, rect: egui::Rect, text: &str, color: egui::Color32, right: bool) {
    let (anchor, at) = if right {
        (egui::Align2::RIGHT_CENTER, egui::pos2(rect.right() - 12.0, rect.center().y))
    } else {
        // (Inside the clip below, which would cut the first letter.)
        (egui::Align2::LEFT_CENTER, rect.left_center() + egui::vec2(4.0, 0.0))
    };
    let inside = rect.shrink2(egui::vec2(3.0, 0.0));
    ui.painter().with_clip_rect(inside.intersect(ui.clip_rect())).text(at, anchor, text, theme::regular(12.0), color);
}

/// An IBAN short enough for its column: the start and the end of it.
fn short_iban(iban: &str) -> String {
    match (iban.get(..4), iban.len().checked_sub(4).and_then(|at| iban.get(at..))) {
        (Some(start), Some(end)) if iban.len() > 12 => format!("{start} … {end}"),
        _ => iban.to_owned(),
    }
}

/// The header and the rows. Returns the file of the row clicked.
fn table(ui: &mut egui::Ui, rows: &[Entry], only_marked: bool) -> Option<PathBuf> {
    let t = Tokens::get(ui.ctx());
    let width = ui.available_width();
    let columns = |rect: egui::Rect| {
        let mut x = rect.left() + ICON;
        COLUMNS.map(|share| {
            let w = (width - ICON) * share;
            let column = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, ROW));
            x += w;
            column
        })
    };
    let (header, _) = ui.allocate_exact_size(egui::vec2(width, ROW), egui::Sense::hover());
    let titles = [tl!("File"), tl!("Seller"), tl!("Number"), tl!("Date"), tl!("Amount due"), tl!("Account")];
    for (i, (rect, title)) in columns(header).into_iter().zip(titles).enumerate() {
        cell(ui, rect, title, t.text_muted, i == 4);
    }
    ui.painter().hline(header.x_range(), header.bottom(), egui::Stroke::new(1.0, t.divider));
    let mut open = None;
    let height = (ui.ctx().content_rect().height() * 0.45).max(160.0);
    egui::ScrollArea::vertical().id_salt("xmlcraft-invoice-folder").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for e in rows.iter().filter(|e| !only_marked || needs_a_look(e)).take(ROWS_SHOWN) {
            let note = match &e.verdict {
                Verdict::Unreadable(why) => Some(why.clone()),
                Verdict::Invalid(n) => {
                    let mut all = vec![fmt(tl!("Findings: {count}"), &[("count", &n.to_string())])];
                    all.extend(e.flags.iter().cloned());
                    Some(all.join(" · "))
                }
                _ if !e.flags.is_empty() => Some(e.flags.join(" · ")),
                _ => None,
            };
            let height = if note.is_some() { NOTED } else { ROW };
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
            let (icon, tone, word) = match &e.verdict {
                Verdict::Valid if e.flags.is_empty() => ("circle-check", Tone::Good, tl!("valid")),
                Verdict::Valid => ("triangle-alert", Tone::Warn, tl!("valid, to compare")),
                Verdict::Invalid(_) => ("circle-x", Tone::Bad, tl!("invalid")),
                Verdict::Unreadable(_) => ("circle-x", Tone::Bad, tl!("unreadable")),
                Verdict::NoInvoice => ("file-text", Tone::Neutral, tl!("no invoice")),
            };
            let spoken = format!("{}: {word}", e.file);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));
            if ui.is_rect_visible(rect) {
                if response.hovered() {
                    ui.painter().rect_filled(rect, 6.0, t.hover);
                }
                let (color, _) = kit::tone_colors(&t, tone);
                let at = egui::Rect::from_min_size(egui::pos2(rect.left() + 6.0, rect.top() + 6.0), egui::vec2(16.0, 16.0));
                icons::paint(ui, at, icon, 14.0, color);
                let amount = e.amount.map(|a| {
                    let (whole, fraction) = a.digits();
                    let sign = if a.is_negative() { "-" } else { "" };
                    let point = if fraction.is_empty() { "" } else { "." };
                    format!("{sign}{whole}{point}{fraction} {}", e.currency)
                });
                let cells = [e.file.clone(), e.seller.clone(), e.number.clone(), e.date.clone(), amount.unwrap_or_default(), short_iban(&e.iban)];
                for (i, (column, text)) in columns(rect).into_iter().zip(cells).enumerate() {
                    cell(ui, column, &text, t.text, i == 4);
                }
                if let Some(note) = &note {
                    let below = egui::Rect::from_min_max(egui::pos2(rect.left() + ICON, rect.top() + 24.0), rect.right_bottom());
                    cell(ui, below, note, color, false);
                }
            }
            let response = response.on_hover_text(match &note {
                Some(note) => format!("{}\n{note}", e.file),
                None => e.file.clone(),
            });
            if theme::hand(response).clicked() {
                open = Some(e.path.clone());
            }
        }
    });
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_account_number_keeps_its_start_and_end() {
        assert_eq!(short_iban("DE02120300000000202051"), "DE02 … 2051");
        assert_eq!(short_iban("DE021203"), "DE021203");
        assert_eq!(short_iban(""), "");
    }
}
