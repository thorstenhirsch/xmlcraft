//! Project, the tool window of a folder worked with as a whole (`xmlcraft_platform::project`): the file tree, the problems of Validate
//! Project, and Find in Schemas. A click opens the file (or shows its tab) at the place. Files and folders are made, renamed, moved and
//! deleted here (`ops`).
//!
//! The tree lists one folder at a time, when it is opened; the filter, the check and the schema index walk the folder on a thread. What a
//! walk found is kept until the folder is read again (Refresh, the window getting the focus back, a save, a folder that is shown
//! changing outside the app).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use egui::{Align, Color32, CornerRadius, Layout, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use xmlcraft_engine::declarations::{DeclKind, DeclQuery, KindFilter};
use xmlcraft_engine::elements;
use xmlcraft_engine::validation::ResolverFactory;
use xmlcraft_platform::project::{
    CheckOptions, EntryKind, FileReport, Listing, Report, SchemaIndex, SchemaOptions, Status, TreeEntry, check_folder, index_schemas, is_checked,
    is_skipped_by_checks, list_folder, list_tree, relative,
};
use xmlcraft_syntax::Severity;

mod ops;

pub(crate) use ops::{DeleteForm, MoveForm, NameForm, delete_question, move_question};
use ops::{Dragged, NameFor};

use crate::http_pane::Outcome;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::{Panel, XmlCraftApp, chrome, icons, widgets};

/// The height of a row of the tree and of the problems.
const ROW: f32 = 22.0;
/// The height of a row of Find in Schemas (two lines).
const HIT_ROW: f32 = 36.0;
const INDENT: f32 = 14.0;
const MARGIN: f32 = 8.0;
/// The deepest level the tree indents further.
const MAX_INDENT_DEPTH: usize = 16;
/// The most rows of the tree.
const TREE_ROWS: usize = 20_000;
/// The most entries the filter walks, and the most matches it lists.
const WALKED: usize = 20_000;
const FILTERED: usize = 500;
/// The most hits of Find in Schemas listed.
const HITS: usize = 500;
/// The deepest folder the tree walks for the filter.
const FILTER_DEPTH: usize = 32;
/// How often, in seconds, the folders that are shown are looked at for changes made outside the app.
const LOOK: f64 = 2.0;

/// The views of the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Files,
    Problems,
    Schemas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    Folder {
        open: bool,
        skipped: bool,
    },
    File,
    /// A line that says something (more entries, links not shown, a folder that cannot be read).
    Note,
}

#[derive(Clone, Debug)]
struct TreeRow {
    path: PathBuf,
    name: String,
    depth: usize,
    kind: RowKind,
    /// In the filtered list: the folder the file is in.
    detail: Option<String>,
}

/// A check that is running.
struct Checking {
    serial: u64,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize, String)>>,
}

/// The result of a check.
struct Checked {
    report: Report,
    /// Errors and warnings of each file, and summed for each folder above it.
    badges: HashMap<PathBuf, (usize, usize)>,
}

/// A row of the Problems view.
#[derive(Clone, Copy, Debug)]
enum ProblemRow {
    File {
        file: usize,
    },
    Problem {
        file: usize,
        problem: usize,
    },
    /// Why a file was not checked.
    Skipped {
        file: usize,
    },
}

/// The hits of the last query, and what they are the answer to.
struct Hits {
    query: String,
    kind: KindFilter,
    index: u64,
    hits: Vec<usize>,
    total: usize,
}

/// The state of the Project tool window.
#[derive(Default)]
pub(crate) struct ProjectTool {
    /// The open folder (its real path).
    root: Option<PathBuf>,
    pub(crate) view: View,
    listings: HashMap<PathBuf, Result<Listing, String>>,
    /// When each listed folder last changed, as it was when it was read.
    stamps: HashMap<PathBuf, Option<SystemTime>>,
    looked: f64,
    /// The file or folder Move To is choosing a folder for.
    moving: Option<PathBuf>,
    open: HashSet<PathBuf>,
    /// The tree's rows, built when something changed.
    rows: Option<Vec<TreeRow>>,
    cursor: Option<PathBuf>,
    focus_cursor: bool,
    /// The tree is to be given the keyboard: the chosen row, or the first.
    take_keyboard: bool,
    filter: String,
    /// What the filtered rows were built for.
    filtered_for: String,
    all: Option<(Vec<TreeEntry>, bool)>,
    walking: Option<u64>,
    checking: Option<Checking>,
    checked: Option<Checked>,
    /// The files whose problems are folded away.
    folded: HashSet<PathBuf>,
    /// The rows of the Problems view, built when the report or the folding changed.
    listed: Option<Vec<ProblemRow>>,
    index: Option<SchemaIndex>,
    index_number: u64,
    indexing: Option<u64>,
    index_stale: bool,
    pub(crate) query: String,
    kind: KindFilter,
    hits: Option<Hits>,
    /// The kinds the index has declarations of (and Any).
    kinds: Vec<KindFilter>,
    focus_query: bool,
}

impl std::fmt::Debug for ProjectTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectTool").field("root", &self.root).field("view", &self.view).finish_non_exhaustive()
    }
}

impl ProjectTool {
    /// A tool whose folder is `root` (the saved one): nothing is read until the panel is shown.
    pub(crate) fn with_root(root: Option<PathBuf>) -> Self {
        let mut tool = Self::default();
        tool.set_root(root);
        tool
    }

    pub(crate) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Have the tree give a row the keyboard when it next draws its rows, or no longer.
    pub(crate) fn take_keyboard(&mut self, take: bool) {
        self.take_keyboard = take;
    }

    /// Whether a row of the tree has the keyboard.
    pub(crate) fn has_keyboard(&self, ctx: &egui::Context) -> bool {
        self.cursor.as_deref().is_some_and(|path| ctx.memory(|m| m.focused()) == Some(row_id(path)))
    }

    /// Open another folder (or none): everything about the old one goes, and its check stops.
    fn set_root(&mut self, root: Option<PathBuf>) {
        // (What the old check still sends is not wanted: its number goes with the state.)
        self.stop();
        let view = View::Files;
        let kind = self.kind;
        *self = Self { root: root.clone(), view, kind, ..Self::default() };
        if let Some(root) = root {
            self.open.insert(root.clone());
            self.cursor = None;
        }
    }

    /// Stop the check before its next file; what it has found so far still arrives.
    fn stop(&mut self) {
        if let Some(checking) = &self.checking {
            checking.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Read the folder again when it is next shown: files may have come and gone.
    pub(crate) fn refresh(&mut self) {
        self.listings.clear();
        self.stamps.clear();
        self.rows = None;
        self.all = None;
        self.walking = None;
        self.index_stale = true;
    }

    /// Read the folder again when one of those listed changed outside the app. Looks at most every [`LOOK`] seconds.
    fn watch(&mut self, now: f64) -> bool {
        if now - self.looked < LOOK {
            return false;
        }
        self.looked = now;
        let changed = self.stamps.iter().any(|(folder, stamp)| modified(folder) != *stamp);
        if changed {
            self.refresh();
        }
        changed
    }

    /// Where a new file or folder goes: the folder the cursor is on or in, else the project's.
    fn new_place(&self) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let at = self.cursor.as_ref().filter(|p| p.starts_with(root)).and_then(|p| if p.is_dir() { Some(p.as_path()) } else { p.parent() });
        Some(at.unwrap_or(root).to_path_buf())
    }

    fn collapse_all(&mut self) {
        self.open.clear();
        self.open.extend(self.root.clone());
        self.rows = None;
    }

    fn toggle(&mut self, folder: &Path) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_path_buf());
            // Opening a folder reads it again: it is what the person asks to see now.
            self.listings.remove(folder);
        }
        self.rows = None;
    }

    /// The rows of the tree: the open folders, listed as needed.
    fn tree_rows(&mut self) -> &[TreeRow] {
        if self.rows.is_none() {
            let mut rows = Vec::new();
            if let Some(root) = self.root.clone() {
                self.push_folder(&root, &root, 0, &mut rows);
            }
            self.rows = Some(rows);
        }
        self.rows.as_deref().unwrap_or_default()
    }

    fn push_folder(&mut self, root: &Path, folder: &Path, depth: usize, rows: &mut Vec<TreeRow>) {
        if depth > FILTER_DEPTH || rows.len() >= TREE_ROWS {
            return;
        }
        if !self.listings.contains_key(folder) {
            // (The time first: what changes while the folder is read is seen at the next look.)
            self.stamps.insert(folder.to_path_buf(), modified(folder));
            let listing = list_folder(root, folder, usize::MAX).map_err(|e| e.to_string());
            self.listings.insert(folder.to_path_buf(), listing);
        }
        let note = |text: String| TreeRow { path: folder.to_path_buf(), name: text, depth, kind: RowKind::Note, detail: None };
        let (entries, more, links) = match self.listings.get(folder) {
            Some(Ok(listing)) => (listing.entries.clone(), listing.more, listing.links),
            Some(Err(why)) => {
                rows.push(note(fmt(tl!("Cannot read this folder: {reason}"), &[("reason", why)])));
                return;
            }
            None => return,
        };
        if entries.is_empty() && links == 0 && depth == 0 {
            rows.push(note(tl!("This folder is empty.").to_owned()));
        }
        for entry in entries {
            if rows.len() >= TREE_ROWS {
                rows.push(note(tl!("Too many rows: close some folders.").to_owned()));
                return;
            }
            let folder_open = entry.kind == EntryKind::Folder && self.open.contains(&entry.path);
            let kind = match entry.kind {
                EntryKind::Folder => RowKind::Folder { open: folder_open, skipped: is_skipped_by_checks(&entry.name) },
                EntryKind::File => RowKind::File,
            };
            rows.push(TreeRow { path: entry.path.clone(), name: entry.name, depth, kind, detail: None });
            if folder_open {
                self.push_folder(root, &entry.path, depth + 1, rows);
            }
        }
        if more > 0 {
            rows.push(note(plural(more, tl!("{count} more entry is not shown"), tl!("{count} more entries are not shown"))));
        }
        if links > 0 {
            rows.push(note(plural(links, tl!("{count} link is not followed"), tl!("{count} links are not followed"))));
        }
    }

    /// The files the filter matches, those whose name matches first.
    fn filtered_rows(&self) -> Vec<TreeRow> {
        let Some((all, cut)) = &self.all else { return Vec::new() };
        let needle = self.filter.to_lowercase();
        let mut found: Vec<(bool, &TreeEntry, String)> = all
            .iter()
            .filter(|e| e.kind == EntryKind::File && e.relative.to_lowercase().contains(&needle))
            .map(|e| {
                let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                (!name.to_lowercase().contains(&needle), e, name)
            })
            .collect();
        found.sort_by(|a, b| (a.0, &a.1.relative).cmp(&(b.0, &b.1.relative)));
        let total = found.len();
        let mut rows: Vec<TreeRow> = found
            .into_iter()
            .take(FILTERED)
            .map(|(_, e, name)| {
                let detail = e.relative.strip_suffix(&name).map(|d| d.trim_end_matches('/').to_owned()).filter(|d| !d.is_empty());
                TreeRow { path: e.path.clone(), name, depth: 0, kind: RowKind::File, detail }
            })
            .collect();
        let note = |text: String| TreeRow { path: PathBuf::new(), name: text, depth: 0, kind: RowKind::Note, detail: None };
        if total == 0 {
            rows.push(note(tl!("No file has that in its name.").to_owned()));
        } else if total > FILTERED {
            rows.push(note(fmt(tl!("{count} more match: type more of the name"), &[("count", &(total - FILTERED).to_string())])));
        }
        if *cut {
            rows.push(note(tl!("The folder is larger than the filter looks at.").to_owned()));
        }
        rows
    }

    fn badge(&self, path: &Path) -> (usize, usize) {
        self.checked.as_ref().and_then(|c| c.badges.get(path)).copied().unwrap_or_default()
    }

    fn problem_rows(&self) -> Vec<ProblemRow> {
        let Some(checked) = &self.checked else { return Vec::new() };
        // (The list draws only the rows in view, so it is the building that is kept.)
        let mut rows = Vec::new();
        for (index, file) in checked.report.files.iter().enumerate() {
            let skipped = matches!(file.status, Status::Skipped(_));
            if file.problems.is_empty() && file.errors == 0 && file.warnings == 0 && !skipped {
                continue;
            }
            rows.push(ProblemRow::File { file: index });
            if self.folded.contains(&file.path) {
                continue;
            }
            if skipped {
                rows.push(ProblemRow::Skipped { file: index });
            }
            rows.extend((0..file.problems.len()).map(|problem| ProblemRow::Problem { file: index, problem }));
        }
        rows
    }
}

/// When the folder's entries last changed.
fn modified(folder: &Path) -> Option<SystemTime> {
    std::fs::metadata(folder).and_then(|m| m.modified()).ok()
}

fn badges(root: &Path, report: &Report) -> HashMap<PathBuf, (usize, usize)> {
    let mut badges: HashMap<PathBuf, (usize, usize)> = HashMap::new();
    for file in &report.files {
        if file.errors == 0 && file.warnings == 0 {
            continue;
        }
        let mut at = Some(file.path.as_path());
        while let Some(path) = at.filter(|p| p.starts_with(root) && *p != root) {
            let entry = badges.entry(path.to_path_buf()).or_default();
            entry.0 = entry.0.saturating_add(file.errors);
            entry.1 = entry.1.saturating_add(file.warnings);
            at = path.parent();
        }
    }
    badges
}

/// The words for a kind of declaration.
fn kind_words(kind: DeclKind) -> &'static str {
    match kind {
        DeclKind::Element => tl!("element"),
        DeclKind::Attribute => tl!("attribute"),
        DeclKind::ComplexType => tl!("complex type"),
        DeclKind::SimpleType => tl!("simple type"),
        DeclKind::Group => tl!("group"),
        DeclKind::AttributeGroup => tl!("attribute group"),
        DeclKind::Entity => tl!("entity"),
        DeclKind::Notation => tl!("notation"),
    }
}

/// What a click asks for.
enum Act {
    OpenFolder,
    CloseFolder,
    Refresh,
    CollapseAll,
    Toggle(PathBuf),
    Cursor(PathBuf),
    Open(PathBuf),
    /// Open the file and keep the keyboard in the tree: what a single click does.
    Show(PathBuf),
    /// Open the file and put the caret at this line and column, selecting `name` when it is there.
    Jump {
        path: PathBuf,
        line: usize,
        column: usize,
        name: Option<String>,
    },
    /// Go to a problem that is in another document (a schema or a DTD): when that is a file.
    JumpElsewhere {
        location: String,
        line: usize,
        column: usize,
    },
    Copy(String),
    Validate,
    Cancel,
    ValidateFile(PathBuf),
    FindIn(PathBuf),
    Fold(PathBuf),
    /// Ask for the name of a new file or folder in this folder.
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    /// Choose the folder to move this into.
    MoveTo(PathBuf),
    /// It was dragged onto a folder: ask.
    Dropped {
        from: PathBuf,
        into: PathBuf,
    },
}

impl XmlCraftApp {
    /// The folder of the open project, if there is one.
    pub fn project_folder(&self) -> Option<&Path> {
        self.project.root()
    }

    /// Open `folder` as the project and show it. Returns whether it is now open; if not, why is shown.
    pub fn open_project_folder(&mut self, folder: &Path) -> bool {
        if cfg!(target_arch = "wasm32") {
            self.status = tl!("Projects need the desktop app: the browser cannot read folders.").to_owned();
            return false;
        }
        let real = match std::fs::canonicalize(folder) {
            Ok(real) if real.is_dir() => real,
            Ok(_) => {
                self.message(tl!("Couldn't open the folder"), fmt(tl!("{path} is not a folder."), &[("path", &folder.display().to_string())]));
                return false;
            }
            Err(e) => {
                self.message(
                    tl!("Couldn't open the folder"),
                    fmt(tl!("{path}: {error}"), &[("path", &folder.display().to_string()), ("error", &e.to_string())]),
                );
                return false;
            }
        };
        let name = real.file_name().map_or_else(|| real.display().to_string(), |n| n.to_string_lossy().into_owned());
        if self.project.root() != Some(real.as_path()) {
            self.project.set_root(Some(real));
        } else {
            self.project.refresh();
            self.project.view = View::Files;
        }
        self.status = fmt(tl!("Project folder: {name}"), &[("name", &name)]);
        self.show_tool(Panel::Project)
    }

    /// Close the project folder (the files stay open).
    pub fn close_project_folder(&mut self) {
        self.project.set_root(None);
    }

    /// Without a folder, the Project panel is shown (it offers to open one) and the status bar says why. False when it cannot be shown.
    fn no_project_yet(&mut self) -> bool {
        self.status = tl!("Open a folder first: Open Folder… in the File menu.").to_owned();
        self.show_tool(Panel::Project)
    }

    /// Schema ▸ Validate Project: check every file of the folder on a thread. False when it cannot start.
    pub fn validate_project(&mut self) -> bool {
        let Some(root) = self.project.root.clone() else { return self.no_project_yet() };
        if self.project.checking.is_some() || !self.show_tool(Panel::Project) {
            return false;
        }
        let serial = self.next_http_serial();
        let resolvers: ResolverFactory = {
            // As F8 finds what a document names: the open documents, the bundled schemas, the catalogs, files and the web through the
            // download cache.
            let network = self.network.clone();
            Arc::new(move |buffers| network.resolver(buffers))
        };
        let options = CheckOptions { open: self.open_texts(&root), ..CheckOptions::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0, String::new())));
        let (stop, shown, ctx) = (cancel.clone(), progress.clone(), self.ctx.clone());
        let folder = root.clone();
        let started = self.spawn_http(move || {
            let report = check_folder(&folder, &options, resolvers, &stop, &mut |done, total, file| {
                *shown.lock().unwrap_or_else(PoisonError::into_inner) = (done, total, file.to_owned());
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            });
            Outcome::ProjectChecked { serial, report: Box::new(report) }
        });
        match started {
            Ok(()) => {
                self.project.checking = Some(Checking { serial, cancel, progress });
                true
            }
            Err(why) => {
                self.status = why;
                false
            }
        }
    }

    pub(crate) fn project_checked(&mut self, serial: u64, report: Report) {
        if self.project.checking.as_ref().is_none_or(|c| c.serial != serial) {
            return;
        }
        self.project.checking = None;
        let Some(root) = self.project.root.clone() else { return };
        let badges = badges(&root, &report);
        let with_problems = report.files.iter().any(|f| f.errors + f.warnings > 0 || matches!(f.status, Status::Skipped(_)));
        self.status = summary(&report);
        self.project.checked = Some(Checked { report, badges });
        self.project.folded.clear();
        self.project.listed = None;
        if with_problems {
            self.project.view = View::Problems;
        }
        self.workbench.set_attention(Panel::Project);
    }

    /// Find in Schemas: show the Schemas view with the keyboard in its field, and look for the element the caret is in when there is
    /// one (or the selection).
    pub(crate) fn find_in_schemas(&mut self) -> bool {
        if self.project.root.is_none() {
            return self.no_project_yet();
        }
        if let Some(name) = self.name_at_caret() {
            self.project.query = name;
        }
        self.project.view = View::Schemas;
        self.project.focus_query = true;
        self.project.index_stale = true;
        self.show_tool(Panel::Project)
    }

    /// The selection when it is one short line, else the local name of the element the caret is in.
    fn name_at_caret(&self) -> Option<String> {
        let doc = self.session.active_document()?;
        let selection = doc.editor().primary();
        if !selection.is_empty() {
            let text = doc.editor().buffer().slice(selection.start()..selection.end()).ok()?;
            return (!text.contains(['\n', '\r', ' ', '<']) && text.chars().count() <= 100).then(|| text.to_string());
        }
        // (Not of a schema: what is under its caret is `xs:element`, not the element it declares.)
        if self.active_doc_kind() != Some(xmlcraft_engine::doc_kind::DocKind::Xml) {
            return None;
        }
        let analysis = self.active_analysis()?;
        let item = analysis.outline.get(elements::innermost(&analysis.outline, selection.head())?)?;
        Some(item.name.rsplit_once(':').map_or_else(|| item.name.clone(), |(_, local)| local.to_owned()))
    }

    pub(crate) fn project_walked(&mut self, serial: u64, result: Result<(Vec<TreeEntry>, bool), String>) {
        if self.project.walking != Some(serial) {
            return;
        }
        self.project.walking = None;
        self.project.all = Some(result.unwrap_or_default());
        self.project.rows = None;
    }

    pub(crate) fn project_indexed(&mut self, serial: u64, index: SchemaIndex) {
        if self.project.indexing != Some(serial) {
            return;
        }
        self.project.indexing = None;
        self.project.index_number = serial;
        self.project.kinds = KINDS
            .iter()
            .map(|(kind, _)| *kind)
            .filter(|kind| *kind == KindFilter::Any || index.declarations.iter().any(|d| kind.admits(d.declaration.kind)))
            .collect();
        if !self.project.kinds.contains(&self.project.kind) {
            self.project.kind = KindFilter::Any;
        }
        self.project.index = Some(index);
    }

    /// Start what the shown view needs and has not got: the walk of the filter, the index of the schemas.
    fn project_work(&mut self) {
        let Some(root) = self.project.root.clone() else { return };
        if !self.project.filter.is_empty() && self.project.all.is_none() && self.project.walking.is_none() {
            let serial = self.next_http_serial();
            let folder = root.clone();
            if self
                .spawn_http(move || Outcome::ProjectWalked {
                    serial,
                    result: list_tree(&folder, FILTER_DEPTH, WALKED).map(|(entries, more, _)| (entries, more)).map_err(|e| e.to_string()),
                })
                .is_ok()
            {
                self.project.walking = Some(serial);
            }
        }
        let wanted = self.project.view == View::Schemas && (self.project.index.is_none() || self.project.index_stale);
        if wanted && self.project.indexing.is_none() {
            let serial = self.next_http_serial();
            let options = SchemaOptions { open: self.open_texts(&root), ..SchemaOptions::default() };
            if self
                .spawn_http(move || Outcome::ProjectIndexed { serial, index: Box::new(index_schemas(&root, &options, &AtomicBool::new(false))) })
                .is_ok()
            {
                self.project.indexing = Some(serial);
                self.project.index_stale = false;
            }
        }
    }

    fn project_act(&mut self, ui: &egui::Ui, act: Act) {
        match act {
            Act::OpenFolder => {
                self.pick_project_folder(ui.ctx());
            }
            Act::CloseFolder => self.close_project_folder(),
            Act::Refresh => self.project.refresh(),
            Act::CollapseAll => self.project.collapse_all(),
            Act::Toggle(folder) => {
                self.project.cursor = Some(folder.clone());
                self.project.toggle(&folder);
            }
            Act::Cursor(path) => {
                self.project.cursor = Some(path);
                self.project.focus_cursor = true;
            }
            Act::Open(path) => {
                self.project.cursor = Some(path.clone());
                self.open_path(&path);
            }
            Act::Show(path) => {
                self.project.cursor = Some(path.clone());
                if self.open_path(&path) {
                    self.focus_editor = false;
                }
            }
            Act::Jump { path, line, column, name } => {
                if self.open_path(&path) {
                    self.go_to_line(&format!("{line}:{column}"));
                    if let Some(name) = name {
                        self.select_at_caret(&name);
                    }
                }
            }
            Act::JumpElsewhere { location, line, column } => {
                let path = PathBuf::from(&location);
                if path.is_file() {
                    self.project_act(ui, Act::Jump { path, line, column, name: None });
                } else {
                    self.status = fmt(tl!("The problem is in {location}, which is not a file that can be opened."), &[("location", &location)]);
                }
            }
            Act::Copy(text) => ui.ctx().copy_text(text),
            Act::Validate => {
                self.validate_project();
            }
            Act::Cancel => self.project.stop(),
            Act::ValidateFile(path) => {
                if self.open_path(&path) {
                    self.execute("xml.validate");
                }
            }
            Act::FindIn(folder) => {
                self.open_search_in(&folder);
            }
            Act::Fold(path) => {
                if !self.project.folded.remove(&path) {
                    self.project.folded.insert(path);
                }
                self.project.listed = None;
            }
            Act::NewFile(folder) => self.ask_name(NameFor::NewFile(folder)),
            Act::NewFolder(folder) => self.ask_name(NameFor::NewFolder(folder)),
            Act::Rename(path) => self.ask_name(NameFor::Rename(path)),
            Act::Delete(path) => self.ask_delete(path),
            Act::MoveTo(path) => {
                if let Some(root) = self.project.root.clone() {
                    self.project.moving = Some(path);
                    self.pick_move_target(ui.ctx(), &root);
                }
            }
            Act::Dropped { from, into } => self.ask_move(from, into),
        }
    }

    /// The folder chosen in the picker of Move To.
    pub(crate) fn picked_move_target(&mut self, folder: &Path) {
        if let Some(from) = self.project.moving.take() {
            let into = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
            self.move_in_project(&MoveForm { from, into });
        }
    }

    /// Select `name` when the text at the caret starts with it.
    fn select_at_caret(&mut self, name: &str) {
        let Some(doc) = self.session.active_document() else { return };
        let at = doc.editor().primary().head();
        let Some(end) = at.checked_add(name.len()) else { return };
        if doc.editor().buffer().slice(at..end).is_ok_and(|text| text == name) {
            self.jump_to(at..end);
        }
    }
}

/// What a check came to, in one line.
fn summary(report: &Report) -> String {
    let (errors, warnings) = (report.errors(), report.warnings());
    let files = plural(report.files.len(), tl!("{count} file"), tl!("{count} files"));
    let mut found = Vec::new();
    if errors > 0 {
        found.push(plural(errors, tl!("{count} error"), tl!("{count} errors")));
    }
    if warnings > 0 {
        found.push(plural(warnings, tl!("{count} warning"), tl!("{count} warnings")));
    }
    let mut text = if found.is_empty() {
        fmt(tl!("No problems in {files}"), &[("files", &files)])
    } else {
        fmt(tl!("{problems} · {files} checked"), &[("problems", &found.join(", ")), ("files", &files)])
    };
    if report.cancelled {
        text = fmt(tl!("Stopped: {text}"), &[("text", &text)]);
    } else if report.truncated {
        text = fmt(tl!("{text} (not every file was checked)"), &[("text", &text)]);
    }
    text
}

/// The body of the panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let Some(root) = app.project.root.clone() else {
        if let Some(act) = no_folder(ui) {
            app.project_act(ui, act);
        }
        return;
    };
    app.project_work();
    // Changes made outside the app are seen while the panel is shown.
    if app.project.watch(ui.input(|i| i.time)) {
        ui.ctx().request_repaint();
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(LOOK));
    let mut acts = Vec::new();
    header(ui, &root, app.project.new_place(), &mut acts);
    tabs(ui, app);
    if app.project.view != View::Schemas || app.project.checking.is_some() {
        footer(ui, app, &mut acts);
    }
    match app.project.view {
        View::Files => files_view(ui, app, &root, &mut acts),
        View::Problems => problems_view(ui, app, &root, &mut acts),
        View::Schemas => schemas_view(ui, app, &mut acts),
    }
    // A key or a click may ask for several things in one frame; each is done, and shown in the next.
    if !acts.is_empty() {
        ui.ctx().request_repaint();
    }
    for act in acts {
        app.project_act(ui, act);
    }
}

fn no_folder(ui: &mut egui::Ui) -> Option<Act> {
    let t = Tokens::get(ui.ctx());
    let mut act = None;
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::hover());
        ui.painter().rect_filled(rect, 14.0, t.accent_soft);
        icons::paint(ui, rect, "folder-open", 26.0, t.accent_text);
        ui.add_space(12.0);
        ui.label(egui::RichText::new(tl!("No folder open")).font(theme::semibold(13.5)).color(t.text));
        ui.add_space(2.0);
        let hint = egui::RichText::new(tl!("Open a folder to browse, validate and search it as a whole.")).font(theme::regular(12.0));
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 0)).show(ui, |ui| ui.label(hint.color(t.text_faint)));
        ui.add_space(14.0);
        if kit::pill(ui, PillKind::Primary, Some("folder-open"), tl!("Open Folder…")).clicked() {
            act = Some(Act::OpenFolder);
        }
    });
    act
}

/// The folder's name, and what can be done with it.
fn header(ui: &mut egui::Ui, root: &Path, new_place: Option<PathBuf>, acts: &mut Vec<Act>) {
    let t = Tokens::get(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let inner = rect.shrink2(vec2(MARGIN, 2.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let more = icons::button(ui, "ellipsis", 22.0, false, tl!("Project Actions"));
        egui::Popup::menu(&more).show(|ui| {
            if ui.button(tl!("Open Folder…")).clicked() {
                acts.push(Act::OpenFolder);
            }
            if ui.button(tl!("Refresh")).clicked() {
                acts.push(Act::Refresh);
            }
            if ui.button(tl!("Collapse All")).clicked() {
                acts.push(Act::CollapseAll);
            }
            ui.separator();
            if ui.button(tl!("Copy Folder Path")).clicked() {
                acts.push(Act::Copy(root.to_string_lossy().into_owned()));
            }
            if ui.button(tl!("Close Folder")).clicked() {
                acts.push(Act::CloseFolder);
            }
        });
        let new = icons::button(ui, "plus", 22.0, false, tl!("New File or Folder"));
        egui::Popup::menu(&new).show(|ui| {
            let folder = new_place.clone().unwrap_or_else(|| root.to_path_buf());
            if ui.button(tl!("New File…")).clicked() {
                acts.push(Act::NewFile(folder.clone()));
            }
            if ui.button(tl!("New Folder…")).clicked() {
                acts.push(Act::NewFolder(folder));
            }
        });
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (icon, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            icons::paint(ui, icon, "folder-open", 15.0, t.accent_text);
            let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
            ui.add(egui::Label::new(egui::RichText::new(name).font(theme::semibold(12.5)).color(t.text)).truncate())
                .on_hover_text(root.display().to_string());
        });
    });
}

/// Files, Problems (with their count), Schemas.
fn tabs(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let count = app.project.checked.as_ref().map_or(0, |c| c.report.errors() + c.report.warnings());
    let problems = if count > 0 { format!("{} {count}", tl!("Problems")) } else { tl!("Problems").to_owned() };
    egui::Frame::NONE.inner_margin(egui::Margin { left: MARGIN as i8, right: MARGIN as i8, top: 0, bottom: 4 }).show(ui, |ui| {
        kit::segmented(ui, &mut app.project.view, &[(View::Files, tl!("Files")), (View::Problems, &problems), (View::Schemas, tl!("Schemas"))]);
    });
}

/// Validate Project, or the progress of the check that runs.
fn footer(ui: &mut egui::Ui, app: &mut XmlCraftApp, acts: &mut Vec<Act>) {
    let t = Tokens::get(ui.ctx());
    let running =
        app.project.checking.as_ref().map(|c| (c.cancel.load(Ordering::Relaxed), c.progress.lock().unwrap_or_else(PoisonError::into_inner).clone()));
    let height = if running.is_some() { 66.0 } else { 46.0 };
    egui::Panel::bottom(ui.scope_id().with("project-footer"))
        .exact_size(height)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(MARGIN as i8, 8)))
        .show(ui, |ui| {
            let full = ui.max_rect().expand2(vec2(MARGIN, 8.0));
            ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, t.divider));
            match running {
                None => {
                    ui.vertical_centered(|ui| {
                        if kit::pill_sized(ui, PillKind::Primary, Some("shield-check"), tl!("Validate Project"), 28.0).clicked() {
                            acts.push(Act::Validate);
                        }
                    });
                }
                Some((stopping, (done, total, file))) => {
                    let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
                    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                    ui.painter().rect_filled(bar, CornerRadius::same(3), t.hover);
                    let filled = Rect::from_min_size(bar.min, vec2(bar.width() * fraction.clamp(0.0, 1.0), bar.height()));
                    ui.painter().rect_filled(filled, CornerRadius::same(3), t.accent);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !stopping && kit::pill_sized(ui, PillKind::Secondary, None, tl!("Cancel"), 24.0).clicked() {
                                acts.push(Act::Cancel);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let text = if stopping {
                                    tl!("Stopping…").to_owned()
                                } else if total == 0 {
                                    tl!("Looking for files…").to_owned()
                                } else {
                                    fmt(
                                        tl!("{done} of {total} · {file}"),
                                        &[("done", &done.to_string()), ("total", &total.to_string()), ("file", &file)],
                                    )
                                };
                                ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(11.5)).color(t.text_muted)).truncate());
                            });
                        });
                    });
                }
            }
        });
}

/// Keys of the row that has the keyboard, the same in every list: Up and Down move.
fn arrows(ui: &egui::Ui, row: &egui::Response) -> (bool, bool, bool, bool, bool) {
    ui.memory_mut(|m| m.set_focus_lock_filter(row.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
    let pressed = |key| ui.input(|i| i.key_pressed(key));
    (
        pressed(egui::Key::ArrowUp),
        pressed(egui::Key::ArrowDown),
        pressed(egui::Key::ArrowLeft),
        pressed(egui::Key::ArrowRight),
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)),
    )
}

/// A row's background: selected, hovered, focused.
fn row_frame(ui: &egui::Ui, t: &Tokens, rect: Rect, response: &egui::Response, selected: bool) {
    if selected {
        ui.painter().rect_filled(rect.shrink2(vec2(4.0, 0.0)), 5.0, t.selected);
    } else if response.contains_pointer() {
        ui.painter().rect_filled(rect.shrink2(vec2(4.0, 0.0)), 5.0, t.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect.shrink2(vec2(4.0, 0.5)), 5.0, Stroke::new(1.0, t.accent), StrokeKind::Inside);
    }
}

/// A count of errors (red) or warnings (amber), right-aligned at `right`; returns the left edge of what it drew.
fn badge(ui: &egui::Ui, t: &Tokens, right: f32, center: f32, errors: usize, warnings: usize) -> f32 {
    let (count, tone) = if errors > 0 { (errors, Tone::Bad) } else { (warnings, Tone::Warn) };
    if count == 0 {
        return right;
    }
    let (color, fill) = kit::tone_colors(t, tone);
    let text = if count > 999 { "999+".to_owned() } else { count.to_string() };
    let galley = ui.painter().layout_no_wrap(text, theme::semibold(10.5), color);
    let width = (galley.size().x + 10.0).max(16.0);
    let pill = Rect::from_min_size(pos2(right - width, center - 7.5), vec2(width, 15.0));
    ui.painter().rect_filled(pill, 7.5, fill);
    ui.painter().galley(pill.center() - galley.size() / 2.0, galley, color);
    pill.left() - 4.0
}

/// `text` on one line at `left`, cut with "…" at `right`. Returns where it ends.
fn elided(ui: &egui::Ui, left: f32, right: f32, center: f32, text: &str, font: egui::FontId, color: Color32) -> f32 {
    let room = right - left;
    if room <= 4.0 || text.is_empty() {
        return left;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = ui.painter().layout_job(job);
    let width = galley.size().x;
    ui.painter().galley(pos2(left, center - galley.size().y / 2.0), galley, color);
    left + width
}

fn files_view(ui: &mut egui::Ui, app: &mut XmlCraftApp, root: &Path, acts: &mut Vec<Act>) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: MARGIN as i8, right: MARGIN as i8, top: 0, bottom: 4 }).show(ui, |ui| {
        let width = ui.available_width();
        crate::outline::compact_filter(ui, &mut app.project.filter, egui::Id::unique("project-filter"), tl!("Filter files"), width);
    });
    if app.project.filtered_for != app.project.filter {
        app.project.filtered_for = app.project.filter.clone();
        app.project.rows = None;
    }
    let filtering = !app.project.filter.is_empty();
    if filtering && app.project.all.is_none() {
        ui.add_space(8.0);
        ui.vertical_centered(|ui| ui.spinner());
        return;
    }
    if filtering {
        if app.project.rows.is_none() {
            app.project.rows = Some(app.project.filtered_rows());
        }
    } else {
        app.project.tree_rows();
    }
    let rows = app.project.rows.take().unwrap_or_default();
    tree(ui, app, root, &rows, filtering, acts);
    app.project.rows = Some(rows);
}

/// The files open in the editor (by the real paths they were opened or saved under): whether each has unsaved changes, and which one
/// is shown.
fn open_files(app: &XmlCraftApp) -> (HashMap<PathBuf, bool>, Option<PathBuf>) {
    let open = app.session.documents().iter().filter_map(|d| d.path().map(|p| (p.to_path_buf(), d.is_dirty()))).collect();
    let active = app.session.active_document().and_then(|d| d.path()).map(Path::to_path_buf);
    (open, active)
}

fn row_id(path: &Path) -> egui::Id {
    egui::Id::unique("project-row").with(path)
}

/// What a drop on a row moves into: the folder itself, or the folder a file is in.
fn folder_of(row: &TreeRow) -> Option<PathBuf> {
    if matches!(row.kind, RowKind::Folder { .. }) { Some(row.path.clone()) } else { row.path.parent().map(Path::to_path_buf) }
}

fn tree(ui: &mut egui::Ui, app: &mut XmlCraftApp, root: &Path, rows: &[TreeRow], filtering: bool, acts: &mut Vec<Act>) {
    let t = Tokens::get(ui.ctx());
    let (open, active) = open_files(app);
    let trash = app.trash.is_some();
    // egui gives nothing under a dialog the keyboard, and takes it back at a click: a request made then would be lost.
    let waiting = ui.input(|i| i.pointer.any_click()) || ui.memory(|m| m.top_modal_layer().is_some());
    // Below everything, for the empty part: a menu, and dropping into the project folder itself.
    let background = ui.interact(ui.available_rect_before_wrap(), ui.scope_id().with("project-background"), Sense::click());
    let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("project-tree");
    ui.spacing_mut().item_spacing.y = 0.0;
    if std::mem::take(&mut app.project.take_keyboard) {
        let mut named = rows.iter().filter(|row| row.kind != RowKind::Note);
        if !app.project.cursor.as_ref().is_some_and(|c| named.clone().any(|row| &row.path == c)) {
            app.project.cursor = named.next().map(|row| row.path.clone());
        }
        app.project.focus_cursor = app.project.cursor.is_some();
    }
    let target = app.project.cursor.as_ref().filter(|_| app.project.focus_cursor);
    if let Some(r) = target.and_then(|key| rows.iter().position(|row| row.kind != RowKind::Note && &row.path == key)) {
        let offset =
            egui::scroll_area::State::load(ui.ctx(), ui.make_persistent_id(egui::IdSalt::new("project-tree"))).map_or(0.0, |s| s.clamped_offset().y);
        let (y, view) = (r as f32 * ROW, ui.available_height());
        if y < offset || y + ROW > offset + view {
            area = area.vertical_scroll_offset((y - view / 2.0).max(0.0));
        }
    }
    area.show_rows(ui, ROW, rows.len(), |ui, range| {
        for at in range {
            let Some(row) = rows.get(at) else { continue };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            let depth = row.depth.min(MAX_INDENT_DEPTH);
            let x0 = rect.left() + MARGIN + INDENT * depth as f32;
            let cy = rect.center().y;
            if row.kind == RowKind::Note {
                elided(ui, x0 + 14.0, rect.right() - MARGIN, cy, &row.name, theme::regular(11.5), t.text_faint);
                let response = ui.interact(rect, ui.next_auto_id().with(("project-note", at)), Sense::hover());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &row.name));
                response.on_hover_text(&row.name);
                continue;
            }
            let id = row_id(&row.path);
            let response = ui.interact(rect, id, Sense::click_and_drag());
            response.dnd_set_drag_payload(Dragged(row.path.clone()));
            if response.dnd_hover_payload::<Dragged>().is_some() {
                ui.painter().rect_stroke(rect.shrink2(vec2(4.0, 1.0)), 5.0, Stroke::new(1.0, t.accent), StrokeKind::Inside);
            }
            if let Some(dragged) = response.dnd_release_payload::<Dragged>()
                && let Some(into) = folder_of(row)
            {
                acts.push(Act::Dropped { from: dragged.0.clone(), into });
            }
            let is_folder = matches!(row.kind, RowKind::Folder { .. });
            let selected = !is_folder && active.as_ref() == Some(&row.path);
            let (errors, warnings) = app.project.badge(&row.path);
            let dirty = open.get(&row.path) == Some(&true);
            let kind = if is_folder { tl!("Folder {name}") } else { tl!("File {name}") };
            let mut label = fmt(kind, &[("name", &row.name)]);
            if let Some(detail) = &row.detail {
                label = fmt(tl!("{name} in {folder}"), &[("name", &label), ("folder", detail)]);
            }
            if errors > 0 {
                label = fmt(tl!("{name}, {errors}"), &[("name", &label), ("errors", &plural(errors, tl!("{count} error"), tl!("{count} errors")))]);
            }
            if dirty {
                label = fmt(tl!("{name}, unsaved"), &[("name", &label)]);
            }
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
            row_frame(ui, &t, rect, &response, selected);
            // The guide lines of the levels around it.
            for level in 0..depth {
                let x = (rect.left() + MARGIN + INDENT * level as f32 + 6.0).round() + 0.5;
                ui.painter().line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, t.divider));
            }
            let (icon, muted) = match row.kind {
                RowKind::Folder { open, skipped } => {
                    let chevron = if open { "chevron-down" } else { "chevron-right" };
                    icons::paint(ui, Rect::from_center_size(pos2(x0 + 6.0, cy), vec2(12.0, 12.0)), chevron, 12.0, t.text_faint);
                    (if open { "folder-open" } else { "folder" }, skipped)
                }
                _ if is_checked(&row.name) => (chrome::file_icon(&row.name), false),
                _ => ("file-text", true),
            };
            let tint = if muted {
                t.text_faint
            } else if is_folder {
                t.accent_text
            } else {
                t.icon
            };
            icons::paint(ui, Rect::from_center_size(pos2(x0 + 21.0, cy), vec2(14.0, 14.0)), icon, 14.0, tint);
            let mut right = badge(ui, &t, rect.right() - MARGIN - 2.0, cy, errors, warnings);
            if dirty {
                ui.painter().circle_filled(pos2(right - 4.0, cy), 3.5, t.accent);
                right -= 14.0;
            }
            let color = if errors > 0 && !is_folder {
                kit::tone_colors(&t, Tone::Bad).0
            } else if muted {
                t.text_faint
            } else {
                t.text
            };
            let end = elided(ui, x0 + 32.0, right, cy, &row.name, theme::medium(12.0), color);
            if let Some(detail) = &row.detail {
                elided(ui, end + 8.0, right, cy, detail, theme::regular(11.0), t.text_faint);
            }
            if app.project.focus_cursor && !waiting && app.project.cursor.as_ref() == Some(&row.path) {
                response.request_focus();
                app.project.focus_cursor = false;
            }
            // egui counts Enter on a focused row as a click too. Enter is `tree_keys`'s (which takes the key, so ask first): as a
            // click as well it closed a folder again as soon as it had opened it, and kept the keyboard from the editor.
            let enter = response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if response.has_focus() {
                if !app.project.focus_cursor {
                    app.project.cursor = Some(row.path.clone());
                }
                tree_keys(ui, &response, rows, at, filtering, root, acts);
            }
            if theme::hand(response.clone()).clicked() && !enter {
                response.request_focus();
                acts.push(if is_folder { Act::Toggle(row.path.clone()) } else { Act::Show(row.path.clone()) });
            }
            // A second click goes to write in it.
            if response.double_clicked() && !is_folder {
                acts.push(Act::Open(row.path.clone()));
            }
            response.context_menu(|ui| {
                row_menu(ui, root, row, trash, acts);
            });
        }
    });
    // (The rows have taken what was dropped on them.)
    if let Some(dragged) = background.dnd_release_payload::<Dragged>() {
        acts.push(Act::Dropped { from: dragged.0.clone(), into: root.to_path_buf() });
    }
    background.context_menu(|ui| {
        if ui.button(tl!("New File…")).clicked() {
            acts.push(Act::NewFile(root.to_path_buf()));
        }
        if ui.button(tl!("New Folder…")).clicked() {
            acts.push(Act::NewFolder(root.to_path_buf()));
        }
        if ui.button(tl!("Refresh")).clicked() {
            acts.push(Act::Refresh);
        }
    });
    // What is being dragged follows the pointer.
    if let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ui.ctx())
        && let Some(pointer) = ui.ctx().pointer_interact_pos()
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let name = dragged.0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        egui::Area::new(egui::Id::unique("project-dragged")).order(egui::Order::Tooltip).fixed_pos(pointer + vec2(12.0, 8.0)).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(name));
        });
    }
    // A cursor that is not in the rows (the filter hides it) is not waited for.
    if waiting && app.project.focus_cursor {
        ui.ctx().request_repaint();
    } else {
        app.project.focus_cursor = false;
    }
}

fn tree_keys(ui: &egui::Ui, response: &egui::Response, rows: &[TreeRow], at: usize, filtering: bool, root: &Path, acts: &mut Vec<Act>) {
    let (up, down, left, right, enter) = arrows(ui, response);
    let Some(row) = rows.get(at) else { return };
    let (rename, delete) = ui.input(|i| {
        let delete = i.key_pressed(egui::Key::Delete) || (i.modifiers.command && i.key_pressed(egui::Key::Backspace));
        (i.key_pressed(egui::Key::F2), delete)
    });
    if rename {
        acts.push(Act::Rename(row.path.clone()));
        return;
    }
    if delete {
        acts.push(Act::Delete(row.path.clone()));
        return;
    }
    let usable = |r: &&TreeRow| r.kind != RowKind::Note;
    if up {
        if let Some(to) = rows.get(..at).and_then(|above| above.iter().rev().find(usable)) {
            acts.push(Act::Cursor(to.path.clone()));
        }
    } else if down {
        if let Some(to) = rows.get(at + 1..).and_then(|below| below.iter().find(usable)) {
            acts.push(Act::Cursor(to.path.clone()));
        }
    } else if left && !filtering {
        match row.kind {
            RowKind::Folder { open: true, .. } => acts.push(Act::Toggle(row.path.clone())),
            _ => {
                if let Some(parent) = row.path.parent().filter(|p| *p != root) {
                    acts.push(Act::Cursor(parent.to_path_buf()));
                }
            }
        }
    } else if right && !filtering {
        match row.kind {
            RowKind::Folder { open: false, .. } => acts.push(Act::Toggle(row.path.clone())),
            RowKind::Folder { open: true, .. } => {
                if let Some(child) = rows.get(at + 1).filter(|c| c.depth > row.depth && c.kind != RowKind::Note) {
                    acts.push(Act::Cursor(child.path.clone()));
                }
            }
            _ => {}
        }
    } else if enter {
        acts.push(match row.kind {
            RowKind::Folder { .. } => Act::Toggle(row.path.clone()),
            _ => Act::Open(row.path.clone()),
        });
    }
}

fn row_menu(ui: &mut egui::Ui, root: &Path, row: &TreeRow, trash: bool, acts: &mut Vec<Act>) {
    let mut chosen = None;
    let mut keys = None;
    let mut entry = |ui: &mut egui::Ui, label: &str, act: Act| {
        if ui.button(label).clicked() {
            chosen = Some(act);
        }
    };
    if matches!(row.kind, RowKind::Folder { .. }) {
        entry(ui, tl!("Find in Files Here…"), Act::FindIn(row.path.clone()));
        entry(ui, tl!("Collapse All"), Act::CollapseAll);
    } else {
        entry(ui, tl!("Open"), Act::Open(row.path.clone()));
        if is_checked(&row.name) {
            entry(ui, tl!("Validate"), Act::ValidateFile(row.path.clone()));
        }
    }
    ui.separator();
    if let Some(folder) = folder_of(row) {
        entry(ui, tl!("New File…"), Act::NewFile(folder.clone()));
        entry(ui, tl!("New Folder…"), Act::NewFolder(folder));
    }
    ui.separator();
    let mut keyed = |ui: &mut egui::Ui, label: &str, key: &str, act: Act| {
        if ui.add(egui::Button::new(label).shortcut_text(key)).clicked() {
            keys = Some(act);
        }
    };
    keyed(ui, tl!("Rename…"), "F2", Act::Rename(row.path.clone()));
    let delete = if trash { tl!("Move to Trash…") } else { tl!("Delete…") };
    keyed(ui, delete, if cfg!(target_os = "macos") { "⌘⌫" } else { "Del" }, Act::Delete(row.path.clone()));
    entry(ui, tl!("Move To…"), Act::MoveTo(row.path.clone()));
    ui.separator();
    entry(ui, tl!("Copy Path"), Act::Copy(row.path.to_string_lossy().into_owned()));
    entry(ui, tl!("Copy Relative Path"), Act::Copy(relative(root, &row.path)));
    if let Some(act) = chosen.or(keys) {
        acts.push(act);
        ui.close();
    }
}

fn problems_view(ui: &mut egui::Ui, app: &mut XmlCraftApp, root: &Path, acts: &mut Vec<Act>) {
    let t = Tokens::get(ui.ctx());
    let rows = app.project.listed.take().unwrap_or_else(|| app.project.problem_rows());
    let Some(checked) = &app.project.checked else {
        let hint = if app.project.checking.is_some() {
            tl!("The problems are listed when the check is done.")
        } else {
            tl!("Validate Project checks every XML, schema, DTD, JSON and YAML file of the folder.")
        };
        widgets::empty_state(ui, 24.0, tl!("Not checked yet"), hint);
        return;
    };
    let report = &checked.report;
    let clean = report.errors() == 0 && report.warnings() == 0;
    egui::Frame::NONE.inner_margin(egui::Margin { left: MARGIN as i8, right: MARGIN as i8, top: 2, bottom: 6 }).show(ui, |ui| {
        let (tone, icon) = if report.errors() > 0 {
            (Tone::Bad, "circle-x")
        } else if report.warnings() > 0 {
            (Tone::Warn, "triangle-alert")
        } else {
            (Tone::Good, "circle-check")
        };
        let text = summary(report);
        let (_, cut) = kit::chip_within(ui, tone, Some(icon), &text, false, ui.available_width());
        if cut {
            ui.label(egui::RichText::new(text).font(theme::regular(11.0)).color(t.text_faint));
        }
    });
    if rows.is_empty() && clean {
        widgets::empty_state(ui, 16.0, tl!("All clear"), tl!("Every file that was checked is well-formed and valid."));
        return;
    }
    let root_prefix = format!("{}/", root.to_string_lossy());
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("project-problems").show_rows(ui, ROW, rows.len(), |ui, range| {
        for at in range {
            let Some(row) = rows.get(at) else { continue };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            let response = ui.interact(rect, egui::Id::unique("project-problem").with(at), Sense::click());
            let cy = rect.center().y;
            let (ProblemRow::File { file } | ProblemRow::Problem { file, .. } | ProblemRow::Skipped { file }) = *row;
            let Some(found) = report.files.get(file) else { continue };
            row_frame(ui, &t, rect, &response, false);
            match *row {
                ProblemRow::File { .. } => file_row(ui, &t, rect, &response, found, app.project.folded.contains(&found.path), acts),
                ProblemRow::Skipped { .. } => {
                    let Status::Skipped(why) = &found.status else { continue };
                    let why = why.replace(&root_prefix, "");
                    elided(ui, rect.left() + MARGIN + 28.0, rect.right() - MARGIN, cy, &why, theme::regular(11.5), t.text_muted);
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &why));
                    response.on_hover_text(why);
                }
                ProblemRow::Problem { problem, .. } => {
                    let Some(p) = found.problems.get(problem) else { continue };
                    let (icon, tone) = match p.severity {
                        Severity::Error => ("circle-x", Tone::Bad),
                        Severity::Warning => ("triangle-alert", Tone::Warn),
                        Severity::Info => ("circle-help", Tone::Neutral),
                    };
                    let tint = kit::tone_colors(&t, tone).0;
                    icons::paint(ui, Rect::from_center_size(pos2(rect.left() + MARGIN + 20.0, cy), vec2(12.0, 12.0)), icon, 12.0, tint);
                    let message = p.message.replace(&root_prefix, "");
                    let elsewhere = p.file.as_deref().map(|f| f.replace(&root_prefix, ""));
                    let place = match (&elsewhere, p.at) {
                        (Some(other), Some(at)) => format!("{}:{}", other.rsplit('/').next().unwrap_or(other), at.line),
                        (None, Some(at)) => format!("{}:{}", at.line, at.column),
                        (Some(other), None) => other.rsplit('/').next().unwrap_or(other).to_owned(),
                        (None, None) => String::new(),
                    };
                    let galley = ui.painter().layout_no_wrap(place.clone(), theme::regular(11.0), t.text_faint);
                    let right = rect.right() - MARGIN - galley.size().x;
                    ui.painter().galley(pos2(right, cy - galley.size().y / 2.0), galley, t.text_faint);
                    elided(ui, rect.left() + MARGIN + 32.0, right - 8.0, cy, &message, theme::regular(11.5), t.text);
                    let spoken = format!("{message} {place}");
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &spoken));
                    let hover = match &elsewhere {
                        Some(other) => format!("{message}\n\n{other}\n{}", p.code),
                        None => format!("{message}\n\n{}", p.code),
                    };
                    let response = theme::hand(response).on_hover_text(hover);
                    if response.clicked() {
                        let (line, column) = p.at.map_or((1, 1), |a| (a.line, a.column));
                        acts.push(match &p.file {
                            None => Act::Jump { path: found.path.clone(), line, column, name: None },
                            Some(other) => Act::JumpElsewhere { location: other.clone(), line, column },
                        });
                    }
                }
            }
        }
    });
    app.project.listed = Some(rows);
}

/// The row of a file with problems: fold, icon, name, folder, counts.
fn file_row(ui: &egui::Ui, t: &Tokens, rect: Rect, response: &egui::Response, file: &FileReport, folded: bool, acts: &mut Vec<Act>) {
    let cy = rect.center().y;
    let chevron = if folded { "chevron-right" } else { "chevron-down" };
    icons::paint(ui, Rect::from_center_size(pos2(rect.left() + MARGIN + 6.0, cy), vec2(12.0, 12.0)), chevron, 12.0, t.text_faint);
    let (folder, name) = file.relative.rsplit_once('/').unwrap_or(("", &file.relative));
    icons::paint(ui, Rect::from_center_size(pos2(rect.left() + MARGIN + 20.0, cy), vec2(14.0, 14.0)), chrome::file_icon(name), 14.0, t.icon);
    let right = badge(ui, t, rect.right() - MARGIN - 2.0, cy, file.errors, file.warnings);
    let end = elided(ui, rect.left() + MARGIN + 32.0, right, cy, name, theme::semibold(12.0), t.text);
    elided(ui, end + 8.0, right, cy, folder, theme::regular(11.0), t.text_faint);
    let label = fmt(
        tl!("Problems of {file}: {errors}"),
        &[("file", &file.relative), ("errors", &plural(file.errors, tl!("{count} error"), tl!("{count} errors")))],
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    if theme::hand(response.clone()).clicked() {
        acts.push(Act::Fold(file.path.clone()));
    }
    response.context_menu(|ui| {
        if ui.button(tl!("Open")).clicked() {
            acts.push(Act::Open(file.path.clone()));
            ui.close();
        }
    });
}

const KINDS: [(KindFilter, &str); 7] = [
    (KindFilter::Any, "All"),
    (KindFilter::Element, "Elements"),
    (KindFilter::Type, "Types"),
    (KindFilter::Attribute, "Attributes"),
    (KindFilter::Group, "Groups"),
    (KindFilter::Entity, "Entities"),
    (KindFilter::Notation, "Notations"),
];

fn schemas_view(ui: &mut egui::Ui, app: &mut XmlCraftApp, acts: &mut Vec<Act>) {
    let t = Tokens::get(ui.ctx());
    let id = egui::Id::unique("project-schema-query");
    let mut entered = false;
    egui::Frame::NONE.inner_margin(egui::Margin { left: MARGIN as i8, right: MARGIN as i8, top: 0, bottom: 4 }).show(ui, |ui| {
        let width = ui.available_width();
        let field = crate::outline::compact_filter(ui, &mut app.project.query, id, tl!("Find in Schemas"), width);
        if std::mem::take(&mut app.project.focus_query) {
            field.request_focus();
        }
        entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for (kind, label) in KINDS.iter().filter(|(kind, _)| app.project.kinds.contains(kind)) {
                if kit::toggle_chip(ui, app.project.kind == *kind, crate::i18n::t(label)).clicked() {
                    app.project.kind = *kind;
                }
            }
        });
    });
    let Some(index) = &app.project.index else {
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.spinner();
            ui.label(egui::RichText::new(tl!("Reading the schemas…")).font(theme::regular(12.0)).color(t.text_muted));
        });
        return;
    };
    let current =
        app.project.hits.as_ref().is_some_and(|h| h.query == app.project.query && h.kind == app.project.kind && h.index == app.project.index_number);
    if !current {
        let query = DeclQuery { text: app.project.query.clone(), kind: app.project.kind, exact: false };
        let found = index.find(&query, HITS);
        let hits = found.hits.iter().map(|(_, at, _)| *at).collect();
        app.project.hits =
            Some(Hits { query: app.project.query.clone(), kind: app.project.kind, index: app.project.index_number, hits, total: found.total });
    }
    let Some(hits) = &app.project.hits else { return };
    if index.files == 0 {
        widgets::empty_state(ui, 16.0, tl!("No schemas here"), tl!("Find in Schemas reads the XSD, WSDL and DTD files of the folder."));
        return;
    }
    let files = plural(index.files, tl!("{count} schema"), tl!("{count} schemas"));
    let declarations = if hits.hits.len() < hits.total {
        fmt(tl!("{count} of {total} declarations"), &[("count", &hits.hits.len().to_string()), ("total", &hits.total.to_string())])
    } else {
        plural(hits.total, tl!("{count} declaration"), tl!("{count} declarations"))
    };
    let mut line = fmt(tl!("{declarations} in {files}"), &[("declarations", &declarations), ("files", &files)]);
    if index.truncated {
        line = fmt(tl!("{text} (not every file was read)"), &[("text", &line)]);
    }
    egui::Frame::NONE.inner_margin(egui::Margin { left: MARGIN as i8 + 2, right: MARGIN as i8, top: 0, bottom: 4 }).show(ui, |ui| {
        ui.add(egui::Label::new(egui::RichText::new(line).font(theme::regular(11.0)).color(t.text_faint)).truncate());
    });
    if hits.hits.is_empty() {
        widgets::empty_state(ui, 8.0, tl!("No declaration found"), tl!("No element, type or name has that."));
        return;
    }
    if entered && let Some(first) = hits.hits.first().and_then(|&i| index.declarations.get(i)) {
        acts.push(Act::Jump { path: first.path.clone(), line: first.line, column: first.column, name: Some(first.declaration.name.clone()) });
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("project-hits").show_rows(ui, HIT_ROW, hits.hits.len(), |ui, range| {
        for at in range {
            let Some(hit) = hits.hits.get(at).and_then(|&i| index.declarations.get(i)) else { continue };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HIT_ROW), Sense::hover());
            let response = ui.interact(rect, egui::Id::unique("project-hit").with(at), Sense::click());
            row_frame(ui, &t, rect, &response, false);
            let d = &hit.declaration;
            let (top, bottom) = (rect.top() + 11.0, rect.top() + 26.0);
            let kind = kind_words(d.kind);
            let galley = ui.painter().layout_no_wrap(kind.to_owned(), theme::regular(11.0), t.text_faint);
            let right = rect.right() - MARGIN - 2.0 - galley.size().x;
            ui.painter().galley(pos2(right, top - galley.size().y / 2.0), galley, t.text_faint);
            let name_color = if d.global { t.text } else { t.text_muted };
            elided(ui, rect.left() + MARGIN + 4.0, right - 8.0, top, &d.name, theme::medium(12.5), name_color);
            let mut place = format!("{}:{}", hit.relative, hit.line);
            if let Some(container) = &d.container {
                place = fmt(tl!("{place} · in {container}"), &[("place", &place), ("container", container)]);
            } else if let Some(type_name) = &d.type_name {
                place = fmt(tl!("{place} · {type}"), &[("place", &place), ("type", type_name)]);
            }
            elided(ui, rect.left() + MARGIN + 4.0, rect.right() - MARGIN, bottom, &place, theme::regular(11.0), t.text_faint);
            let label = format!("{kind} {} {place}", d.name);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            let mut hover = label.clone();
            if let Some(namespace) = &d.namespace {
                hover = fmt(tl!("{text}\nnamespace {namespace}"), &[("text", &hover), ("namespace", namespace)]);
            }
            if theme::hand(response).on_hover_text(hover).clicked() {
                acts.push(Act::Jump { path: hit.path.clone(), line: hit.line, column: hit.column, name: Some(d.name.clone()) });
            }
        }
    });
}
