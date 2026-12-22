//! Search, the tool window of Find and Replace in Files: a text or a regular expression looked for in the files under a folder
//! (`xmlcraft_platform::search`, on a thread), the hits listed by file, and a click on a hit opening the file at that line while the
//! panel stays where it is. A document that is open is searched as it is in the editor.
//!
//! Replace: a "Replace with" field whose hint follows the search mode (for a regular expression, how to use its groups), each hit showing
//! what it becomes, and Replace for one hit, for a file, or for everything listed. The work is `xmlcraft_platform::replace` on a thread,
//! from the text each file has then: an open document is changed in its buffer (one undoable step, not saved), any other file is written
//! (atomically, in its own encoding; no undo), and a file that changed or cannot be written is skipped and named. Replace all, and a
//! file's replace when it writes files, asks first. The form and the last result live in the app, so they are there whenever the panel
//! is shown again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use xmlcraft_editor::find::{Matcher, Query};
use xmlcraft_platform::replace::{Replaced, Request, Scope, replace_in_files};
use xmlcraft_platform::search::{Found, MAX_LINE, OpenText, Options, is_under, preview, real_path, search_folder};

use crate::dialog::Dialog;
use crate::find_bar::{group_help, replacement_hint};
use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, FooterAction, PillKind, Tone};
use crate::{Panel, XmlCraftApp, icons, widgets};

/// The most rows (file names and hits) the list draws.
const LISTED: usize = 1_000;
/// The height of a row of the list.
const ROW: f32 = 22.0;
/// The longest selection that is taken as what to look for (in characters).
const SELECTION_PATTERN: usize = 200;
/// The most skipped files the status line names (the panel lists them all).
const SKIPS_IN_STATUS: usize = 3;
/// The most skipped files the panel lists.
const SKIPS_LISTED: usize = 50;
/// The most file names each list of the confirmation shows.
const NAMED_IN_CONFIRM: usize = 8;
/// The most characters of a line shown before its match (fewer in a narrow panel: a quarter of what the row has room for).
const BEFORE_MATCH: usize = 40;
/// About how wide a character of the list's monospace font is, for that quarter.
const CHAR_WIDTH: f32 = 7.5;

/// What a search was made with: its hits are matches of this, in this folder.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Searched {
    query: Query,
    folder: String,
    glob: String,
}

/// The form of the Search tool window and what it found last.
#[derive(Clone, Debug)]
pub(crate) struct SearchTool {
    folder: String,
    pattern: String,
    glob: String,
    regex: bool,
    case_sensitive: bool,
    whole_word: bool,
    replacement: String,
    /// The search being waited for.
    waiting: Option<u64>,
    outcome: Option<Result<Found, String>>,
    /// What the outcome was searched with.
    searched: Option<Searched>,
    /// Give the keyboard to the pattern field at the next frame.
    focus: bool,
    /// The same for the Replace field.
    focus_replacement: bool,
    /// The replace being waited for.
    replacing: Option<u64>,
    /// What the last replace did: whether something was skipped, and the lines to show above the list.
    report: Option<(bool, String)>,
    /// The typed pattern, compiled (for the hint of the Replace field).
    compiled: Option<(Query, Option<Arc<Matcher>>)>,
    /// What the replacement makes of each hit of the outcome, in the order of the list, for the outcome numbered `.0` and the
    /// replacement `.1`.
    previews: Option<(u64, String, Vec<Option<String>>)>,
    /// Counts the outcomes, so that the previews know theirs.
    outcomes: u64,
    /// The person is replacing (the Replace field had the keyboard, or Replace in Files opened the panel): an empty replacement then
    /// shows as deleting each match. Without it an empty Replace field is just a search.
    replace_mode: bool,
    /// The open documents the search being waited for read, with the versions it read: if one changes before the answer comes, the
    /// answer is out of date and the search runs again.
    read_versions: Vec<(PathBuf, u64)>,
}

impl Default for SearchTool {
    fn default() -> Self {
        Self {
            folder: String::new(),
            pattern: String::new(),
            glob: String::new(),
            regex: false,
            case_sensitive: true,
            whole_word: false,
            replacement: String::new(),
            waiting: None,
            outcome: None,
            searched: None,
            focus: false,
            focus_replacement: false,
            replacing: None,
            report: None,
            compiled: None,
            previews: None,
            outcomes: 0,
            replace_mode: false,
            read_versions: Vec::new(),
        }
    }
}

impl SearchTool {
    fn query(&self) -> Query {
        Query { pattern: self.pattern.clone(), regex: self.regex, case_sensitive: self.case_sensitive, whole_word: self.whole_word }
    }

    fn options(&self) -> Options {
        let mut options = Options::new(self.query());
        options.glob = self.glob.clone();
        options
    }

    fn form(&self) -> Searched {
        Searched { query: self.query(), folder: self.folder.trim().to_owned(), glob: self.glob.clone() }
    }

    fn busy(&self) -> bool {
        self.waiting.is_some() || self.replacing.is_some()
    }

    /// Whether a search can start: there is something to look for and somewhere to look, and nothing is running.
    fn can_run(&self) -> bool {
        !self.busy() && !self.pattern.is_empty() && !self.folder.trim().is_empty()
    }

    /// The hint of the Replace field, for the typed pattern (compiled once for each change).
    fn hint(&mut self) -> String {
        let query = self.query();
        if self.compiled.as_ref().is_none_or(|(q, _)| *q != query) {
            let matcher = if query.regex { Matcher::new(&query).ok().map(Arc::new) } else { None };
            self.compiled = Some((query.clone(), matcher));
        }
        replacement_hint(&query, self.compiled.as_ref().and_then(|(_, m)| m.as_deref()))
    }

    /// The files and hits of the outcome, if the search succeeded.
    fn found(&self) -> Option<&Found> {
        self.outcome.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// Why nothing listed can be replaced now, if so.
    fn replace_blocked(&self) -> Option<&'static str> {
        if self.busy() {
            return Some(tl!("A search or a replace is running."));
        }
        let Some(found) = self.found() else { return Some(tl!("Find first: what is replaced is what the list shows.")) };
        if self.searched.as_ref() != Some(&self.form()) {
            return Some(tl!("The search was changed after the list was made: press Find first."));
        }
        if found.files.is_empty() {
            return Some(tl!("There is nothing to replace."));
        }
        None
    }

    /// Why Replace all cannot be used now, if so.
    fn all_blocked(&self) -> Option<&'static str> {
        self.replace_blocked().or_else(|| {
            self.found()
                .filter(|f| f.truncated)
                .map(|_| tl!("A limit cut the list short: narrow the search, so that everything that is replaced is listed."))
        })
    }

    /// Why the file at `index` of the list cannot be replaced in now, if so: the last file of a list a limit cut short may have more hits.
    fn file_blocked(&self, index: usize) -> Option<&'static str> {
        self.replace_blocked().or_else(|| {
            self.found()
                .filter(|f| f.truncated && index + 1 == f.files.len())
                .map(|_| tl!("A limit cut this file's hits short: narrow the search to replace in it."))
        })
    }

    /// Work out what the replacement makes of each hit, when the outcome or the replacement changed.
    fn refresh_previews(&mut self) {
        // An empty replacement deletes the matches: shown as such once the person is replacing, not while they only search.
        if self.replacement.is_empty() && !self.replace_mode {
            self.previews = None;
            return;
        }
        if self.previews.as_ref().is_some_and(|(n, r, _)| *n == self.outcomes && *r == self.replacement) {
            return;
        }
        let (Some(found), Some(searched)) = (self.found(), &self.searched) else {
            self.previews = None;
            return;
        };
        let Ok(matcher) = Matcher::new(&searched.query) else {
            self.previews = None;
            return;
        };
        let shown = found.files.iter().flat_map(|f| &f.hits).take(LISTED).map(|hit| preview(&matcher, hit, &self.replacement)).collect();
        self.previews = Some((self.outcomes, self.replacement.clone(), shown));
    }
}

/// What a click in the list asks for.
enum Act {
    /// Open this file at this line and column.
    Jump(PathBuf, usize, usize),
    /// Replace the hit at this line and column of this file.
    Hit(PathBuf, usize, usize),
    /// Replace in the file at this place of the list.
    File(usize),
}

/// Replace in Files asks before it changes files: how many replacements in how many files, which are open in the editor (changed there,
/// undoable, not saved) and which are not (written now, no undo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReplaceConfirm {
    scope: Scope,
    count: usize,
    open: Vec<String>,
    closed: Vec<String>,
}

impl XmlCraftApp {
    /// Edit ▸ Find in Files: show the Search panel, put the keyboard in its pattern field, and take a selection on one line as what
    /// to look for. The folder is the shown document's, else the working directory, unless one was typed before. False when the panel
    /// cannot be shown.
    pub(crate) fn open_search(&mut self) -> bool {
        if cfg!(target_arch = "wasm32") {
            self.status = tl!("Find in Files needs the desktop app: the browser cannot read folders.").to_owned();
            return false;
        }
        if self.search.folder.is_empty() {
            let project = self.project_folder().map(Path::to_path_buf);
            self.search.folder = project
                .or_else(|| self.document_folder())
                .or_else(|| std::env::current_dir().ok())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        if let Some(doc) = self.session.active_document() {
            let selection = doc.editor().primary();
            if !selection.is_empty()
                && let Ok(text) = doc.editor().buffer().slice(selection.start()..selection.end())
                && !text.contains(['\n', '\r'])
                && text.chars().count() <= SELECTION_PATTERN
            {
                self.search.pattern = text.to_string();
                self.search.regex = false;
            }
        }
        if let Err(e) = self.workbench.reveal(Panel::Search) {
            self.status = fmt(tl!("{panel} cannot be shown: {reason}"), &[("panel", Panel::Search.title()), ("reason", &e.to_string())]);
            return false;
        }
        self.search.focus = true;
        self.search.focus_replacement = false;
        self.search.replace_mode = !self.search.replacement.is_empty();
        true
    }

    /// Find in Files in `folder` (a folder of the Project panel).
    pub(crate) fn open_search_in(&mut self, folder: &Path) -> bool {
        self.search.folder = folder.to_string_lossy().into_owned();
        self.open_search()
    }

    /// Replace in Files: Find in Files with the keyboard in the Replace field. False when the panel cannot be shown.
    pub(crate) fn open_replace_in_files(&mut self) -> bool {
        if !self.open_search() {
            return false;
        }
        self.search.focus = false;
        self.search.focus_replacement = true;
        self.search.replace_mode = true;
        true
    }

    /// The folder of the document being shown, when it is a file.
    fn document_folder(&self) -> Option<PathBuf> {
        self.session.active_document().and_then(|d| d.path()).and_then(Path::parent).map(Path::to_path_buf)
    }

    /// The documents open in the editor whose files are under `folder`, as they are now: searched and replaced in instead of their files.
    pub(super) fn open_texts(&self, folder: &Path) -> Vec<OpenText> {
        // By real paths: a document is the file the search walks to, however either path is spelled.
        let real = real_path(folder);
        self.session
            .documents()
            .iter()
            .filter_map(|doc| {
                let path = doc.path().filter(|p| is_under(p, &real))?;
                Some(OpenText::new(path.to_path_buf(), doc.editor().text(), doc.editor().settings().eol, doc.editor().state_id()))
            })
            .collect()
    }

    /// Search, as Find does, without running a frame, so that the answer is taken in a later frame at the earliest (for tests).
    #[doc(hidden)]
    pub fn find_in_files(&mut self) {
        if self.search.can_run() {
            self.run_search(true);
        }
    }

    /// Search with what the form says. `by_hand`: the person asked (Find, Enter), so the report of the last replace goes.
    fn run_search(&mut self, by_hand: bool) {
        if by_hand {
            self.search.report = None;
        }
        self.generate_serial += 1;
        let serial = self.generate_serial;
        let form = self.search.form();
        let folder = PathBuf::from(&form.folder);
        let mut options = self.search.options();
        options.open = self.open_texts(&folder);
        let read_versions = options.open.iter().map(|o| (o.path.clone(), o.version)).collect();
        // What the last search found is not what this one asks: it goes (with its previews) instead of being shown under the new query.
        self.search.outcome = None;
        self.search.previews = None;
        match self.spawn_http(move || Outcome::Files { serial, result: search_folder(&folder, &options).map_err(|e| e.to_string()) }) {
            Ok(()) => {
                self.search.waiting = Some(serial);
                self.search.searched = Some(form);
                self.search.read_versions = read_versions;
            }
            Err(why) => self.search.outcome = Some(Err(why)),
        }
    }

    /// Whether an open document the search read has changed (or was closed) since.
    fn read_documents_changed(&self) -> bool {
        self.search.read_versions.iter().any(|(path, version)| {
            self.document_at(path).and_then(|i| self.session.documents().get(i)).is_none_or(|doc| doc.editor().state_id() != *version)
        })
    }

    /// The answer of a search, whatever else is open; a hidden Search panel gets the rail's attention dot.
    pub(crate) fn search_answered(&mut self, serial: u64, result: Result<Found, String>) {
        if self.search.waiting != Some(serial) {
            return;
        }
        self.search.waiting = None;
        // A document the search read changed while it ran (an Undo just after a replace, say): its hits would be out of date.
        if result.is_ok() && self.read_documents_changed() && self.search.can_run() {
            self.run_search(false);
            return;
        }
        self.search.outcome = Some(result);
        self.search.outcomes += 1;
        self.workbench.set_attention(Panel::Search);
    }

    /// Replace what `scope` says, on a thread, with what the list was searched with.
    fn start_replace(&mut self, scope: Scope) {
        let Some(searched) = self.search.searched.clone() else { return };
        if self.search.replace_blocked().is_some() {
            return;
        }
        self.generate_serial += 1;
        let serial = self.generate_serial;
        let folder = PathBuf::from(&searched.folder);
        let mut options = Options::new(searched.query);
        options.glob = searched.glob;
        options.open = self.open_texts(&folder);
        let request = Request { folder, options, replacement: self.search.replacement.clone(), scope, apply: true };
        let job = move || Outcome::Replaced { serial, result: replace_in_files(&request, &|_| Ok(())).map_err(|e| e.to_string()) };
        match self.spawn_http(job) {
            Ok(()) => self.search.replacing = Some(serial),
            Err(why) => self.search.report = Some((true, why)),
        }
    }

    /// Replace all (in the files listed), after asking.
    fn ask_replace_all(&mut self) {
        let Some(found) = self.search.found() else { return };
        let files: Vec<(PathBuf, usize)> = found.files.iter().map(|f| (f.path.clone(), f.hits.len())).collect();
        let scope = Scope::Files(files.iter().map(|(p, _)| p.clone()).collect());
        self.ask_replace(scope, &files, true);
    }

    /// Replace in the file at `index` of the list: at once if it is open in the editor, after asking if it would be written.
    fn ask_replace_file(&mut self, index: usize) {
        let Some(file) = self.search.found().and_then(|f| f.files.get(index)) else { return };
        let files = vec![(file.path.clone(), file.hits.len())];
        self.ask_replace(Scope::Files(vec![file.path.clone()]), &files, false);
    }

    fn ask_replace(&mut self, scope: Scope, files: &[(PathBuf, usize)], always: bool) {
        let folder = self.search.folder.clone();
        let (mut open, mut closed) = (Vec::new(), Vec::new());
        for (path, _) in files {
            let name = shown(path, &folder);
            if self.document_at(path).is_some() {
                open.push(name);
            } else {
                closed.push(name);
            }
        }
        let count = files.iter().map(|(_, n)| n).sum();
        if !always && closed.is_empty() {
            self.start_replace(scope);
        } else if self.dialog.is_none() {
            self.dialog = Some(Dialog::ReplaceInFiles(Box::new(ReplaceConfirm { scope, count, open, closed })));
        }
    }

    /// The place of the document open from the file at `path` (by its path, or by its real path).
    fn document_at(&self, path: &Path) -> Option<usize> {
        let docs = self.session.documents();
        docs.iter().position(|d| d.path() == Some(path)).or_else(|| {
            let real = real_path(path);
            docs.iter().position(|d| d.path().is_some_and(|p| real_path(p) == real))
        })
    }

    /// The confirmation of Replace in Files.
    pub(crate) fn show_replace_confirm(&mut self, ctx: &egui::Context) {
        let Some(Dialog::ReplaceInFiles(confirm)) = self.dialog.clone() else { return };
        let files = confirm.open.len() + confirm.closed.len();
        let title = fmt(tl!("Replace {count} matches in {files} files?"), &[("count", &confirm.count.to_string()), ("files", &files.to_string())]);
        let with = if self.search.replacement.is_empty() {
            tl!("Each is deleted (the replacement is empty).").to_owned()
        } else {
            fmt(tl!("Each becomes “{replacement}”."), &[("replacement", &self.search.replacement)])
        };
        let mut answer = None;
        let names = |list: &[String]| {
            let mut text = list.iter().take(NAMED_IN_CONFIRM).cloned().collect::<Vec<_>>().join(", ");
            if list.len() > NAMED_IN_CONFIRM {
                text.push_str(&fmt(tl!(" and {more} more"), &[("more", &(list.len() - NAMED_IN_CONFIRM).to_string())]));
            }
            text
        };
        let (_, escaped) = kit::question(ctx, "xmlcraft-replace-in-files", 460.0, "replace", Tone::Warn, &title, &with, |ui| {
            if !confirm.open.is_empty() {
                ui.add_space(kit::GAP_GROUP);
                kit::banner(
                    ui,
                    Tone::Neutral,
                    &fmt(
                        tl!("Open in the editor ({n}): changed there, not saved; Undo takes it back. {names}"),
                        &[("n", &confirm.open.len().to_string()), ("names", &names(&confirm.open))],
                    ),
                );
            }
            if !confirm.closed.is_empty() {
                ui.add_space(kit::GAP_GROUP);
                kit::banner(
                    ui,
                    Tone::Warn,
                    &fmt(
                        tl!("Not open ({n}): written to disk now. This cannot be undone. {names}"),
                        &[("n", &confirm.closed.len().to_string()), ("names", &names(&confirm.closed))],
                    ),
                );
            }
            match kit::actions(ui, &[(tl!("Replace"), PillKind::Primary), (tl!("Cancel"), PillKind::Secondary)]) {
                Some(0) => answer = Some(true),
                Some(_) => answer = Some(false),
                None => {}
            }
        });
        match answer {
            Some(true) => {
                self.dialog = None;
                self.start_replace(confirm.scope);
            }
            Some(false) => self.dialog = None,
            None if escaped => self.dialog = None,
            None => {}
        }
    }

    /// What a replace did: the edits of open documents made in their buffers (one step each, if the document is still as it was), the
    /// status line and the report, and the search again, so that the list shows what is left.
    pub(crate) fn replace_answered(&mut self, serial: u64, result: Result<Replaced, String>) {
        if self.search.replacing != Some(serial) {
            return;
        }
        self.search.replacing = None;
        let done = match result {
            Ok(done) => done,
            Err(why) => {
                self.status = fmt(tl!("Nothing was replaced: {why}"), &[("why", &why)]);
                self.search.report = Some((true, self.status.clone()));
                return;
            }
        };
        let folder = self.search.folder.clone();
        let mut skipped: Vec<(String, String)> = done.skipped.iter().map(|s| (shown(&s.path, &folder), s.why.to_string())).collect();
        let (mut count, mut files) = (0usize, 0usize);
        for file in &done.files {
            let applied = match &file.open {
                None => file.written,
                Some(edits) => {
                    let doc = self.document_at(&file.path).and_then(|i| self.session.document_mut(i));
                    match doc {
                        Some(doc) if doc.editor().state_id() == edits.version => doc.editor_mut().apply_edits(&edits.edits),
                        _ => false,
                    }
                }
            };
            if applied {
                count += file.count;
                files += 1;
            } else if file.open.is_some() {
                skipped.push((shown(&file.path, &folder), tl!("it was changed in the editor while it was being replaced in").to_owned()));
            }
        }
        let mut status = fmt(tl!("Replaced {count} in {files} files"), &[("count", &count.to_string()), ("files", &files.to_string())]);
        let mut report = status.clone();
        if !skipped.is_empty() {
            let named: Vec<String> = skipped.iter().take(SKIPS_IN_STATUS).map(|(p, why)| format!("{p} ({why})")).collect();
            status.push_str(&fmt(tl!("; {n} skipped: {names}"), &[("n", &skipped.len().to_string()), ("names", &named.join("; "))]));
            if skipped.len() > SKIPS_IN_STATUS {
                status.push_str(" …");
            }
            report.push_str(&fmt(tl!("; {n} skipped:"), &[("n", &skipped.len().to_string())]));
            for (path, why) in skipped.iter().take(SKIPS_LISTED) {
                report.push_str(&format!("\n{path}: {why}"));
            }
        }
        // Files that were written but whose folder could not be flushed: replaced, and the person is told the change may not survive a
        // power cut.
        let unflushed: Vec<&str> = done.files.iter().filter_map(|f| f.not_flushed.as_deref()).collect();
        for warning in unflushed.iter().take(SKIPS_LISTED) {
            report.push_str(&format!("\n{warning}"));
        }
        self.status = status;
        self.search.report = Some((!skipped.is_empty() || !unflushed.is_empty(), report));
        if self.search.can_run() {
            self.run_search(false);
        }
    }
}

/// The path as the list shows it: relative to the folder searched.
fn shown(path: &Path, folder: &str) -> String {
    path.strip_prefix(folder.trim()).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// The body of the Search panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    if cfg!(target_arch = "wasm32") {
        widgets::empty_state(ui, 12.0, tl!("Find in Files needs the desktop app"), tl!("The browser cannot read folders."));
        return;
    }
    app.search.refresh_previews();
    let can = app.search.can_run();
    let all_blocked = app.search.all_blocked();
    let replace_all = match app.search.found() {
        // A narrow panel has room for the short name only (the counts are in the summary above the list).
        Some(found) if !found.files.is_empty() && !kit::narrow(ui) => {
            let hits: usize = found.files.iter().map(|f| f.hits.len()).sum();
            fmt(tl!("Replace all ({hits} in {files} files)"), &[("hits", &hits.to_string()), ("files", &found.files.len().to_string())])
        }
        _ => tl!("Replace all").to_owned(),
    };
    let actions = [
        FooterAction {
            label: tl!("Find"),
            icon: Some("search"),
            kind: PillKind::Primary,
            enabled: can,
            why_not: tl!("Type what to find and a folder first."),
        },
        FooterAction {
            label: &replace_all,
            icon: if kit::narrow(ui) { None } else { Some("replace") },
            kind: PillKind::Secondary,
            enabled: all_blocked.is_none(),
            why_not: all_blocked.unwrap_or_default(),
        },
    ];
    let clicked = kit::tool_footer_actions(ui, &actions);
    let mut run = clicked == Some(0);
    let hint = app.search.hint();
    let act = kit::tool_body(ui, false, |ui| {
        run |= form(ui, &mut app.search, &hint);
        results(ui, &app.search)
    });
    if run && app.search.can_run() {
        app.run_search(true);
    }
    if clicked == Some(1) && app.search.all_blocked().is_none() {
        app.ask_replace_all();
    }
    match act {
        Some(Act::Jump(path, line, column)) => {
            if app.open_path(&path) {
                app.go_to_line(&format!("{line}:{column}"));
            }
        }
        Some(Act::Hit(path, line, column)) => app.start_replace(Scope::Hit { path, line, column }),
        Some(Act::File(index)) => app.ask_replace_file(index),
        None => {}
    }
}

/// A text field of the form, named for assistive technology. True when Enter was pressed in it.
fn field(ui: &mut egui::Ui, text: &mut String, hint: &str, name: &str, width: f32) -> (egui::Response, bool) {
    let response = ui.add(widgets::line(text).desired_width(width).hint_text(hint));
    widgets::name_for_assistive_technology(ui, &response, name);
    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    (response, enter)
}

/// A small label above a field (narrow panels).
fn caption(ui: &mut egui::Ui, text: &str) {
    let t = crate::theme::Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(text).font(crate::theme::medium(11.5)).color(t.text_muted));
}

/// The three search options, as small toggles.
fn options(ui: &mut egui::Ui, tool: &mut SearchTool) {
    kit::mark_toggle(ui, &mut tool.regex, ".*", tl!("Regular expression"));
    kit::mark_toggle(ui, &mut tool.case_sensitive, "Aa", tl!("Match case"));
    kit::mark_toggle(ui, &mut tool.whole_word, "W", tl!("Whole word"));
}

/// A panel at least this wide has the whole form on one row.
const ONE_ROW: f32 = 760.0;
/// The width the three option toggles take, with their gaps.
const OPTIONS_WIDTH: f32 = 3.0 * 34.0;

/// The form: in a wide panel on one row (the pattern, its options, the folder and the file names), in a middling one on two (the
/// pattern and its options, then the folder and the file names); in a narrow one stacked, labels above the fields. The Replace field is
/// on a row of its own under it, as wide as the pattern field, with how to use the groups of a regular expression beside it (under it,
/// in a narrow panel). True when Enter was pressed in a field.
fn form(ui: &mut egui::Ui, tool: &mut SearchTool, hint: &str) -> bool {
    let narrow = kit::narrow(ui);
    let one_row = ui.available_width() >= ONE_ROW;
    let mut submit = false;
    let skipped =
        tl!("Folders that start with a dot, node_modules and target are skipped; links are not followed; files that are not text are skipped.");
    let (pattern_hint, folder_hint) = (tl!("Text or regular expression"), tl!("Folder"));
    let glob_hint = tl!("File names: *.xml;*.xsd (empty: all files)");
    let folder_and_glob = |ui: &mut egui::Ui, tool: &mut SearchTool, room: f32| {
        let (folder, enter) = field(ui, &mut tool.folder, folder_hint, tl!("The folder to search"), room * 0.6);
        folder.on_hover_text(skipped);
        let (_, enter_glob) = field(ui, &mut tool.glob, glob_hint, tl!("The names of the files to search"), room * 0.4);
        enter || enter_glob
    };
    let (pattern, replacement) = if narrow {
        caption(ui, tl!("Find what"));
        let (response, enter) = field(ui, &mut tool.pattern, pattern_hint, tl!("What to find"), ui.available_width());
        submit |= enter;
        ui.horizontal(|ui| options(ui, tool));
        caption(ui, tl!("Replacement"));
        let (replacement, enter) = field(ui, &mut tool.replacement, hint, tl!("Replace with"), ui.available_width());
        submit |= enter;
        if tool.regex {
            kit::help(ui, group_help());
        }
        caption(ui, tl!("Folder"));
        let (folder, enter) = field(ui, &mut tool.folder, folder_hint, tl!("The folder to search"), ui.available_width());
        folder.on_hover_text(skipped);
        submit |= enter;
        caption(ui, tl!("File names"));
        let (_, enter) = field(ui, &mut tool.glob, glob_hint, tl!("The names of the files to search"), ui.available_width());
        submit |= enter;
        (response, replacement)
    } else {
        let (response, width) = if one_row {
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let room = (ui.available_width() - OPTIONS_WIDTH - 3.0 * gap).max(0.0);
                let (response, enter) = field(ui, &mut tool.pattern, pattern_hint, tl!("What to find"), room * 0.4);
                submit |= enter;
                options(ui, tool);
                submit |= folder_and_glob(ui, tool, room * 0.6);
                (response, room * 0.4)
            })
            .inner
        } else {
            let pattern = ui
                .horizontal(|ui| {
                    let width = (ui.available_width() - OPTIONS_WIDTH).max(80.0);
                    let (response, enter) = field(ui, &mut tool.pattern, pattern_hint, tl!("What to find"), width);
                    submit |= enter;
                    options(ui, tool);
                    (response, width)
                })
                .inner;
            ui.horizontal(|ui| {
                let room = (ui.available_width() - ui.spacing().item_spacing.x).max(0.0);
                submit |= folder_and_glob(ui, tool, room);
            });
            pattern
        };
        let replacement = ui
            .horizontal(|ui| {
                let (replacement, enter) = field(ui, &mut tool.replacement, hint, tl!("Replace with"), width);
                submit |= enter;
                if tool.regex {
                    let t = crate::theme::Tokens::get(ui.ctx());
                    ui.add(egui::Label::new(egui::RichText::new(group_help()).font(crate::theme::regular(11.5)).color(t.text_faint)).truncate());
                }
                replacement
            })
            .inner;
        (response, replacement)
    };
    if std::mem::take(&mut tool.focus) {
        pattern.request_focus();
    }
    // Once something is typed the hint is gone: the field still says what it is on hover.
    let replacement = replacement.on_hover_text(tl!("Replace with: what each match becomes"));
    if replacement.has_focus() || replacement.changed() {
        tool.replace_mode = true;
    }
    if std::mem::take(&mut tool.focus_replacement) {
        replacement.request_focus();
    }
    submit
}

/// The line of a hit cut into what is before the match (at most `before_match` characters of it, the line's indentation left out),
/// the match as it shows on one line, and what follows it on the line. `line` and `matched` are as a search keeps them, cut after
/// [`MAX_LINE`] characters: where a cut leaves out what is shown, an explicit `…` says so (the text kept before a match the cut never
/// reached is not shown as if it led up to the match).
fn around_match(line: &str, column: usize, matched: &str, before_match: usize) -> (String, String, String) {
    let start = column.saturating_sub(1);
    let kept = line.chars().count();
    let line_cut = kept >= MAX_LINE;
    let before = if line_cut && start >= kept {
        // The line was cut before the match began: what led up to it is not known.
        "…".to_owned()
    } else {
        let before: String = line.chars().take(start).collect();
        let before = before.trim_start();
        let count = before.chars().count();
        if count > before_match { format!("…{}", before.chars().skip(count - before_match).collect::<String>()) } else { before.to_owned() }
    };
    let matched_cut = matched.chars().count() >= MAX_LINE;
    let (shown, more) = match matched.split_once('\n') {
        Some((first, _)) => (format!("{}⏎…", first.trim_end_matches('\r')), true),
        None if matched_cut => (format!("{matched}…"), true),
        None => (matched.to_owned(), false),
    };
    let end = start.saturating_add(matched.chars().count());
    let after = if more || end > kept {
        String::new()
    } else {
        let mut after: String = line.chars().skip(end).collect();
        if line_cut {
            after.push('…');
        }
        after
    };
    (before, shown, after)
}

/// What the last search found, filling the rest of the panel, and what the last replace did. Returns what was clicked.
fn results(ui: &mut egui::Ui, tool: &SearchTool) -> Option<Act> {
    ui.add_space(kit::GAP);
    if tool.waiting.is_some() || tool.replacing.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if tool.replacing.is_some() { tl!("Replacing…") } else { tl!("Searching…") });
        });
    }
    if let Some((skipped, report)) = &tool.report {
        kit::banner(ui, if *skipped { Tone::Warn } else { Tone::Good }, report);
        ui.add_space(kit::GAP);
    }
    let found = match &tool.outcome {
        None => {
            if tool.waiting.is_none() {
                kit::help(ui, tl!("Type what to find and press Enter. The hits are listed here; a click opens the file at the line."));
            }
            return None;
        }
        Some(Err(message)) => {
            kit::banner(ui, Tone::Bad, message);
            return None;
        }
        Some(Ok(found)) => found,
    };
    let hits: usize = found.files.iter().map(|f| f.hits.len()).sum();
    let mut summary = fmt(
        tl!("{hits} hits in {files} files; {searched} files searched."),
        &[("hits", &hits.to_string()), ("files", &found.files.len().to_string()), ("searched", &found.searched.to_string())],
    );
    if found.skipped > 0 {
        summary.push(' ');
        summary.push_str(&fmt(tl!("{skipped} were skipped (not text, or not readable)."), &[("skipped", &found.skipped.to_string())]));
    }
    if found.truncated {
        summary.push(' ');
        summary.push_str(tl!("There is more: a limit cut the search short. Narrow it down."));
    }
    kit::help(ui, &summary);
    let t = crate::theme::Tokens::get(ui.ctx());
    let (removed, removed_fill) = kit::tone_colors(&t, Tone::Bad);
    let (added, added_fill) = kit::tone_colors(&t, Tone::Good);
    let previews = tool.previews.as_ref().map(|(_, _, p)| p);
    let hit_blocked = tool.replace_blocked();
    let mut act = None;
    let mut drawn = 0;
    let mut hit_index = 0usize;
    egui::ScrollArea::vertical().id_salt("search-results").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        'files: for (file_index, file) in found.files.iter().enumerate() {
            if drawn >= LISTED {
                break;
            }
            let name = shown(&file.path, &tool.folder);
            let mut head = format!("{name}  ({})", file.hits.len());
            if file.open {
                head.push_str(tl!("  · open"));
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::hover());
            let button = egui::Rect::from_min_size(egui::pos2(rect.right() - ROW, rect.top()), egui::vec2(ROW, ROW));
            let mut label = ui.new_child(
                egui::UiBuilder::new().max_rect(rect.with_max_x(button.left() - 4.0)).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            label.add(egui::Label::new(egui::RichText::new(head).strong()).truncate());
            if small_replace(ui, button, &fmt(tl!("Replace in {file}"), &[("file", &name)]), tool.file_blocked(file_index)) {
                act = Some(Act::File(file_index));
            }
            drawn += 1;
            for hit in &file.hits {
                if drawn >= LISTED {
                    break 'files;
                }
                drawn += 1;
                let after = previews.and_then(|p| p.get(hit_index)).map(|p| p.clone().unwrap_or_else(|| "…".to_owned()));
                hit_index += 1;
                let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                let mut text = format!("{}:{}   {}", hit.line, hit.column, hit.text.trim());
                if let Some(after) = &after {
                    text.push_str(&format!("   {} → {after}", hit.matched));
                }
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text.clone()));
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, t.hover);
                }
                let fits = (rect.width() / CHAR_WIDTH / 4.0).max(4.0) as usize;
                let (before, matched, rest) = around_match(&hit.text, hit.column, &hit.matched, fits.min(BEFORE_MATCH));
                let mono = egui::FontId::monospace(12.5);
                let format = |color: egui::Color32| egui::TextFormat { font_id: mono.clone(), color, ..Default::default() };
                let mut job = egui::text::LayoutJob::default();
                job.append(&format!("{}:{}  ", hit.line, hit.column), 0.0, format(t.text_muted));
                job.append(&before, 0.0, format(t.text));
                match &after {
                    Some(after) => {
                        let struck = egui::TextFormat { background: removed_fill, strikethrough: egui::Stroke::new(1.0, removed), ..format(removed) };
                        job.append(&matched, 0.0, struck);
                        job.append(after, 0.0, egui::TextFormat { background: added_fill, ..format(added) });
                    }
                    None => job.append(&matched, 0.0, egui::TextFormat { background: t.accent_soft, ..format(t.text) }),
                }
                job.append(&rest, 0.0, format(t.text));
                let text_rect = rect.with_min_x(rect.left() + 14.0).with_max_x(rect.right() - ROW - 4.0);
                job.wrap =
                    egui::text::TextWrapping { max_width: text_rect.width().max(0.0), max_rows: 1, break_anywhere: true, ..Default::default() };
                let galley = ui.painter().layout_job(job);
                let at = egui::pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0);
                ui.painter().with_clip_rect(text_rect).galley(at, galley, t.text);
                let button = egui::Rect::from_min_size(egui::pos2(rect.right() - ROW, rect.top()), egui::vec2(ROW, ROW));
                let name = fmt(
                    tl!("Replace {line}:{column} in {file}"),
                    &[("line", &hit.line.to_string()), ("column", &hit.column.to_string()), ("file", &name)],
                );
                if small_replace(ui, button, &name, hit_blocked) {
                    act = Some(Act::Hit(file.path.clone(), hit.line, hit.column));
                } else if crate::theme::hand(response).clicked() {
                    act = Some(Act::Jump(file.path.clone(), hit.line, hit.column));
                }
            }
        }
    });
    act
}

/// The small Replace button at the end of a row of the list, named `name`; greyed, saying why, when `blocked`. True when clicked.
fn small_replace(ui: &mut egui::Ui, rect: egui::Rect, name: &str, blocked: Option<&str>) -> bool {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let response = child.add_enabled_ui(blocked.is_none(), |ui| icons::button(ui, "replace", ROW, false, name)).inner;
    let response = match blocked {
        Some(why) => response.on_disabled_hover_text(why),
        None => response,
    };
    response.clicked() && blocked.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_shown_relative_to_the_folder_searched() {
        assert_eq!(shown(Path::new("/p/sub/a.xml"), "/p"), "sub/a.xml");
        assert_eq!(shown(Path::new("/q/a.xml"), "/p"), "/q/a.xml");
    }

    #[test]
    fn the_form_asks_for_what_was_typed() {
        let mut tool = SearchTool { folder: "/p".to_owned(), ..SearchTool::default() };
        assert!(!tool.can_run(), "nothing to look for yet");
        tool.pattern = "x".to_owned();
        tool.glob = "*.xml".to_owned();
        tool.whole_word = true;
        assert!(tool.can_run());
        let options = tool.options();
        assert_eq!(
            (options.query.pattern.as_str(), options.glob.as_str(), options.query.whole_word, options.query.regex),
            ("x", "*.xml", true, false)
        );
        tool.waiting = Some(1);
        assert!(!tool.can_run(), "one search at a time");
        tool.waiting = None;
        tool.replacing = Some(2);
        assert!(!tool.can_run(), "and not while replacing");
    }

    #[test]
    fn a_line_is_cut_around_its_match() {
        assert_eq!(around_match("    <a>x</a>", 8, "x", BEFORE_MATCH), ("<a>".to_owned(), "x".to_owned(), "</a>".to_owned()));
        let long = format!("{}x end", "y".repeat(100));
        let (before, matched, after) = around_match(&long, 101, "x", BEFORE_MATCH);
        assert_eq!((before.chars().count(), before.starts_with('…'), matched.as_str(), after.as_str()), (BEFORE_MATCH + 1, true, "x", " end"));
        assert_eq!(around_match("a b\r", 3, "b\r\nc", BEFORE_MATCH), ("a ".to_owned(), "b⏎…".to_owned(), String::new()), "a match over lines");
        assert_eq!(around_match(&long, 101, "x", 5).0, "…yyyyy", "a narrow row keeps less of what is before");
        assert_eq!(around_match("", 9, "", BEFORE_MATCH), (String::new(), String::new(), String::new()), "a place past the line is no panic");
        // A line a search cut after MAX_LINE characters, with the match beyond the cut: no text that does not lead up to it.
        let cut: String = "é".repeat(MAX_LINE);
        assert_eq!(around_match(&cut, MAX_LINE + 50, "x", BEFORE_MATCH), ("…".to_owned(), "x".to_owned(), String::new()));
        // A match inside the kept part of a cut line: what follows is cut too, and says so.
        assert_eq!(around_match(&cut, 3, "éé", 1), ("…é".to_owned(), "éé".to_owned(), format!("{}…", "é".repeat(MAX_LINE - 4))));
        // A match cut short itself: nothing after it is taken for what follows it.
        let long_match = "m".repeat(MAX_LINE);
        assert_eq!(around_match(&long_match, 1, &long_match, BEFORE_MATCH), (String::new(), format!("{long_match}…"), String::new()));
    }

    #[test]
    fn replacing_waits_for_a_list_made_with_the_form_as_it_is() {
        let mut tool = SearchTool { folder: "/p".to_owned(), pattern: "x".to_owned(), ..SearchTool::default() };
        assert!(tool.replace_blocked().is_some(), "nothing listed yet");
        let file = |name: &str| xmlcraft_platform::search::FileHits { path: PathBuf::from(name), hits: Vec::new(), open: false };
        tool.outcome = Some(Ok(Found { files: vec![file("/p/a"), file("/p/b")], searched: 2, skipped: 0, truncated: false }));
        tool.searched = Some(tool.form());
        assert_eq!((tool.replace_blocked(), tool.all_blocked()), (None, None));
        tool.pattern = "y".to_owned();
        assert!(tool.replace_blocked().is_some(), "the pattern changed since");
        tool.pattern = "x".to_owned();
        if let Some(Ok(found)) = &mut tool.outcome {
            found.truncated = true;
        }
        assert!(tool.all_blocked().is_some(), "a list cut short is not replaced all at once");
        assert_eq!((tool.file_blocked(0).is_none(), tool.file_blocked(1).is_some()), (true, true), "only its last file may be incomplete");
    }
}
