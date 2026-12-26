//! Insert Snippet: a list to filter, what the chosen one will put in, and Edit My Snippets.
//!
//! The snippets and where they go are the engine's and the editor's (`xmlcraft_engine::snippets`, `Editor::insert_snippet`); here
//! they are offered for the document in front. The user's own are read from their file when the list is opened.

use std::path::{Path, PathBuf};

use egui::{CornerRadius, Rect, Sense, Stroke, vec2};
use xmlcraft_editor::{Editor, parse_snippet};
use xmlcraft_engine::snippets::{MAX_FILE_BYTES, NEW_FILE, OwnSnippet, Scope, Snippet, read_own, scope_of, snippets_for};

use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Footer, PillKind};
use crate::theme::{self, Tokens};

/// How much of the document is read to see what it is.
const HEAD_BYTES: usize = 64 * 1024;
/// How much of the selection is shown in the preview.
const PREVIEW_SELECTION: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SnippetForm {
    /// The document it was opened for.
    doc: u64,
    scope: Scope,
    found: Vec<Snippet>,
    /// What is wrong with the user's file.
    problem: Option<String>,
    /// The start of the selection, to show where it goes.
    selection: String,
    query: String,
    /// The row that is chosen, among those the filter leaves.
    selected: usize,
}

enum Action {
    Insert(usize),
    EditOwn,
    Cancel,
}

/// The name of a kind of document, as the dialog says it.
fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Xml => tl!("XML"),
        Scope::Xsd => tl!("XML Schema"),
        Scope::Xslt => tl!("XSLT"),
        Scope::Schematron => tl!("Schematron"),
        Scope::Dtd => tl!("DTD"),
        Scope::Json => tl!("JSON"),
        Scope::Yaml => tl!("YAML"),
        Scope::Html => tl!("HTML"),
        Scope::XQuery => tl!("XQuery"),
        Scope::RelaxNgCompact => tl!("RELAX NG compact"),
    }
}

/// The user's snippets in the file at `path`, and what is wrong with it. No file: none, and nothing wrong.
fn own_snippets(path: Option<&Path>) -> (Vec<OwnSnippet>, Option<String>) {
    let Some(path) = path else { return (Vec::new(), None) };
    // (The length is asked first: what is too large to be a snippet file is not read.)
    let length = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(e) => return (Vec::new(), Some(e.to_string())),
    };
    if length > MAX_FILE_BYTES as u64 {
        return (Vec::new(), Some(tl!("The file is larger than 1 MB.").to_owned()));
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            let (own, problems) = read_own(&String::from_utf8_lossy(&bytes));
            (own, problems.into_iter().next())
        }
        Err(e) => (Vec::new(), Some(e.to_string())),
    }
}

/// The text of `body` as it would be put in, and where its named stops are.
fn preview(body: &str, selection: &str, settings: &xmlcraft_editor::Settings) -> (String, Vec<std::ops::Range<usize>>) {
    let mut editor = Editor::new(selection);
    editor.set_settings(settings.clone());
    editor.set_selection(0, selection.len());
    editor.insert_snippet(&parse_snippet(body));
    let places = editor.snippet_places();
    (editor.text(), places)
}

impl XmlCraftApp {
    /// Where the user's snippets are kept (the app's own folder). Without it only the built-in ones are offered.
    pub fn set_snippets_file(&mut self, path: Option<PathBuf>) {
        self.snippets_file = path;
    }

    /// Ask which snippet to put into the document in front.
    pub(crate) fn open_insert_snippet(&mut self) {
        let Some(kind) = self.active_doc_kind() else { return };
        let Some(doc) = self.session.active_document() else { return };
        let buffer = doc.editor().buffer();
        let end = buffer.len().min(HEAD_BYTES);
        // (The cut may fall inside a character: it is moved back to the start of it.)
        let head = (end.saturating_sub(3)..=end).rev().find_map(|end| buffer.slice(0..end).ok()).unwrap_or_default();
        let caret = doc.editor().primary();
        let mut to = caret.end().min(caret.start().saturating_add(PREVIEW_SELECTION));
        while to > caret.start() && buffer.slice(caret.start()..to).is_err() {
            to = to.saturating_sub(1);
        }
        let selection = buffer.slice(caret.start()..to).unwrap_or_default();
        let (own, problem) = own_snippets(self.snippets_file.as_deref());
        let scope = scope_of(kind, &head);
        let found = snippets_for(scope, &head, &own);
        let form = SnippetForm { doc: doc.id(), scope, found, problem, selection, query: String::new(), selected: 0 };
        self.dialog = Some(Dialog::InsertSnippet(Box::new(form)));
    }

    /// Open the user's snippet file, writing one with an example first when there is none.
    pub(crate) fn edit_my_snippets(&mut self) {
        let Some(path) = self.snippets_file.clone() else {
            self.status = tl!("There is no folder to keep your snippets in.").to_owned();
            return;
        };
        if !path.exists() {
            let made = path.parent().map_or(Ok(()), std::fs::create_dir_all);
            if let Err(e) = made.and_then(|()| xmlcraft_platform::files::write_file(&path, NEW_FILE.as_bytes()).map(drop)) {
                self.status = fmt(tl!("Your snippet file could not be made: {error}"), &[("error", &e.to_string())]);
                return;
            }
        }
        self.open_path(&path);
    }

    /// Put `snippet` into the document with the id `doc`, if it is still the one in front.
    fn insert_chosen_snippet(&mut self, doc: u64, snippet: &Snippet) {
        let Some(document) = self.session.active_document_mut().filter(|d| d.id() == doc) else { return };
        let editor = document.editor_mut();
        if !editor.insert_snippet(&parse_snippet(&snippet.body)) {
            self.status = tl!("The snippet is too large to insert.").to_owned();
            return;
        }
        if editor.in_snippet() {
            self.status = tl!("Type to fill in the snippet. Tab goes to the next field, Shift+Tab back.").to_owned();
        }
        self.focus_editor = true;
    }

    pub(crate) fn show_insert_snippet(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let settings = self.session.active_document().map(|d| d.editor().settings().clone()).unwrap_or_default();
        let subtitle = match &dialog {
            Dialog::InsertSnippet(form) => {
                fmt(tl!("Snippets for {kind} documents. Choose one; Tab then moves through its fields."), &[("kind", scope_label(form.scope))])
            }
            _ => String::new(),
        };
        let (mut action, closed) =
            kit::dialog(ctx, "xmlcraft-insert-snippet", 720.0, "text-cursor-input", tl!("Insert Snippet"), &subtitle, |ui| match &mut dialog {
                Dialog::InsertSnippet(form) => form_ui(ui, form, &settings),
                _ => None,
            });
        if closed {
            action = Some(Action::Cancel);
        }
        match (action, &dialog) {
            (Some(Action::Insert(index)), Dialog::InsertSnippet(form)) => {
                if let Some(snippet) = form.found.get(index) {
                    let (doc, snippet) = (form.doc, snippet.clone());
                    self.insert_chosen_snippet(doc, &snippet);
                }
            }
            (Some(Action::EditOwn), _) => self.edit_my_snippets(),
            (Some(_), _) => self.focus_editor = true,
            (None, _) => self.dialog = Some(dialog),
        }
    }
}

/// The snippets of `form` that its filter leaves, best first, by their place in the list.
fn filtered(form: &SnippetForm) -> Vec<usize> {
    let needle = form.query.trim().to_lowercase();
    let mut found: Vec<(usize, usize)> =
        form.found.iter().enumerate().filter_map(|(i, s)| crate::palette::score(&s.title, &needle).map(|score| (score, i))).collect();
    found.sort_by_key(|(score, _)| *score);
    found.into_iter().map(|(_, i)| i).collect()
}

const LIST_WIDTH: f32 = 270.0;
const ROW_HEIGHT: f32 = 30.0;

fn form_ui(ui: &mut egui::Ui, form: &mut SnippetForm, settings: &xmlcraft_editor::Settings) -> Option<Action> {
    let t = Tokens::get(ui.ctx());
    let mut action = None;
    if let Some(problem) = &form.problem {
        kit::banner(ui, kit::Tone::Warn, &fmt(tl!("Your snippet file: {problem}"), &[("problem", problem)]));
    }
    let field = ui
        .add(egui::TextEdit::singleline(&mut form.query).hint_text(tl!("Filter snippets…")).desired_width(f32::INFINITY).font(theme::regular(14.0)));
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Filter snippets")));
    if field.changed() {
        form.selected = 0;
    }
    let shown = filtered(form);
    let last = shown.len().saturating_sub(1);
    let (down, up, enter) = ui.input(|i| (i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::Enter)));
    form.selected = form.selected.min(last);
    if down {
        form.selected = form.selected.saturating_add(1).min(last);
    } else if up {
        form.selected = form.selected.saturating_sub(1);
    }
    // (Asking for the focus that is already there would interrupt an input-method composition.)
    if !field.has_focus() {
        field.request_focus();
    }
    if enter && let Some(&index) = shown.get(form.selected) {
        action = Some(Action::Insert(index));
    }
    ui.add_space(8.0);
    let height = (kit::dialog_room(ui) - kit::FOOTER_HEIGHT - 80.0).clamp(160.0, 340.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.allocate_ui_with_layout(vec2(LIST_WIDTH, height), egui::Layout::top_down(egui::Align::Min), |ui| {
            egui::ScrollArea::vertical().id_salt("snippets").max_height(height).min_scrolled_height(height).auto_shrink([false, false]).show(
                ui,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (row, &index) in shown.iter().enumerate() {
                        let Some(snippet) = form.found.get(index) else { continue };
                        let chosen = row == form.selected;
                        let response = list_row(ui, snippet, chosen);
                        if chosen && (down || up) {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            form.selected = row;
                        }
                        if response.double_clicked() {
                            action = Some(Action::Insert(index));
                        }
                    }
                    if shown.is_empty() {
                        ui.add_space(12.0);
                        ui.label(egui::RichText::new(tl!("No snippet has that name.")).font(theme::regular(12.5)).color(t.text_muted));
                    }
                },
            );
        });
        let width = ui.available_width();
        ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down(egui::Align::Min), |ui| {
            egui::Frame::new().fill(t.field).stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(8)).inner_margin(10).show(
                ui,
                |ui| {
                    ui.set_min_size(vec2(width - 22.0, height - 22.0));
                    egui::ScrollArea::both().id_salt("snippet-preview").max_height(height - 22.0).auto_shrink([false, false]).show(ui, |ui| {
                        if let Some(snippet) = shown.get(form.selected).and_then(|&i| form.found.get(i)) {
                            let (text, places) = preview(&snippet.body, &form.selection, settings);
                            ui.add(egui::Label::new(marked(&t, &text, &places)).extend());
                        }
                    });
                },
            );
        });
    });
    if kit::pill(ui, PillKind::Ghost, Some("file-code"), tl!("Edit My Snippets…")).clicked() {
        action = Some(Action::EditOwn);
    }
    let chosen = shown.get(form.selected).copied();
    match kit::footer(ui, tl!("Cancel"), tl!("Insert"), Some("check"), chosen.is_some(), tl!("No snippet has that name.")) {
        Footer::Primary => action = chosen.map(Action::Insert),
        Footer::Cancel => action = Some(Action::Cancel),
        Footer::Nothing => {}
    }
    action
}

/// One snippet of the list: its title, and a mark when it is the user's own.
fn list_row(ui: &mut egui::Ui, snippet: &Snippet, chosen: bool) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &snippet.title));
    let press = theme::Press::track(ui, &response);
    press.wash(ui, rect, 6, chosen);
    if chosen {
        ui.painter().rect_filled(Rect::from_min_size(rect.min + vec2(0.0, 7.0), vec2(3.0, rect.height() - 14.0)), 2.0, t.accent);
    }
    let right = if snippet.own {
        let font = theme::medium(10.5);
        let drawn = ui.painter().text(rect.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, tl!("Yours"), font, t.accent_text);
        drawn.left() - 6.0
    } else {
        rect.right() - 6.0
    };
    ui.painter().with_clip_rect(Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y))).text(
        rect.left_center() + vec2(12.0, 0.0),
        egui::Align2::LEFT_CENTER,
        &snippet.title,
        theme::regular(13.0),
        t.text,
    );
    theme::hand(response)
}

/// The preview's text in the editor's face, the fields that Tab visits marked.
fn marked(t: &Tokens, text: &str, places: &[std::ops::Range<usize>]) -> egui::text::LayoutJob {
    let plain = egui::TextFormat { font_id: theme::mono(12.0), color: t.text, ..Default::default() };
    let field = egui::TextFormat { font_id: theme::mono(12.0), color: t.accent_text, background: t.accent_soft, ..Default::default() };
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    let mut places: Vec<_> = places.iter().filter(|p| !p.is_empty()).cloned().collect();
    places.sort_by_key(|p| p.start);
    for place in places {
        let (Some(before), Some(inside)) = (text.get(at..place.start), text.get(place.clone())) else { continue };
        job.append(before, 0.0, plain.clone());
        job.append(inside, 0.0, field.clone());
        at = place.end;
    }
    job.append(text.get(at..).unwrap_or_default(), 0.0, plain);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_shows_what_is_put_in_and_marks_the_fields() {
        let (text, places) = preview("<${1:name}>${selection}$0</$1>", "Tea", &xmlcraft_editor::Settings::default());
        assert_eq!(text, "<name>Tea</name>");
        let marked: Vec<&str> = places.iter().filter_map(|p| text.get(p.clone())).filter(|s| !s.is_empty()).collect();
        assert_eq!(marked, ["name", "name"]);
    }

    #[test]
    fn a_missing_file_is_no_problem_and_a_bad_one_is_said() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("snippets.jsonc");
        assert_eq!(own_snippets(Some(&path)), (Vec::new(), None));
        std::fs::write(&path, "{").expect("write");
        assert!(own_snippets(Some(&path)).1.is_some());
        std::fs::write(&path, NEW_FILE).expect("write");
        let (own, problem) = own_snippets(Some(&path));
        assert_eq!((own.len(), problem), (1, None));
    }
}
