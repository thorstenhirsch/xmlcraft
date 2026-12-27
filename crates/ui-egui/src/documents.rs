//! The document lifecycle in the app: open, new, save, save as, revert, close, quit, drag and drop, and noticing outside changes.
//!
//! Nothing is lost silently: a document with unsaved changes asks before it closes, a file that changed on disk asks before it is
//! overwritten, a character the encoding cannot hold asks what to do, and a file whose bytes were not valid cannot be saved over.

use std::path::{Path, PathBuf};

use xmlcraft_code_editor::{CodeEditor, ViewState};
use xmlcraft_engine::analysis::{Analysis, Skipped};
use xmlcraft_engine::doc_kind::{DocKind, doc_kind};
use xmlcraft_engine::validation::{Progress, Validation, Verdict};
use xmlcraft_engine::xsd_definition::{Answer, Definition, Subject};
use xmlcraft_engine::{Document, FileStamp, OpenError, SaveError};
use xmlcraft_platform::files::{self, DiskChange};
use xmlcraft_text::encoding::Encoding;

use crate::after_analysis::Then;
use crate::dialog::Dialog;
use crate::editor_view::{XmlStyler, editor_colors};
use crate::grammar_sources::{GrammarSources, Source};
use crate::i18n::{fmt, plural, tl};
use crate::theme::{self, ThemeKind, Tokens};
use crate::{TabInfo, XmlCraftApp};

/// What to do once a document has been saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AfterClose {
    /// Close the document that was saved.
    Close,
    /// Go on with quitting.
    Quit,
}

/// What the view keeps for one document.
pub(crate) struct DocView {
    pub view: ViewState,
    pub styler: XmlStyler,
    /// The latest analysis of the text (its problems and outline), which may be about an older version while a newer one is worked out.
    pub analysis: Option<Analysis>,
    /// The latest validation against the DTD (asked for with F8), which may be about an older version than the text.
    pub validation: Option<Validation>,
    /// The version of the text last handed to the analyzer.
    requested: Option<u64>,
    /// The grammar of the DOCTYPE, and what Entry Helpers offer from it.
    pub(crate) helpers: crate::entry_helpers::HelperState,
    /// What the grammar, the schema and the validation were read from, and whether that is known to have changed.
    pub(crate) sources: GrammarSources,
    pub(crate) expired: bool,
    /// Validating while the text is typed in.
    auto: AutoValidation,
    /// What can be done about the problems of the text, worked out when it is asked for (see `quick_fix.rs`).
    pub(crate) fixes: Option<crate::quick_fix::FixCache>,
    /// The document is shown as a grid (View ▸ Grid) when this is set.
    pub(crate) grid: Option<crate::grid_view::GridState>,
    /// The column widths set in the grid, while it is not shown.
    pub(crate) grid_widths: std::collections::HashMap<crate::grid_table::WidthKey, crate::grid_table::ColumnWidths>,
    /// The JSON Schema a JSON or YAML document names, for completion and hover.
    pub(crate) data_schema: crate::data_assist::DataSchema,
    /// What the header says of a business document (an e-invoice, an XBRL instance).
    pub(crate) business: crate::business_chip::ChipState,
    /// What the command bar found the text to be (a stylesheet, a WSDL, an OpenAPI description).
    pub(crate) bar_traits: crate::business_chip::Settled<crate::bar_actions::Traits>,
    /// What the Outline keeps of this document: what is collapsed, the rows it shows.
    pub(crate) outline: crate::outline::OutlineState,
    /// Which pane `view` and `grid` are those of (see `split.rs`), and the other pane's.
    pane: usize,
    parked: Option<(ViewState, Option<crate::grid_view::GridState>)>,
}

/// What is known of validating a document while it is typed in.
#[derive(Default)]
struct AutoValidation {
    /// The version of the text the app saw last, and when it first saw it: how long the text has stood as it is.
    seen: Option<(u64, std::time::Instant)>,
    /// The version of the text a validation was asked for (by F8 or by this).
    requested: Option<u64>,
    /// How many validations of this document were asked for.
    count: usize,
    /// The last one asked for the rules of an electronic invoice too (F8 did).
    invoice_rules: bool,
}

impl DocView {
    pub fn new(kind: ThemeKind) -> Self {
        Self {
            view: ViewState::new(),
            styler: XmlStyler::new(kind),
            analysis: None,
            validation: None,
            requested: None,
            helpers: Default::default(),
            sources: Default::default(),
            expired: false,
            auto: AutoValidation::default(),
            fixes: None,
            grid: None,
            grid_widths: Default::default(),
            data_schema: Default::default(),
            business: Default::default(),
            bar_traits: Default::default(),
            outline: Default::default(),
            pane: 0,
            parked: None,
        }
    }

    /// Make `view` and `grid` those of pane `pane`.
    pub(crate) fn show_pane(&mut self, pane: usize) {
        if pane == self.pane {
            return;
        }
        let (view, grid) = self.parked.take().unwrap_or_else(|| (ViewState::new(), None));
        self.parked = Some((std::mem::replace(&mut self.view, view), std::mem::replace(&mut self.grid, grid)));
        self.pane = pane;
    }

    /// Keep what pane `pane` had as the view of the unsplit editor.
    pub(crate) fn keep_pane(&mut self, pane: usize) {
        if self.parked.is_some() {
            self.show_pane(pane);
        }
        self.parked = None;
        self.pane = 0;
    }

    /// The view state of pane `pane`, if the document was shown there.
    pub(crate) fn view_of(&self, pane: usize) -> Option<&ViewState> {
        if pane == self.pane { Some(&self.view) } else { self.parked.as_ref().map(|(view, _)| view) }
    }

    /// Every pane's view lays its lines out again (the colours changed).
    pub(crate) fn restyle(&mut self) {
        self.view.highlight_version += 1;
        if let Some((view, _)) = self.parked.as_mut() {
            view.highlight_version += 1;
        }
    }

    /// Every pane's view forgets what it knew of the text (it was read again).
    pub(crate) fn forget_text(&mut self) {
        self.view.reset();
        if let Some((view, _)) = self.parked.as_mut() {
            view.reset();
        }
    }

    /// Keep `analysis`, underline its problems in the editor and offer what it says can be folded.
    fn set_analysis(&mut self, analysis: Analysis) {
        self.styler.set_analysed(analysis.version);
        self.styler.set_folds(analysis.folds.clone(), analysis.fold_anchors.clone());
        self.analysis = Some(analysis);
        self.refresh_underlines();
    }

    /// Keep `validation` (a newer one replaces an older one) and underline the problems it found in the text.
    fn set_validation(&mut self, validation: Validation) {
        if self.validation.as_ref().is_none_or(|current| current.version <= validation.version) {
            self.validation = Some(validation);
            self.refresh_underlines();
        }
    }

    /// The validation, when it is about the same version of the text as the analysis (an edit makes it out of date).
    pub(crate) fn current_validation(&self) -> Option<&Validation> {
        let analysis = self.analysis.as_ref()?;
        self.validation.as_ref().filter(|v| v.version == analysis.version)
    }

    /// Underline the problems of the text: the well-formedness ones, and the validity ones while they are about the same text.
    fn refresh_underlines(&mut self) {
        let mut problems: Vec<_> = self.analysis.iter().flat_map(|a| a.diagnostics.iter()).map(|d| (d.span.clone(), d.severity())).collect();
        problems.extend(self.current_validation().into_iter().flat_map(|v| v.in_document()).map(|d| (d.span.clone(), d.severity())));
        self.styler.set_problems(problems);
    }

    /// The version of the text last handed to the analyzer.
    pub(crate) fn requested(&self) -> Option<u64> {
        self.requested
    }

    pub(crate) fn set_requested(&mut self, version: u64) {
        self.requested = Some(version);
    }
}

/// A file that was not opened.
struct Unopened {
    /// The line to show: the file and why.
    reason: String,
    /// The file, when it is a PDF without XML: an invoice can be made from its pages.
    plain_pdf: Option<PathBuf>,
}

impl XmlCraftApp {
    /// The files opened or saved lately, newest first (what the home view lists).
    pub fn recent_files(&self) -> &[PathBuf] {
        self.session.recent().paths()
    }

    /// The tabs: one per open document.
    pub fn tabs(&self) -> Vec<TabInfo> {
        self.session.documents().iter().map(|d| TabInfo { name: d.name().to_owned(), dirty: d.is_dirty() }).collect()
    }

    /// The index of the document being shown (`None` is the home view).
    pub fn active(&self) -> Option<usize> {
        self.session.active()
    }

    /// Whether closing the window now would lose work.
    pub fn has_unsaved_changes(&self) -> bool {
        self.session.has_unsaved_changes()
    }

    pub(crate) fn message(&mut self, title: &str, text: String) {
        log::warn!("{title}: {text}");
        self.dialog = Some(Dialog::Message { title: title.to_owned(), text });
    }

    /// Something to read that is not a failure.
    pub(crate) fn information(&mut self, title: &str, text: String) {
        self.dialog = Some(Dialog::Information { title: title.to_owned(), text });
    }

    fn id_of_active(&self) -> Option<u64> {
        self.session.active_document().map(Document::id)
    }

    // --- opening ---------------------------------------------------------------------------------------------------------------

    /// Open the file at `path` and show it. A file that is already open is just shown. Returns whether it is now open; if not, the
    /// reason is shown to the user.
    pub fn open_path(&mut self, path: &Path) -> bool {
        match self.try_open(path) {
            Ok(()) => true,
            Err(failure) => {
                self.report_unopened(vec![failure]);
                false
            }
        }
    }

    /// Open several files (the command line, the Open panel, a drop), each in its own tab. The ones that fail are reported together, in
    /// one message, instead of each replacing the one before.
    pub fn open_paths<'p>(&mut self, paths: impl IntoIterator<Item = &'p Path>) {
        let failures: Vec<Unopened> = paths.into_iter().filter_map(|path| self.try_open(path).err()).collect();
        self.report_unopened(failures);
    }

    /// Say why files were not opened. A single PDF without XML is offered for reading as an invoice.
    fn report_unopened(&mut self, failures: Vec<Unopened>) {
        match failures.as_slice() {
            [] => {}
            [Unopened { plain_pdf: Some(path), .. }] => self.dialog = Some(Dialog::PlainPdf { path: path.clone() }),
            [only] => self.message(tl!("Couldn't open the file"), only.reason.clone()),
            many => self.message(tl!("Couldn't open some of the files"), many.iter().map(|f| f.reason.as_str()).collect::<Vec<_>>().join("\n")),
        }
    }

    /// Open one file.
    fn try_open(&mut self, path: &Path) -> Result<(), Unopened> {
        let line = |e: &dyn std::fmt::Display| fmt(tl!("{path}: {error}"), &[("path", &path.display().to_string()), ("error", &e.to_string())]);
        let failed = |e: &dyn std::fmt::Display| Unopened { reason: line(e), plain_pdf: None };
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        // A folder (dropped on the window, or named on the command line) is opened as the project.
        if canonical.is_dir() {
            self.open_project_folder(&canonical);
            return Ok(());
        }
        let loaded = files::read_file(&canonical).inspect_err(|_| self.session.forget_recent(&canonical)).map_err(|e| failed(&e))?;
        self.session
            .open(Some(canonical.clone()), &loaded.bytes, Some(loaded.stamp))
            .map_err(|e| Unopened { reason: line(&e), plain_pdf: matches!(e, OpenError::NoXml(_)).then(|| canonical.clone()) })?;
        self.focus_editor = true;
        if let Some(doc) = self.session.active_document()
            && let Some(embedded) = doc.pdf_embedded_name()
        {
            self.status = match doc.pdf_not_editable() {
                None => fmt(
                    tl!("{name}: showing {embedded}; saving changes only that file inside the PDF."),
                    &[("name", doc.name()), ("embedded", embedded)],
                ),
                Some(why) => fmt(
                    tl!("{name}: showing {embedded}. The PDF cannot be changed ({why}); save the XML as a file of its own."),
                    &[("name", doc.name()), ("embedded", embedded), ("why", why)],
                ),
            };
        }
        if let Some(doc) = self.session.active_document()
            && doc.is_lossy()
        {
            self.status = fmt(
                tl!("{name} has bytes that are not valid {encoding}: they are shown as �, and the file cannot be saved over."),
                &[("name", doc.name()), ("encoding", doc.encoding().encoding.name())],
            );
        }
        Ok(())
    }

    pub(crate) fn new_document(&mut self) {
        self.session.new_document();
        self.focus_editor = true;
    }

    /// Open the files dropped on the window, and show a hint while files are over it.
    pub(crate) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        self.open_paths(dropped.iter().map(PathBuf::as_path));
    }

    // --- analysis --------------------------------------------------------------------------------------------------------------

    /// Collect finished analyses, ask for one of the document being shown if its text has changed since, and report a check (F7) that
    /// was waiting for its result. Called every frame, after whatever changes a text.
    pub(crate) fn pump_analysis(&mut self) {
        let kind = self.applied.unwrap_or(ThemeKind::Light);
        for (id, mut validation) in self.validator.poll() {
            if self.session.position_of(id).is_some() {
                // The report of an invoice's rules goes to the E-Rechnung tool; the problems stay with the document.
                let report = validation.invoice.take();
                self.invoice_validated(id, validation.version, report);
                self.views.entry(id).or_insert_with(|| DocView::new(kind));
                self.validation_read(id, &std::mem::take(&mut validation.consulted));
                self.views.entry(id).or_insert_with(|| DocView::new(kind)).set_validation(validation);
            }
        }
        for (id, answer) in self.definition.poll() {
            self.receive_definition(id, answer);
        }
        for (id, outcome) in self.xinclude.poll() {
            self.receive_xinclude(id, outcome);
        }
        for (id, mut schema) in self.schemas.poll() {
            if let Some(view) = self.views.get_mut(&id) {
                let consulted = std::mem::take(&mut schema.consulted);
                if view.helpers.accept(schema) {
                    view.sources.answered(Source::Dtd, consulted);
                }
            }
        }
        for (id, mut answer) in self.xsd_schemas.poll() {
            if let Some(view) = self.views.get_mut(&id) {
                let consulted = std::mem::take(&mut answer.consulted);
                if view.helpers.accept_xsd(answer) {
                    view.sources.answered(Source::Xsd, consulted);
                }
            }
        }
        for (id, mut answer) in self.rng_schemas.poll() {
            if let Some(view) = self.views.get_mut(&id) {
                let consulted = std::mem::take(&mut answer.consulted);
                if view.helpers.accept_rng(answer) {
                    view.sources.answered(Source::RelaxNg, consulted);
                }
            }
        }
        self.pump_json_schemas();
        for (id, analysis) in self.analyzer.poll() {
            if self.session.position_of(id).is_none() {
                continue; // closed meanwhile
            }
            // A reading in another language than the document has now (Save As under another extension) is about the wrong thing.
            if self.session.position_of(id).and_then(|i| self.session.document(i)).is_some_and(|d| d.language() != analysis.language) {
                continue;
            }
            let view = self.views.entry(id).or_insert_with(|| DocView::new(kind));
            if view.analysis.as_ref().is_none_or(|current| current.version <= analysis.version) {
                view.set_analysis(analysis);
            }
        }
        if let Some(doc) = self.session.active_document() {
            let (id, version) = (doc.id(), doc.editor().version());
            let view = self.views.entry(id).or_insert_with(|| DocView::new(kind));
            // What was read in another language is dropped, and the text is read again whatever its version.
            if view.analysis.as_ref().is_some_and(|a| a.language != doc.language()) {
                view.analysis = None;
                view.requested = None;
                // And so is what the XML tools had worked out: the grammar, the helpers, the validation with its underlines.
                view.helpers = Default::default();
                view.data_schema = Default::default();
                view.sources = Default::default();
                self.validator.forget(id);
                view.validation = None;
                view.auto = AutoValidation::default();
                view.fixes = None;
                view.styler.set_folds(Vec::new(), Vec::new());
                view.refresh_underlines();
            }
            if view.requested != Some(version) {
                view.requested = Some(version);
                self.analyzer.submit(id, version, doc.editor().buffer(), doc.language());
            }
        }
        // While a large document is validated the window says how far it has come.
        if self.validation_progress().is_some()
            && let Some(ctx) = &self.ctx
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.pump_grammar_sources();
        self.request_schema();
        self.request_xsd();
        self.request_rng();
        self.request_json_schema();
        self.auto_validate();
        self.report_check();
        self.report_validation();
        self.finish_waiting();
    }

    /// What was asked for a schema or a DTD is asked for again (what the answer depends on, such as the catalogs or the downloads, changed
    /// without the text having changed).
    pub(crate) fn forget_schema_requests(&mut self) {
        for view in self.views.values_mut() {
            view.helpers.forget_requests();
            view.data_schema.forget_request();
            view.auto.requested = None;
        }
    }

    /// Ask for the XML Schema the document being shown names (when it has no DOCTYPE) when what it is made of is not what the schema
    /// was asked for with: the schemas named, the place the document is at, or the other documents that are open (a schema may be one
    /// of them, as it is being edited). Looked at every frame, since an edit of another document changes the answer.
    fn request_xsd(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let id = doc.id();
        let Some(view) = self.views.get_mut(&id) else { return };
        // The schemas the document names; when it names none, the one known for the namespace its root element is in (for what is not
        // known, the answer is that there is none, which the pane does not show as a problem).
        let hints = match view.analysis.as_ref() {
            Some(analysis) if analysis.doctype.is_none() && !analysis.schema_hints.is_empty() => analysis.schema_hints.clone(),
            // (A RELAX NG schema that is named comes before what a namespace alone leads to.)
            Some(analysis) if analysis.doctype.is_none() && analysis.relaxng.is_none() => {
                analysis.root_namespace.as_deref().map(xmlcraft_engine::xsd_schemas::implicit_hints).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        if hints.is_empty() {
            view.helpers.forget_xsd();
            view.sources.forget(Source::Xsd);
            return;
        }
        let versions: Vec<(String, u64)> = self
            .session
            .documents()
            .iter()
            .filter(|d| d.id() != id)
            .filter_map(|d| d.path().map(|p| (p.to_string_lossy().into_owned(), d.editor().version())))
            .collect();
        let key = xmlcraft_engine::xsd_schemas::xsd_key(&hints, doc.path(), &versions);
        if view.helpers.requested_xsd_key == Some(key) {
            return;
        }
        view.helpers.requested_xsd_key = Some(key);
        view.helpers.xsd_requests += 1;
        let open = self.open_documents();
        let path = doc.path().map(Path::to_path_buf);
        self.note_grammar_request(id, Source::Xsd);
        self.xsd_schemas.submit(id, key, hints, path.as_deref(), open);
    }

    /// Ask for the RELAX NG schema of the document being shown, on the terms of [`Self::request_xsd`]: the one it names with
    /// `xml-model`, else (when it names no DTD and no XML Schema) the one that ships for the namespace of its root element.
    fn request_rng(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let id = doc.id();
        let Some(view) = self.views.get_mut(&id) else { return };
        let wanted = match view.analysis.as_ref() {
            Some(analysis) if analysis.doctype.is_none() && analysis.schema_hints.is_empty() => match &analysis.relaxng {
                Some(named) => Some((named.href.clone(), named.compact)),
                None => {
                    analysis.root_namespace.as_deref().and_then(xmlcraft_engine::rng_schemas::implicit_schema).map(|href| (href.to_owned(), false))
                }
            },
            _ => None,
        };
        view.helpers.rng_shipped = view.analysis.as_ref().is_some_and(|a| a.relaxng.is_none());
        let Some((href, compact)) = wanted else {
            view.helpers.forget_rng();
            view.sources.forget(Source::RelaxNg);
            return;
        };
        let versions: Vec<(String, u64)> = self
            .session
            .documents()
            .iter()
            .filter(|d| d.id() != id)
            .filter_map(|d| d.path().map(|p| (p.to_string_lossy().into_owned(), d.editor().version())))
            .collect();
        let key = xmlcraft_engine::rng_schemas::rng_key(&href, compact, doc.path(), &versions);
        if view.helpers.requested_rng_key == Some(key) {
            return;
        }
        view.helpers.requested_rng_key = Some(key);
        let open = self.open_documents();
        let path = doc.path().map(Path::to_path_buf);
        self.note_grammar_request(id, Source::RelaxNg);
        self.rng_schemas.submit(id, key, href, compact, path.as_deref(), open);
    }

    /// Ask for the grammar of the DOCTYPE of the document being shown when the DOCTYPE (or the place the document is at) is not the one
    /// the grammar was asked for, once per analysis.
    fn request_schema(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let id = doc.id();
        let Some(view) = self.views.get_mut(&id) else { return };
        let Some(analysis) = view.analysis.as_ref() else { return };
        if view.helpers.checked_version == Some(analysis.version) {
            return;
        }
        view.helpers.checked_version = Some(analysis.version);
        let shift = view.styler.shift_for(doc.editor());
        let Some(range) = analysis.doctype.as_ref().map(|range| shift.map_range(range)) else {
            // No DOCTYPE any more: no grammar.
            view.helpers.requested_key = None;
            view.helpers.grammar_key = None;
            view.helpers.grammar = None;
            view.sources.forget(Source::Dtd);
            return;
        };
        let Ok(text) = doc.editor().buffer().slice(range.clone()) else { return };
        let key = xmlcraft_engine::schema::key_of(&text, doc.path());
        if view.helpers.requested_key != Some(key) {
            view.helpers.requested_key = Some(key);
            let (open, path, start) = (self.open_documents(), doc.path().map(Path::to_path_buf), range.start);
            self.note_grammar_request(id, Source::Dtd);
            self.schemas.submit(id, key, text, start, path.as_deref(), open);
        }
    }

    /// If a validation (F8) is waiting and its result has arrived (for the text it asked about or a later one), say what it found.
    fn report_validation(&mut self) {
        let Some((id, version)) = self.validate_pending else { return };
        let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document(i)) else {
            self.validate_pending = None; // closed meanwhile
            return;
        };
        let name = doc.name().to_owned();
        let Some(validation) = self.views.get(&id).and_then(|v| v.validation.as_ref()).filter(|v| v.version >= version) else { return };
        let count = plural(validation.error_count(), tl!("{count} validity error"), tl!("{count} validity errors"));
        self.status = match validation.verdict {
            Verdict::Valid => fmt(tl!("{name} is valid"), &[("name", &name)]),
            Verdict::Invalid if validation.truncated => fmt(
                tl!("{name}: {found} problems, of which {listed} are listed"),
                &[("name", &name), ("found", &validation.found.to_string()), ("listed", &validation.problems.len().to_string())],
            ),
            Verdict::Invalid => fmt(tl!("{name}: {count}"), &[("name", &name), ("count", &count)]),
            Verdict::NotWellFormed if !doc.language().says_well_formed() => {
                fmt(tl!("{name} has syntax errors, so it cannot be validated"), &[("name", &name)])
            }
            Verdict::NotWellFormed => fmt(tl!("{name} is not well-formed, so it cannot be validated"), &[("name", &name)]),
            Verdict::Skipped(Skipped::TooLarge) => fmt(tl!("{name} is too large to validate"), &[("name", &name)]),
            Verdict::Skipped(Skipped::Cancelled) => fmt(tl!("The validation of {name} was stopped: it is not checked"), &[("name", &name)]),
            Verdict::Skipped(Skipped::Failed) => fmt(tl!("Validating {name} failed. This is a bug; the document is unchanged."), &[("name", &name)]),
        };
        self.validate_pending = None;
    }

    /// Validate the document being shown in the background when it names a grammar and has been left alone for a moment (and the person
    /// has not turned that off): what is found is underlined and listed, without a word in the status bar and without opening Messages.
    /// Called every frame; asks for a frame when the moment is still to come.
    pub(crate) fn auto_validate(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, size) = (doc.id(), doc.editor().version(), doc.editor().buffer().len());
        let is_schema = doc_kind(doc.name(), self.active_analysis()) == DocKind::Xsd;
        let Some(view) = self.views.get_mut(&id) else { return };
        let now = std::time::Instant::now();
        let quiet_for = match view.auto.seen {
            Some((seen, at)) if seen == version => now.saturating_duration_since(at),
            _ => {
                view.auto.seen = Some((version, now));
                std::time::Duration::ZERO
            }
        };
        // (A JSON or YAML text is validated when it names a schema, as an XML text is when it names a grammar.)
        let ready = if doc.language().is_html() {
            // (HTML has no DTD or schema to validate against: it is checked as it is typed, by the analysis.)
            false
        } else if doc.language().is_data() {
            let named = view.data_schema.names_a_schema_at(version);
            view.analysis.as_ref().is_some_and(|a| crate::auto_validate::ready_data(a, version, named))
        } else if is_schema || doc.language().is_relax_ng_compact() {
            view.analysis.as_ref().is_some_and(|a| crate::auto_validate::ready_schema(a, version))
        } else {
            view.analysis.as_ref().is_some_and(|a| crate::auto_validate::ready(a, version))
        };
        // Both ways of asking for a validation (F8, and this) say which version they asked for.
        let done = view.auto.requested == Some(version);
        let inputs = crate::auto_validate::Inputs { enabled: self.validate_typing, ready, size, done, quiet_for, delay: self.validate_delay };
        match crate::auto_validate::decide(&inputs) {
            crate::auto_validate::Decision::Not => {}
            crate::auto_validate::Decision::Wait(left) => {
                if let Some(ctx) = &self.ctx {
                    ctx.request_repaint_after(left);
                }
            }
            crate::auto_validate::Decision::Now => {
                self.submit_validation(false);
            }
        }
    }

    /// Ask for the document being shown to be validated: a schema as a schema, anything else against what it names, an electronic
    /// invoice with its rules too when `invoice_rules` (seconds for a long one: F8 asks, typing does not).
    fn submit_validation(&mut self, invoice_rules: bool) {
        let Some(id) = self.session.active_document().map(Document::id) else { return };
        let is_schema = self.session.active_document().is_some_and(|d| doc_kind(d.name(), self.active_analysis()) == DocKind::Xsd);
        let open = self.open_documents();
        self.note_grammar_request(id, Source::Validation);
        let Some(doc) = self.session.active_document() else { return };
        let version = doc.editor().version();
        if let Some(view) = self.views.get_mut(&id) {
            view.auto.requested = Some(version);
            view.auto.count += 1;
            view.auto.invoice_rules = invoice_rules;
        }
        if is_schema {
            self.validator.submit_schema(id, version, doc.editor().buffer(), doc.path(), open);
        } else if invoice_rules && doc.language().is_xml() {
            self.validator.submit_with_invoice_rules(id, version, doc.editor().buffer(), doc.path(), open);
            self.invoice_validation_asked((id, version));
        } else {
            self.validator.submit_as(id, version, doc.editor().buffer(), doc.path(), open, doc.language());
        }
    }

    /// What the shown document was validated against changed: the validation that is shown (or on its way) is asked for again, and
    /// Validate While Typing is given the text to look at again.
    pub(crate) fn revalidate_expired(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version) = (doc.id(), doc.editor().version());
        let Some(view) = self.views.get_mut(&id) else { return };
        if !std::mem::take(&mut view.expired) {
            return;
        }
        // (One the person stopped is not started again unasked.)
        if view.validation.as_ref().is_some_and(|v| v.version == version && v.verdict == Verdict::Skipped(Skipped::Cancelled)) {
            return;
        }
        let shown = view.validation.as_ref().is_some_and(|v| v.version == version);
        if shown || view.auto.requested == Some(version) {
            let invoice_rules = view.auto.invoice_rules;
            self.submit_validation(invoice_rules);
        } else {
            view.auto.requested = None;
        }
    }

    /// How far the validation of the large document being shown has come; none when none is running.
    pub fn validation_progress(&self) -> Option<Progress> {
        self.validator.progress(self.session.active_document()?.id())
    }

    /// Stop the validation of the large document being shown.
    pub(crate) fn stop_validation(&mut self) {
        let Some(id) = self.session.active_document().map(Document::id) else { return };
        if self.validator.cancel(id) {
            self.status = tl!("Stopping the validation…").to_owned();
        }
    }

    /// How many times a validation of the document being shown was asked for (by F8 or while typing). What tests count.
    pub fn validations_requested(&self) -> usize {
        let Some(id) = self.session.active_document().map(Document::id) else { return 0 };
        self.views.get(&id).map_or(0, |v| v.auto.count)
    }

    /// How long a text is left alone before it is validated while it is typed in (the default is [`crate::auto_validate::DELAY`]).
    pub fn set_validate_delay(&mut self, delay: std::time::Duration) {
        self.validate_delay = delay;
    }

    /// Validate the document being shown now against its DTD and show the result in Messages (F8). The work is done in the background
    /// (the external parts of the DTD are files, read there) and reported when it arrives.
    pub(crate) fn validate_now(&mut self) {
        let kind = self.applied.unwrap_or(ThemeKind::Light);
        let Some(doc) = self.session.active_document() else { return };
        // A JSON or YAML document that names no schema is checked for its syntax only (a schema is named with `$schema`).
        if doc.language().is_html()
            || (doc.language().is_data() && !xmlcraft_engine::json_validation::names_a_schema(&doc.editor().text(), doc.language()))
        {
            self.check_now();
            return;
        }
        let (id, version) = (doc.id(), doc.editor().version());
        let name = doc.name().to_owned();
        let view = self.views.entry(id).or_insert_with(|| DocView::new(kind));
        // The well-formedness analysis of the same text is what Messages shows with it.
        if view.requested != Some(version) {
            view.requested = Some(version);
            self.analyzer.submit(id, version, doc.editor().buffer(), doc.language());
        }
        // F8 always checks again: what a document is checked against (a schema that is open and being edited, a DTD or a schema on
        // disk) can change with the text of the document the same. The answer to the last request would otherwise stand for it.
        view.validation = None;
        view.refresh_underlines();
        // The documents that are open are what a schema is read from first: one being edited is validated against as it is.
        self.submit_validation(true);
        self.validate_pending = Some((id, version));
        self.set_panel_visible(crate::Panel::Problems, true);
        self.status = fmt(tl!("Validating {name}…"), &[("name", &name)]);
        self.report_validation();
    }

    /// If a check (F7) is waiting and the analysis of the text it asked about has arrived (or a later one), say what it found.
    fn report_check(&mut self) {
        let Some((id, version)) = self.check_pending else { return };
        let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document(i)) else {
            self.check_pending = None; // closed meanwhile
            return;
        };
        let name = doc.name().to_owned();
        let Some(analysis) = self.views.get(&id).and_then(|v| v.analysis.as_ref()).filter(|a| a.version >= version) else { return };
        self.status = match analysis.skipped {
            Some(Skipped::TooLarge) => fmt(tl!("{name} is too large to check"), &[("name", &name)]),
            Some(Skipped::Failed) => fmt(tl!("Checking {name} failed. This is a bug; the document is unchanged."), &[("name", &name)]),
            // (Only a validation is stopped by the person.)
            Some(Skipped::Cancelled) => fmt(tl!("{name} is not checked"), &[("name", &name)]),
            // (A data file this large is read without a tree, which a JSON Schema needs.)
            None if analysis.error_count() == 0 && analysis.large && analysis.language.is_data() => {
                fmt(tl!("{name} has no syntax errors. A file this large is not checked against a schema."), &[("name", &name)])
            }
            None if analysis.error_count() == 0 && !analysis.language.says_well_formed() => {
                fmt(tl!("{name} has no syntax errors"), &[("name", &name)])
            }
            None if analysis.error_count() == 0 => fmt(tl!("{name} is well-formed"), &[("name", &name)]),
            None => {
                let count = plural(analysis.error_count(), tl!("{count} error"), tl!("{count} errors"));
                fmt(tl!("{name}: {count}"), &[("name", &name), ("count", &count)])
            }
        };
        self.check_pending = None;
    }

    /// The names of the two tags of the element the single caret of `doc` is in or next to, if the analysis is about the text as it is now
    /// (one about older text would put them in the wrong place).
    fn matching_tag_names(view: &DocView, editor: &xmlcraft_editor::Editor) -> Option<[std::ops::Range<usize>; 2]> {
        let analysis = view.analysis.as_ref().filter(|a| a.version == editor.version() && a.skipped.is_none())?;
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() {
            return None;
        }
        analysis.matching_tag(caret.head()).map(|m| [m.name, m.partner_name])
    }

    /// Link the names of the two tags of the element the caret is in the name of, so that what is typed in one is written into the other.
    /// A link follows the text through edits, so it is made from the analysis only when the caret is in no linked name, and only from an
    /// analysis of the text as it is now.
    fn link_tag_names(view: &DocView, editor: &mut xmlcraft_editor::Editor) {
        if editor.caret_in_linked_names() {
            return;
        }
        let caret = editor.primary();
        let names =
            view.analysis.as_ref().filter(|a| a.version == editor.version() && a.skipped.is_none()).and_then(|a| a.linked_names(caret.head()));
        match names {
            Some([a, b]) if editor.carets().len() == 1 && caret.is_empty() => drop(editor.link_names(a, b)),
            _ => editor.unlink_names(),
        }
    }

    /// Where things were on the screen in the last frame of the editor of the document being shown (for tests and the control channel).
    pub fn editor_geometry(&self) -> Option<xmlcraft_code_editor::Geometry> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.view.geometry()
    }

    /// Whether the editor of the document being shown wrapped long lines in its last frame, and how many rows its text took (for tests
    /// and the control channel).
    pub fn editor_rows(&self) -> Option<(bool, usize)> {
        let id = self.session.active_document()?.id();
        self.views.get(&id).map(|v| (v.view.is_wrapping(), v.view.rows()))
    }

    /// The names of the two tags the editor of the document being shown highlights now (the caret is in or next to one of them).
    pub fn highlighted_tag_names(&self) -> Option<[std::ops::Range<usize>; 2]> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.styler.tag_match().cloned()
    }

    /// The places an XSLT back-mapping marks in the document being shown.
    pub fn marked_origins(&self) -> Vec<std::ops::Range<usize>> {
        let view = self.session.active_document().and_then(|d| self.views.get(&d.id()));
        view.map(|v| v.styler.origins().to_vec()).unwrap_or_default()
    }

    /// The analysis of the document being shown, if there is one.
    pub(crate) fn active_analysis(&self) -> Option<&Analysis> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.analysis.as_ref()
    }

    /// The validation of the document being shown, if one was asked for (F8) and it is about the text as the analysis last saw it.
    pub(crate) fn active_validation(&self) -> Option<&Validation> {
        let id = self.session.active_document()?.id();
        self.views.get(&id)?.current_validation()
    }

    /// The problems found in the text of the document being shown, as (errors, warnings), once an analysis has arrived. It may be
    /// about a version slightly older than the text while a newer one is worked out.
    pub fn problems(&self) -> Option<(usize, usize)> {
        self.active_analysis().filter(|a| a.skipped.is_none()).map(|a| (a.error_count(), a.warning_count()))
    }

    /// How many times the XML Schema the document being shown names was asked for (it is asked for again when the schemas named, the
    /// place of the document or another open document change, not when the document itself is edited).
    pub fn schema_requests(&self) -> usize {
        let Some(id) = self.session.active_document().map(Document::id) else { return 0 };
        self.views.get(&id).map_or(0, |v| v.helpers.xsd_requests)
    }

    /// Whether the grammar of the DOCTYPE of the document being shown has been read, or the XML Schema it names has been loaded (what
    /// Entry Helpers offer comes from it).
    pub fn has_grammar(&self) -> bool {
        let Some(id) = self.session.active_document().map(Document::id) else { return false };
        self.views.get(&id).is_some_and(|v| v.helpers.grammar.is_some() || v.helpers.xsd.is_some() || v.helpers.rng.is_some())
    }

    /// The places in the text of the document being shown that are underlined as wrong: the ranges and how serious each is.
    pub fn underlined(&self) -> Vec<(std::ops::Range<usize>, xmlcraft_syntax::Severity)> {
        let Some(doc) = self.session.active_document() else { return Vec::new() };
        self.views.get(&doc.id()).map(|v| v.styler.underlines(doc.editor())).unwrap_or_default()
    }

    /// How the places of what was analysed in the document being shown have moved since: everything taken from an analysis or a
    /// validation (problems, the outline) is in the places of the analysed text, and is moved through this before it is used.
    pub(crate) fn active_shift(&self) -> xmlcraft_text::Shift {
        let Some(doc) = self.session.active_document() else { return Default::default() };
        self.views.get(&doc.id()).map(|v| v.styler.shift_for(doc.editor())).unwrap_or_default()
    }

    /// The validity problems found in the text of the document being shown, as (errors, warnings), once a validation of the text as it is
    /// now has arrived (an edit makes it out of date, and it is not shown again until F8 is pressed).
    pub fn validity(&self) -> Option<(usize, usize)> {
        self.active_validation().map(|v| (v.error_count(), v.warning_count()))
    }

    /// Comment out the lines the carets are on, or bring them back (⌘/); say why when that cannot be done.
    pub(crate) fn toggle_comment(&mut self) {
        let Some(doc) = self.session.active_document_mut() else { return };
        if let Err(refused) = doc.editor_mut().toggle_comment() {
            self.status = fmt(tl!("Can't comment that out: {why}"), &[("why", &refused.to_string())]);
        }
    }

    /// Pretty-print (or, with `minify`, strip the white space of) the document being shown, as one undoable edit. A document that is not
    /// well-formed (or, for JSON, with a syntax error) is left as it is and the reason is shown.
    pub(crate) fn reformat(&mut self, minify: bool) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let name = doc.name().to_owned();
        let result = if minify { doc.minify() } else { doc.pretty_print() };
        match result {
            Ok(true) => {
                self.status = fmt(if minify { tl!("Stripped the white space of {name}") } else { tl!("Pretty-printed {name}") }, &[("name", &name)])
            }
            Ok(false) => self.status = fmt(tl!("{name} needs no changes"), &[("name", &name)]),
            Err(xmlcraft_format::FormatError::Refused { message }) => self.message(tl!("Nothing was changed"), message),
            Err(xmlcraft_format::FormatError::NotWellFormed { message, offset }) => {
                let line = doc.editor().buffer().line_of(offset.min(doc.editor().buffer().len())) + 1;
                let title =
                    if doc.language().says_well_formed() { tl!("The document is not well-formed") } else { tl!("The document has syntax errors") };
                self.message(
                    title,
                    fmt(
                        tl!("{name} is left as it is: formatting does not guess what broken markup was meant to be. The first problem is on line {line}: {message}"),
                        &[("name", &name), ("line", &line.to_string()), ("message", &message)],
                    ),
                );
            }
        }
    }

    /// Sort the keys of the object or mapping at the caret of the shown document (Document ▸ Sort Keys; `recursive`: every one under it
    /// too). One undoable edit; a refusal (a syntax error, or a YAML text that would mean something else sorted) says why and changes
    /// nothing.
    pub(crate) fn sort_keys(&mut self, recursive: bool, order: xmlcraft_format::sort::KeyOrder) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let name = doc.name().to_owned();
        match doc.sort_keys(recursive, order) {
            Ok(true) => {
                self.status = fmt(
                    if recursive { tl!("Sorted the keys in {name}, all the way down") } else { tl!("Sorted the keys in {name}") },
                    &[("name", &name)],
                )
            }
            Ok(false) => self.status = tl!("The keys are sorted already").to_owned(),
            Err(xmlcraft_format::FormatError::Refused { message }) => self.message(tl!("The keys were not sorted"), message),
            Err(xmlcraft_format::FormatError::NotWellFormed { message, offset }) => {
                let line = doc.editor().buffer().line_of(offset.min(doc.editor().buffer().len())) + 1;
                self.message(
                    tl!("The keys were not sorted"),
                    fmt(
                        tl!("{name} has a syntax error on line {line}: {message}. Sorting does not guess what broken text was meant to be."),
                        &[("name", &name), ("line", &line.to_string()), ("message", &message)],
                    ),
                );
            }
        }
    }

    /// Check the document being shown now and show the result in Messages (F7). The check is the background analysis of the text as it
    /// is now (asked for at once if it has not been yet), reported when it arrives: the window never waits for a parse.
    pub(crate) fn check_now(&mut self) {
        let kind = self.applied.unwrap_or(ThemeKind::Light);
        let Some(doc) = self.session.active_document() else { return };
        let (id, version) = (doc.id(), doc.editor().version());
        let view = self.views.entry(id).or_insert_with(|| DocView::new(kind));
        if view.requested != Some(version) {
            view.requested = Some(version);
            self.analyzer.submit(id, version, doc.editor().buffer(), doc.language());
        }
        self.check_pending = Some((id, version));
        self.set_panel_visible(crate::Panel::Problems, true);
        self.report_check();
    }

    /// Select `range` in the document being shown and give the editor the keyboard (a message or an outline entry was clicked).
    pub(crate) fn jump_to(&mut self, range: std::ops::Range<usize>) {
        if let Some(doc) = self.session.active_document_mut() {
            doc.editor_mut().break_undo_group();
            doc.editor_mut().set_selection(range.start, range.end);
            self.focus_editor = true;
        }
    }

    /// Expand every `xi:include` of the shown document (Document ▸ Expand XIncludes). The resources are found on a worker thread as a schema's
    /// are (the open documents as they are being edited, the catalogs, the schemas that ship with the app, files, and the web through the
    /// download cache); the result is one minimal edit for each include, applied as one undoable step.
    pub(crate) fn expand_xincludes(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        if doc.language() != xmlcraft_engine::language::Language::Xml {
            self.status = tl!("XIncludes are an XML feature").to_owned();
            return;
        }
        let text = doc.editor().text();
        if !xmlcraft_engine::xinclude::has_include(&text) {
            self.status = tl!("There are no XIncludes to expand").to_owned();
            return;
        }
        let base = doc.path().map(|p| xmlcraft_platform::file_uri::uri_of(&p.to_string_lossy())).unwrap_or_default();
        let (id, version) = (doc.id(), doc.editor().version());
        let open = self.open_documents();
        self.xinclude.submit(id, xmlcraft_engine::xinclude::ExpandJob { version, text, base, open });
        self.status = tl!("Expanding the XIncludes…").to_owned();
    }

    fn receive_xinclude(&mut self, id: u64, outcome: xmlcraft_engine::xinclude::ExpandOutcome) {
        let Some(index) = self.session.position_of(id) else { return };
        let expanded = match outcome.result {
            Ok(expanded) => expanded,
            Err(e) => {
                self.status = fmt(tl!("The XIncludes were not expanded: {message}"), &[("message", &e.message)]);
                return;
            }
        };
        let Some(doc) = self.session.document_mut(index) else { return };
        if doc.editor().version() != outcome.version || !doc.editor_mut().apply_edits(&expanded.edits) {
            self.status = tl!("The document changed while its XIncludes were expanded; nothing was changed").to_owned();
            return;
        }
        self.status = fmt(tl!("Expanded {count} XIncludes"), &[("count", &expanded.includes.to_string())]);
    }

    /// Find the definition of the name at the caret (F12): in an XML Schema or a stylesheet (and what they include or import), a DTD file
    /// (and its modules), a JSON or YAML `$ref`, or an XQuery module, on a worker thread (the resolver may read files or download).
    pub(crate) fn go_to_definition(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let language = doc.language();
        use xmlcraft_engine::language::Language;
        if !matches!(language, Language::Xml | Language::Dtd) && !language.is_data() && !language.is_xquery() {
            self.status =
                tl!("Go to Definition is for names in an XML Schema, an XSLT stylesheet or a DTD, $ref in JSON and YAML, and XQuery").to_owned();
            return;
        }
        let (id, version, offset) = (doc.id(), doc.editor().version(), doc.editor().primary().head());
        let open = self.open_documents();
        // The versions of the open documents the answer will be about: a definition in one that changes meanwhile is not shown.
        self.definition_versions =
            self.session.documents().iter().filter_map(|d| d.path().map(|p| (p.to_string_lossy().into_owned(), d.editor().version()))).collect();
        self.definition.find(id, version, Subject { text: doc.editor().buffer(), language, path: doc.path() }, offset, open);
        self.status = tl!("Finding the definition…").to_owned();
    }

    fn receive_definition(&mut self, id: u64, answer: Answer) {
        let still_there = self
            .session
            .active_document()
            .is_some_and(|doc| doc.id() == id && doc.editor().version() == answer.version && doc.editor().primary().head() == answer.offset);
        if !still_there {
            return;
        }
        if let Some(error) = answer.error {
            self.status = error;
            return;
        }
        match answer.definition {
            Some(definition) => self.reveal_definition(id, &definition),
            None => self.status = tl!("No definition here").to_owned(),
        }
    }

    fn reveal_definition(&mut self, current: u64, definition: &Definition) {
        let open =
            self.session.documents().iter().find(|doc| doc.path().is_some_and(|path| same_file(&path.to_string_lossy(), &definition.location)));
        let target = if definition.location.is_empty() {
            Some(current)
        } else if let Some(doc) = open {
            // An open document is shown only as it was when the definition was looked for in it.
            let asked = self.definition_versions.iter().find(|(path, _)| same_file(path, &definition.location)).map(|(_, version)| *version);
            if asked != Some(doc.editor().version()) {
                self.status = tl!("The document changed meanwhile: press F12 again").to_owned();
                return;
            }
            Some(doc.id())
        } else if definition.location.starts_with("bundled:") || definition.location.contains("://") {
            None
        } else if self.open_path(Path::new(&definition.location)) {
            self.session.active_document().map(Document::id)
        } else {
            None
        };
        let Some(target) = target else {
            self.status = fmt(tl!("The definition is in {file}, which is not open"), &[("file", &definition.location)]);
            return;
        };
        let Some(index) = self.session.position_of(target) else { return };
        let Some(doc) = self.session.document_mut(index) else { return };
        // The range must still hold the name (a file opened from disk may differ from the text that was read).
        let holds_name = doc.editor().buffer().slice(definition.start..definition.end).is_ok_and(|t| t == definition.selected);
        if !holds_name {
            self.status = tl!("The definition is no longer where it was found: press F12 again").to_owned();
            return;
        }
        doc.editor_mut().set_selection(definition.start, definition.end);
        let name = doc.name().to_owned();
        self.focus_editor = true;
        self.status = fmt(tl!("Went to the definition in {name}"), &[("name", &name)]);
    }

    /// Go to a position typed as `line` or `line:column` (both counted from 1).
    pub(crate) fn go_to_line(&mut self, input: &str) -> bool {
        let Some((line, column)) = parse_position(input) else { return false };
        let Some(doc) = self.session.active_document() else { return false };
        let buffer = doc.editor().buffer();
        let line = line.saturating_sub(1).min(buffer.line_count().saturating_sub(1));
        let offset = buffer.offset_of(xmlcraft_text::Position { line, col: column.saturating_sub(1) });
        self.jump_to(offset..offset);
        if let Some(doc) = self.session.active_document() {
            let id = doc.id();
            // Put the line near the top, where it is easy to find.
            if let Some(view) = self.views.get_mut(&id) {
                view.view.scroll_to_line(line.saturating_sub(3));
            }
        }
        true
    }

    // --- showing ---------------------------------------------------------------------------------------------------------------

    /// The middle of the window: the editor of the document being shown, or the home view.
    pub(crate) fn central(&mut self, ui: &mut egui::Ui) {
        self.sync_split();
        let Some(index) = self.session.active() else {
            match crate::home::show(ui, self.session.recent().paths()) {
                Some(crate::home::Choice::Open(path)) => drop(self.open_path(&path)),
                Some(crate::home::Choice::Command(id)) => drop(self.execute(id)),
                None => {}
            }
            return;
        };
        let grid = self.views.get(&self.session.document(index).map_or(0, Document::id)).is_some_and(|v| v.grid.is_some());
        // The find bar is above the editor (both panes of a split one); what it looks for is shown in the text.
        if !grid {
            self.find_bar(ui);
            // The keys of a completion popup that is open go to it, not to the editor.
            self.completion_keys(ui);
        }
        if self.split.is_some() {
            self.split_panes(ui);
        } else {
            self.editor_pane(ui, index, 0, true);
        }
    }

    /// The editor (or the grid) of the document at `index` in pane `pane`; `focused` says it is the one with the keyboard, the only one
    /// that offers completions and hints. Whether its editor has egui's focus.
    pub(crate) fn editor_pane(&mut self, ui: &mut egui::Ui, index: usize, pane: usize, focused: bool) -> bool {
        let kind = self.applied.unwrap_or(ThemeKind::Light);
        // Not in the frame of a click: egui takes the focus back from the editor at a click that is not on it (a clicked message or
        // outline entry asks for the editor in that very frame), so the request waits one frame. Nor while a dialog was up in the
        // frame before: egui gives nothing under one the keyboard, and the request of a dialog that just closed would be lost.
        let waiting = ui.input(|i| i.pointer.any_click()) || ui.memory(|m| m.top_modal_layer().is_some());
        let focus = focused && self.focus_editor && !waiting;
        if focus {
            self.focus_editor = false;
            // The editor is given the keyboard in this frame: a list at the caret that was just opened from a menu is its.
            self.editor_has_focus = true;
        } else if focused && self.focus_editor && self.dialog.is_none() {
            // (A dialog that is open draws frames of its own accord: there is nothing to hurry it with.)
            ui.ctx().request_repaint();
        }
        let tokens = Tokens::get(ui.ctx());
        let colors = editor_colors(&tokens);
        let zoom = self.editor_zoom;
        let (soft_wrap, show_whitespace, indent_guides) = (self.soft_wrap, self.show_whitespace, self.indent_guides);
        // A document shown as a grid has no editor: the grid is the view of its text.
        let id = self.session.document(index).map_or(0, Document::id);
        if let Some(grid) = self.views.get_mut(&id).and_then(|v| v.grid.as_mut()) {
            // (A grid reads the keys when no field has them: only the grid of the focused pane does.)
            grid.passive = !focused;
            // The editor of the other pane gives the keyboard up, or the grid could not have it.
            if focus {
                ui.memory_mut(|m| {
                    if let Some(had) = m.focused() {
                        m.surrender_focus(had);
                    }
                });
            }
            self.show_grid(ui, index);
            return false;
        }
        let Some(doc) = self.session.document_mut(index) else { return false };
        let (id, version) = (doc.id(), doc.editor().version());
        let matches = self.find.shown_matches(id, version);
        let search_scope = self.find.scope_in(id, doc.editor());
        let view = self.views.entry(id).or_insert_with(|| DocView::new(kind));
        if view.styler.set_syntax(match doc.language() {
            l if l.is_json_like() => crate::editor_view::Colouring::Json,
            l if l.is_yaml() => crate::editor_view::Colouring::Yaml,
            l if l.is_xquery() => crate::editor_view::Colouring::XQuery,
            l if l.is_dtd() => crate::editor_view::Colouring::Dtd,
            l if l.is_relax_ng_compact() => crate::editor_view::Colouring::RelaxNgCompact,
            _ => crate::editor_view::Colouring::Xml,
        }) {
            view.restyle();
        }
        view.styler.set_matches(matches);
        view.styler.set_search_scope(search_scope);
        view.styler.set_tag_match(Self::matching_tag_names(view, doc.editor()));
        // The places a mapped XSLT transformation marks, while its card is up.
        let shown = self.workbench.is_visible(crate::Panel::Query);
        view.styler.set_origins(crate::tools::query::origin_marks(&mut self.query, shown, doc));
        Self::link_tag_names(view, doc.editor_mut());
        // (The second pane's editor is its own widget: its own focus and scroll.)
        let salt = if pane == 0 { egui::Id::unique(("xmlcraft-editor", id)) } else { egui::Id::unique(("xmlcraft-editor", id, pane)) };
        if focus {
            let widget = ui.make_persistent_id(salt);
            ui.memory_mut(|m| m.request_focus(widget));
        }
        let output = CodeEditor::new(salt, doc.editor_mut(), &mut view.view, colors)
            .font(theme::mono(13.0 * zoom))
            .soft_wrap(soft_wrap)
            .show_whitespace(show_whitespace)
            .indent_guides(indent_guides)
            .styler(&mut view.styler)
            .show(ui);
        if output.response.clicked() || output.selection_changed {
            // (The marks are worked out from the caret before the editor is drawn: the next frame shows them.)
            crate::tools::query::origin_clicked(&mut self.query, id, output.response.clicked());
            ui.ctx().request_repaint();
        }
        let has_focus = output.response.has_focus();
        // The mark of something that can be folded was clicked: fold it, knowing how far it goes from the analysis of the text as it is.
        if let Some(line) = output.fold_clicked {
            // (The fold is made in the view of the pane that was clicked.)
            if !focused {
                self.move_to_pane(pane);
            }
            self.when_analysed(Then::FoldLine(line));
        }
        if !focused {
            return has_focus || output.response.clicked();
        }
        self.editor_has_focus = has_focus;
        // A completion is offered after typing, and goes when the text or the caret changed in any other way.
        if output.typed {
            self.update_completion();
        } else if output.changed || output.selection_changed {
            self.completion = None;
        }
        self.show_completion(ui.ctx());
        // What is wrong where the pointer rests is said in a tip (once it has rested a moment).
        if let Some(offset) = output.hover {
            let messages = crate::problems::messages_at(self, offset);
            // (What the JSON Schema of a JSON or YAML document says of the name or value is said too.)
            let words = self.data_hover(offset).or_else(|| self.xquery_hover(offset));
            // (What the DTD or XML Schema declares for the element or attribute under the pointer.)
            let declared = self.grammar_hover(ui.ctx(), offset);
            if !messages.is_empty() || words.is_some() || declared.is_some() {
                let syntax = crate::editor_view::SyntaxTokens::for_kind(tokens.kind);
                output.response.clone().on_hover_ui_at_pointer(|ui| {
                    ui.set_max_width(380.0);
                    for (severity, message) in &messages {
                        let (icon, colour) = match severity {
                            xmlcraft_syntax::Severity::Error => ("circle-x", syntax.error),
                            xmlcraft_syntax::Severity::Warning => ("triangle-alert", syntax.warning),
                            _ => ("info", syntax.info),
                        };
                        ui.horizontal_top(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                            crate::icons::paint(ui, rect, icon, 15.0, colour);
                            ui.label(message);
                        });
                    }
                    if let Some(words) = &words {
                        if !messages.is_empty() {
                            ui.separator();
                        }
                        ui.label(words);
                    }
                    if let Some(tip) = &declared {
                        if !messages.is_empty() {
                            ui.separator();
                        }
                        crate::hover_help::show(ui, tip);
                    }
                });
            }
        }
        has_focus
    }

    /// Where things were on the screen in the last frame of the editor of pane `pane` of a split editor (for tests).
    pub fn pane_geometry(&self, pane: usize) -> Option<xmlcraft_code_editor::Geometry> {
        let id = *self.split.as_ref()?.docs.get(pane)?;
        self.views.get(&id)?.view_of(pane)?.geometry()
    }

    /// While files are dragged over the window, say that dropping opens them.
    pub(crate) fn show_drop_hint(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let t = Tokens::get(ctx);
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("xmlcraft-drop-hint")));
        painter.rect_filled(screen, 0.0, t.accent.gamma_multiply(0.12));
        painter.rect_stroke(screen.shrink(8.0), 10.0, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
        painter.text(screen.center(), egui::Align2::CENTER_CENTER, tl!("Drop to open"), theme::semibold(20.0), t.accent_text);
    }

    // --- closing ---------------------------------------------------------------------------------------------------------------

    /// Close the document at `index`, asking first when it has unsaved changes.
    pub fn request_close(&mut self, index: usize) {
        let Some(doc) = self.session.document(index) else { return };
        if doc.is_dirty() {
            let id = doc.id();
            self.session.set_active(Some(index));
            self.dialog = Some(Dialog::Unsaved { id, then: AfterClose::Close });
        } else {
            self.close_index(index);
        }
    }

    /// Close without asking (the caller has).
    pub(crate) fn close_document(&mut self, id: u64) {
        if let Some(index) = self.session.position_of(id) {
            self.close_index(index);
        }
    }

    fn close_index(&mut self, index: usize) {
        if let Some(closed) = self.session.close(index) {
            self.recovery_forget(closed.id());
            self.validator.forget(closed.id());
            self.views.remove(&closed.id());
            self.analyzer.forget(closed.id());
        }
    }

    /// Close the documents at `indices` that have no unsaved changes; those that do are left open. Returns how many were left.
    pub(crate) fn close_clean_indices(&mut self, mut indices: Vec<usize>) -> usize {
        indices.sort_unstable();
        indices.dedup();
        let mut left = 0;
        // Closing from the right keeps the lower indices valid.
        for index in indices.into_iter().rev() {
            match self.session.document(index) {
                Some(doc) if doc.is_dirty() => left += 1,
                Some(_) => self.close_index(index),
                None => {}
            }
        }
        left
    }

    // --- saving ----------------------------------------------------------------------------------------------------------------

    /// Save the document being shown.
    pub(crate) fn save_active(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.id_of_active() {
            self.save_document(ctx, id, None);
        }
    }

    pub(crate) fn save_as_active(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.id_of_active() {
            self.pick_save_as(ctx, id, None);
        }
    }

    /// Save a document where it came from; one without a file yet asks where.
    pub(crate) fn save_document(&mut self, ctx: &egui::Context, id: u64, then: Option<AfterClose>) {
        let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document(i)) else { return };
        match doc.path().map(Path::to_path_buf) {
            None => {
                self.pick_save_as(ctx, id, then);
            }
            Some(_) if !doc.can_overwrite_source() => self.dialog = Some(Dialog::Lossy { id, then }),
            Some(path) => self.write_document(ctx, id, path, false, then),
        }
    }

    /// Save a document under the name the user chose. Replacing a file that is not the document's own is the panel's question (the
    /// native panel asks before replacing); when the name is the document's own file, the check for outside changes still applies.
    pub(crate) fn save_document_as(&mut self, ctx: &egui::Context, id: u64, path: PathBuf, then: Option<AfterClose>) {
        self.write_document(ctx, id, path, false, then);
    }

    /// Write the document to `path`. Unless `force` (the user said to overwrite), a file that is the document's own and changed on disk
    /// since it was read is not replaced without asking.
    pub(crate) fn write_document(&mut self, ctx: &egui::Context, id: u64, path: PathBuf, force: bool, then: Option<AfterClose>) {
        let Some(index) = self.session.position_of(id) else { return };
        let Some(doc) = self.session.document(index) else { return };
        let same_file = doc.path() == Some(path.as_path());
        // What the file looked like when it was found unchanged: it must still be that file when the new bytes take its place.
        let mut expected = None;
        if same_file
            && !force
            && let Some(stamp) = doc.stamp()
        {
            match files::changed_on_disk(&path, stamp) {
                DiskChange::Unchanged | DiskChange::Touched(_) => expected = Some(*stamp),
                DiskChange::Modified | DiskChange::Missing if path.exists() => {
                    self.dialog = Some(Dialog::OverwriteChanged { id, path, then });
                    return;
                }
                DiskChange::Modified | DiskChange::Missing => {}
            }
        }
        let Some(doc) = self.session.document_mut(index) else { return };
        let prep = doc.prepare_save_as(&path);
        let now = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
        let bytes = match doc.to_bytes_for(&path, now) {
            Ok(bytes) => bytes,
            Err(SaveError::Unmappable(error)) => {
                doc.undo_save_as(prep);
                self.dialog = Some(Dialog::Unmappable { id, path, then, character: error.ch });
                return;
            }
            Err(SaveError::Lossy) => {
                doc.undo_save_as(prep);
                self.dialog = Some(Dialog::Lossy { id, then });
                return;
            }
            Err(SaveError::Invalid(why)) => {
                doc.undo_save_as(prep);
                self.quitting = false;
                self.message(tl!("Couldn't save the file"), why);
                return;
            }
        };
        let outcome = match &expected {
            Some(stamp) => files::write_file_if_unchanged_since(&path, &bytes, stamp),
            None => files::write_file(&path, &bytes).map_err(files::UnlessChanged::Io),
        };
        match outcome {
            Ok(written) => {
                let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                if let Some(doc) = self.session.document_mut(index) {
                    doc.mark_saved_bytes(canonical.clone(), Some(written.stamp), Some(&bytes));
                    self.status = fmt(tl!("Saved {name}"), &[("name", doc.name())]);
                }
                self.session.remember_recent(canonical);
                // The file may be new in the project folder.
                self.project.refresh();
                let quitting = matches!(then, Some(AfterClose::Quit));
                self.after_save(ctx, id, then);
                // The new bytes are in place (the document is saved), but the folder could not be flushed: say so. While quitting, a
                // question would hold the quit up for something the person cannot change, so it goes to the log.
                if let Some(warning) = written.not_flushed {
                    log::warn!("{warning}");
                    if !quitting {
                        self.information(tl!("Saved, but it may not survive a power cut"), warning);
                    }
                }
                // A grammar made from a document can be assigned to it now that it has a place (not on the way to closing).
                if then.is_none() && self.dialog.is_none() {
                    self.offer_assignment(id);
                }
            }
            Err(files::UnlessChanged::Changed) => {
                // Another program wrote the file while this one was saving it: ask, as if it had been found before.
                if let Some(doc) = self.session.document_mut(index) {
                    doc.undo_save_as(prep);
                }
                self.dialog = Some(Dialog::OverwriteChanged { id, path, then });
            }
            Err(files::UnlessChanged::Io(e)) => {
                if let Some(doc) = self.session.document_mut(index) {
                    doc.undo_save_as(prep);
                }
                self.quitting = false;
                self.message(
                    tl!("Couldn't save the file"),
                    fmt(tl!("{path}: {error}"), &[("path", &path.display().to_string()), ("error", &e.to_string())]),
                );
            }
        }
    }

    fn after_save(&mut self, ctx: &egui::Context, id: u64, then: Option<AfterClose>) {
        match then {
            Some(AfterClose::Close) => self.close_document(id),
            Some(AfterClose::Quit) => {
                self.close_document(id);
                self.continue_quit(ctx);
            }
            None => {}
        }
    }

    /// Save as UTF-8 when the document's encoding cannot hold a character. (The XML declaration is brought in line with an edit.) The
    /// check for outside changes still applies: the user answered the encoding question, not that one.
    pub(crate) fn change_encoding_and_write(&mut self, ctx: &egui::Context, id: u64, path: PathBuf, then: Option<AfterClose>) {
        if let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document_mut(i)) {
            doc.set_encoding(Encoding::UTF_8, false);
        }
        self.write_document(ctx, id, path, false, then);
    }

    /// Replace the characters the encoding cannot hold by character references in the text, then write. Where a reference would not
    /// mean the same (a comment, a CDATA section, a processing instruction, a name) nothing is changed and the user is told which
    /// character it is.
    pub(crate) fn write_with_references(&mut self, ctx: &egui::Context, id: u64, path: PathBuf, then: Option<AfterClose>) {
        let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document_mut(i)) else { return };
        match doc.apply_character_references() {
            Ok(_) => self.write_document(ctx, id, path, false, then),
            Err(error) => {
                let (character, line) = match &error {
                    SaveError::Unmappable(e) => (e.ch, doc.editor().buffer().line_of(e.offset) + 1),
                    SaveError::Lossy | SaveError::Invalid(_) => ('\u{FFFD}', 0),
                };
                self.quitting = false;
                self.message(
                    tl!("A character reference won't do here"),
                    fmt(
                        tl!("The character '{character}' (U+{code}) on line {line} cannot be written in this file's encoding, and it is in a comment, a CDATA section, a processing instruction or a name, where a character reference would not mean the same. Save the file as UTF-8 instead."),
                        &[("character", &character.to_string()), ("code", &format!("{:04X}", u32::from(character))), ("line", &line.to_string())],
                    ),
                );
            }
        }
    }

    // --- reverting and outside changes -----------------------------------------------------------------------------------------

    /// Throw away the changes of the document being shown and read the file again (after asking, when there are changes).
    pub(crate) fn revert_active(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let id = doc.id();
        if doc.path().is_none() {
            return;
        }
        if doc.is_dirty() {
            self.dialog = Some(Dialog::ConfirmRevert { id });
        } else {
            self.reload_document(id);
        }
    }

    pub(crate) fn reload_document(&mut self, id: u64) {
        let Some(index) = self.session.position_of(id) else { return };
        let Some(path) = self.session.document(index).and_then(|d| d.path().map(Path::to_path_buf)) else { return };
        match files::read_file(&path) {
            Ok(loaded) => {
                if let Some(doc) = self.session.document_mut(index) {
                    match doc.reload(&loaded.bytes, Some(loaded.stamp)) {
                        Ok(()) => self.status = fmt(tl!("Reloaded {name} from disk"), &[("name", doc.name())]),
                        Err(e) => self.message(tl!("Couldn't reload the file"), e.to_string()),
                    }
                }
                if let Some(view) = self.views.get_mut(&id) {
                    view.forget_text();
                    view.styler.reset();
                    // What was worked out about the old text (its outline, its problems) is not about this one.
                    view.analysis = None;
                    view.requested = None;
                }
            }
            Err(e) => self.message(
                tl!("Couldn't reload the file"),
                fmt(tl!("{path}: {error}"), &[("path", &path.display().to_string()), ("error", &e.to_string())]),
            ),
        }
    }

    /// Look at the files of the open documents: one that changed on disk is reloaded if it has no edits, and otherwise the user is asked.
    /// Called when the window gets the focus back.
    pub fn check_disk_changes(&mut self) {
        let mut changed: Vec<(u64, bool)> = Vec::new();
        let mut touched: Vec<(u64, FileStamp)> = Vec::new();
        for doc in self.session.documents() {
            let (Some(path), Some(stamp)) = (doc.path(), doc.stamp()) else { continue };
            match files::changed_on_disk(path, stamp) {
                DiskChange::Unchanged => {}
                // Remembered, so that the file is not read again every time.
                DiskChange::Touched(now) => touched.push((doc.id(), now)),
                DiskChange::Modified => changed.push((doc.id(), doc.is_dirty())),
                DiskChange::Missing => {
                    self.status = fmt(tl!("{name} can't be found or read on disk any more. Saving will write it again."), &[("name", doc.name())]);
                }
            }
        }
        for (id, now) in touched {
            if let Some(index) = self.session.position_of(id)
                && let Some(doc) = self.session.document_mut(index)
            {
                doc.set_stamp(Some(now));
            }
        }
        for (id, dirty) in changed {
            if dirty {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Reload { id });
                }
            } else {
                self.reload_document(id);
            }
        }
        // The DTDs, schemas and catalogs that are not open are looked at too.
        self.check_grammar_files();
    }

    /// Accept the file as it is on disk without reading it (the user chose to keep their version): ask no more about this change. The
    /// text stays as it is and stays unsaved.
    pub(crate) fn keep_version(&mut self, id: u64) {
        let Some(index) = self.session.position_of(id) else { return };
        let Some(path) = self.session.document(index).and_then(|d| d.path().map(Path::to_path_buf)) else { return };
        // Read for its digest, so that a later change of attributes alone is known for what it is; a file that cannot be read is only looked at.
        if let Ok(stamp) = files::read_file(&path).map(|read| read.stamp).or_else(|_| files::stamp_of(&path))
            && let Some(doc) = self.session.document_mut(index)
        {
            doc.set_stamp(Some(stamp));
        }
    }

    // --- quitting --------------------------------------------------------------------------------------------------------------

    /// Quit, after the documents with unsaved changes have each been dealt with.
    pub(crate) fn request_quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        self.continue_quit(ctx);
    }

    pub(crate) fn continue_quit(&mut self, ctx: &egui::Context) {
        if !self.quitting || self.dialog.is_some() {
            return;
        }
        if let Some(index) = self.session.documents().iter().position(Document::is_dirty) {
            let id = self.session.documents()[index].id();
            self.session.set_active(Some(index));
            self.dialog = Some(Dialog::Unsaved { id, then: AfterClose::Quit });
            return;
        }
        self.quit_confirmed = true;
        self.recovery_finish();
        self.release_control_file();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// `12` or `12:5`: a line, and optionally a column (counted in characters), from 1.
fn parse_position(input: &str) -> Option<(usize, usize)> {
    let (line, column) = match input.trim().split_once(':') {
        Some((line, column)) => (line.trim().parse().ok()?, column.trim().parse().ok()?),
        None => (input.trim().parse().ok()?, 1),
    };
    (line >= 1 && column >= 1).then_some((line, column))
}

/// Whether two locations name one file: the same text, or the same real path (a resolver may hand back `\\?\C:\…` or other
/// spellings of a path a document was opened by).
fn same_file(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_a_line_and_maybe_a_column() {
        assert_eq!(parse_position("12"), Some((12, 1)));
        assert_eq!(parse_position(" 12 : 5 "), Some((12, 5)));
        for bad in ["", "0", "0:3", "3:0", "a", "1:b", "-4", "1:2:3", ":"] {
            assert_eq!(parse_position(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_validation_that_comes_late_does_not_replace_a_newer_one() {
        let validation = |version| Validation {
            version,
            verdict: Verdict::Valid,
            problems: Vec::new(),
            truncated: false,
            found: 0,
            invoice: None,
            consulted: Vec::new(),
        };
        let mut view = DocView::new(ThemeKind::Light);
        view.set_validation(validation(5));
        view.set_validation(validation(3));
        assert_eq!(view.validation.as_ref().map(|v| v.version), Some(5));
        view.set_validation(validation(6));
        assert_eq!(view.validation.as_ref().map(|v| v.version), Some(6));
    }
}
