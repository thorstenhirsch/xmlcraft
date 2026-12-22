//! The Folders tab of the Compare tool window: two folders compared file by file ([`xmlcraft_platform::folder_compare`]) on a thread,
//! with the mode and the options of the Compare tab. A click on a file of both folders opens the two and compares them there; a click on
//! a file of one folder opens it. Nothing is written.

use std::path::{Path, PathBuf};

use xmlcraft_engine::compare::Ignore;
use xmlcraft_platform::folder_compare::{Comparison, Entry, Options, Status, compare_folders};

use crate::XmlCraftApp;
use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::icons;
use crate::kit::{self, Tone};
use crate::widgets;
use crate::workbench::Panel;

/// The most files the list draws.
const LISTED: usize = 2000;
const ROW: f32 = 22.0;

/// The form of the tab and what it found last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FoldersForm {
    pub(crate) first: String,
    pub(crate) second: String,
    glob: String,
    /// List the files that are the same too.
    show_same: bool,
    waiting: Option<u64>,
    outcome: Option<Result<Comparison, String>>,
}

impl FoldersForm {
    pub(crate) fn can_run(&self) -> bool {
        self.waiting.is_none() && !self.first.trim().is_empty() && !self.second.trim().is_empty()
    }
}

/// What a click in the tab asked for.
pub(crate) enum FolderClick {
    /// Choose the first folder (`true`) or the second.
    Choose(bool),
    Open(Entry),
}

impl XmlCraftApp {
    /// Compare Folders…: show the Compare panel on its Folders tab.
    pub(crate) fn open_compare_folders(&mut self) {
        if cfg!(target_arch = "wasm32") {
            self.status = tl!("Comparing folders needs the desktop app: the browser cannot read folders.").to_owned();
            return;
        }
        if self.show_tool(Panel::Compare) {
            self.compare.show_folders();
        }
    }

    /// A folder chosen with the panel.
    pub(crate) fn picked_compare_folder(&mut self, first: bool, path: &Path) {
        let form = self.compare.folders_mut();
        let text = path.to_string_lossy().into_owned();
        if first {
            form.first = text;
        } else {
            form.second = text;
        }
        self.compare.show_folders();
        self.show_tool(Panel::Compare);
    }

    /// Compare the two folders of the form, on a thread.
    pub(crate) fn run_compare_folders(&mut self) {
        let (mode, ignore): (_, Ignore) = self.compare.how();
        let form = self.compare.folders_mut();
        if !form.can_run() {
            return;
        }
        let (first, second) = (PathBuf::from(form.first.trim()), PathBuf::from(form.second.trim()));
        let glob = form.glob.clone();
        // What the last comparison found is not what this one asks.
        form.outcome = None;
        let mut open = self.open_texts(&first);
        open.extend(self.open_texts(&second));
        self.generate_serial += 1;
        let serial = self.generate_serial;
        let options = Options { glob, mode, ignore, open, ..Options::default() };
        let job = move || Outcome::Folders { serial, result: compare_folders(&first, &second, &options).map_err(|e| e.to_string()) };
        match self.spawn_http(job) {
            Ok(()) => self.compare.folders_mut().waiting = Some(serial),
            Err(why) => self.compare.folders_mut().outcome = Some(Err(why)),
        }
    }

    /// The answer of a comparison of folders, whatever else is open.
    pub(crate) fn folders_answered(&mut self, serial: u64, result: Result<Comparison, String>) {
        let form = self.compare.folders_mut();
        if form.waiting != Some(serial) {
            return;
        }
        form.waiting = None;
        form.outcome = Some(result);
        self.workbench.set_attention(Panel::Compare);
    }

    /// Open what an entry of the list names: both files compared on the Compare tab, or the one there is.
    pub(crate) fn open_folder_entry(&mut self, entry: &Entry) {
        match (&entry.first, &entry.second) {
            (Some(first), Some(second)) => self.compare_files(first, second),
            (Some(only), None) | (None, Some(only)) => {
                self.open_path(only);
            }
            (None, None) => {}
        }
    }
}

fn mark(status: Status) -> &'static str {
    match status {
        Status::Same => "=",
        Status::Equivalent => "≈",
        Status::Different => "≠",
        Status::OnlyFirst => "−",
        Status::OnlySecond => "+",
        Status::Unread => "!",
    }
}

/// One line of the list: the mark, the path and what there is to say.
fn line(entry: &Entry) -> String {
    let about = match entry.status {
        Status::Same => tl!("identical").to_owned(),
        Status::Equivalent => tl!("no difference that counts").to_owned(),
        Status::Different if entry.differences == 1 => tl!("1 difference").to_owned(),
        Status::Different if entry.differences > 1 => fmt(tl!("{count} differences"), &[("count", &entry.differences.to_string())]),
        Status::Different => tl!("different").to_owned(),
        Status::OnlyFirst => tl!("only in the first folder").to_owned(),
        Status::OnlySecond => tl!("only in the second folder").to_owned(),
        Status::Unread => tl!("cannot be read").to_owned(),
    };
    format!("{}  {}  —  {about}", mark(entry.status), entry.path)
}

/// One of the two folder fields with its button. Returns whether the button was clicked and whether Enter was pressed in the field.
fn folder_field(ui: &mut egui::Ui, text: &mut String, hint: &str, choose: &str, width: f32) -> (bool, bool) {
    let response = ui.add(widgets::line(text).desired_width((width - 36.0).max(60.0)).hint_text(hint));
    widgets::name_for_assistive_technology(ui, &response, hint);
    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let clicked = icons::button(ui, "folder-open", 30.0, false, choose).clicked();
    (clicked, enter)
}

/// The fields of the form, in one row (`wide`) or stacked. Returns a click and whether Enter was pressed.
pub(crate) fn form(ui: &mut egui::Ui, form: &mut FoldersForm, wide: bool) -> (Option<FolderClick>, bool) {
    let (mut click, mut enter) = (None, false);
    let mut fields = |ui: &mut egui::Ui, form: &mut FoldersForm, width: f32, glob_width: f32| {
        let (chose, entered) = folder_field(ui, &mut form.first, tl!("The first folder"), tl!("Choose the first folder"), width);
        click = chose.then_some(FolderClick::Choose(true)).or(click.take());
        enter |= entered;
        let (chose, entered) = folder_field(ui, &mut form.second, tl!("The second folder"), tl!("Choose the second folder"), width);
        click = chose.then_some(FolderClick::Choose(false)).or(click.take());
        enter |= entered;
        let glob = ui
            .add(widgets::line(&mut form.glob).desired_width(glob_width).hint_text("*.xml;*.xsd"))
            .on_hover_text(tl!("The names of the files to compare, separated by `;` (empty: all files)."));
        widgets::name_for_assistive_technology(ui, &glob, tl!("The names of the files to compare"));
        enter |= glob.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    };
    if wide {
        ui.horizontal(|ui| {
            let room = ui.available_width() - 3.0 * ui.spacing().item_spacing.x - 16.0;
            fields(ui, form, room * 0.39, (room * 0.22).max(60.0));
        });
    } else {
        let width = ui.available_width() - 8.0;
        fields(ui, form, width, width);
    }
    (click, enter)
}

/// The files of the last comparison, filling the rest of the panel.
pub(crate) fn results(ui: &mut egui::Ui, form: &mut FoldersForm) -> Option<FolderClick> {
    if form.waiting.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Comparing…"));
        });
        return None;
    }
    let found = match &form.outcome {
        None => {
            kit::help(ui, tl!("Choose two folders and press Compare Folders. Files are matched by their place under each folder."));
            return None;
        }
        Some(Err(why)) => {
            kit::banner(ui, Tone::Bad, why);
            return None;
        }
        Some(Ok(found)) => found,
    };
    let count = |status| found.count(status).to_string();
    let mut summary = fmt(
        tl!("{different} different, {first} only in the first, {second} only in the second, {equivalent} equivalent, {same} identical."),
        &[
            ("different", &count(Status::Different)),
            ("first", &count(Status::OnlyFirst)),
            ("second", &count(Status::OnlySecond)),
            ("equivalent", &count(Status::Equivalent)),
            ("same", &count(Status::Same)),
        ],
    );
    if found.count(Status::Unread) > 0 {
        summary.push(' ');
        summary.push_str(&fmt(tl!("{count} cannot be read."), &[("count", &count(Status::Unread))]));
    }
    ui.horizontal_wrapped(|ui| {
        ui.add(widgets::checkbox(&mut form.show_same, tl!("Show identical files")));
        kit::help(ui, &summary);
    });
    if found.truncated {
        kit::help(ui, tl!("The folders hold more than is compared: the list is not complete."));
    }
    if found.unreadable > 0 {
        kit::help(ui, &fmt(tl!("{count} folders could not be read."), &[("count", &found.unreadable.to_string())]));
    }
    let shown: Vec<&Entry> = found.entries.iter().filter(|e| form.show_same || e.status != Status::Same).collect();
    if shown.is_empty() {
        kit::help(ui, tl!("The folders hold the same files."));
        return None;
    }
    if shown.len() > LISTED {
        kit::help(ui, &fmt(tl!("The first {shown} files are listed."), &[("shown", &LISTED.to_string())]));
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    let mut click = None;
    egui::ScrollArea::vertical().id_salt("xmlcraft-compare-folders").auto_shrink([false, false]).show_rows(
        ui,
        ROW,
        shown.len().min(LISTED),
        |ui, rows| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for entry in shown.iter().take(rows.end).skip(rows.start) {
                let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                let text = line(entry);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text.clone()));
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, t.hover);
                }
                let color = if matches!(entry.status, Status::Same | Status::Equivalent) { t.text_muted } else { t.text };
                ui.painter().with_clip_rect(rect).text(
                    rect.left_center() + egui::vec2(6.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &text,
                    egui::FontId::monospace(12.5),
                    color,
                );
                let response = match &entry.note {
                    Some(note) => response.on_hover_text(note),
                    None => response,
                };
                if response.clicked() {
                    click = Some(FolderClick::Open((*entry).clone()));
                }
            }
        },
    );
    click
}
