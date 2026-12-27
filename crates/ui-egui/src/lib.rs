#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! The egui shell of XmlCraft: the window chrome, panes and theme, with the look of PdfCraft.

mod about;
mod ai;
pub use ai::AiBackend;
mod after_analysis;
mod assign;
mod auto_validate;
mod bar_actions;
mod bookmarks;
mod business_chip;
mod catalog_ui;
mod chrome;
mod commands;
mod completion;
mod control;
mod data_assist;
mod declaration;
mod dialog;
mod documents;
pub mod editor_view;
mod entry_helpers;
mod find_bar;
mod generate;
mod grammar_sources;
mod grid_table;
mod grid_view;
mod header;
mod home;
mod hover_help;
mod http_pane;
mod i18n;
mod icon_data;
mod icons;
mod invoice_folder;
mod invoice_form;
mod kit;
mod load_schema;
mod motion;
mod new_from_template;
mod os_requests;
pub use os_requests::OsRequest;
mod outline;
pub use outline::OutlineRowInfo;
mod palette;
mod pickers;
mod preferences;
mod preview_host;
mod problems;
mod quick_fix;
mod recovery;
mod schema_rename;
mod shortcuts;
mod snippets;
mod split;
mod status_pickers;
mod structure;
pub mod system_fonts;
pub mod theme;
pub use control::{ControlClient, Reply as ControlReply};
mod tools;
mod updates;
mod widgets;
mod workbench;
mod xquery_assist;
pub use workbench::{Panel, Place};
pub mod zoom;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use xmlcraft_engine::EditorPreferences;
use xmlcraft_engine::Session;
use xmlcraft_engine::analysis::Analyzer;
use xmlcraft_engine::schema::Schemas;
use xmlcraft_engine::validation::{ResolverFactory, Validator};
use xmlcraft_engine::xsd_definition::DefinitionFinder;
pub use xmlcraft_platform::network::Network;
use xmlcraft_text::eol::Eol;

use crate::dialog::Dialog;
use crate::documents::DocView;
use crate::i18n::tl;
use crate::pickers::Pickers;
use crate::theme::{ThemeKind, ThemePreference};
use crate::workbench::Workbench;

pub const APP_NAME: &str = "XmlCraft";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The key under which the preferences are saved in eframe's storage.
const STORAGE_KEY: &str = "xmlcraft";

/// The editing views of a document. Only the text view exists in the first release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Text,
}

/// A document tab as the strip shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    pub name: String,
    pub dirty: bool,
}

/// What is saved between runs. Anything missing or malformed falls back to its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    theme: ThemePreference,
    /// Where the panels are, and which are shown. Read by [`Workbench::load`] (which also migrates the pane switches of 0.2.1), not by
    /// serde: a damaged layout must not cost the other preferences.
    #[serde(skip_deserializing)]
    workspace: craft_ui::docking::Workspace<workbench::Panel>,
    /// The files opened or saved lately, newest first (paths that are not valid text are not kept).
    recent: Vec<String>,
    /// Entry Helpers write the content an element requires with it.
    entry_mandatory: bool,
    /// A document that names a grammar is validated in the background when it has been left alone for a moment.
    validate_typing: bool,
    /// How much larger or smaller than normal the editor's text is (View ▸ Zoom In, Zoom Out, Actual Size).
    editor_zoom: f32,
    /// OASIS catalogs the person named (paths), consulted before the schemas that ship with the app.
    user_catalogs: Vec<String>,
    /// The Compare tool shows the two documents side by side (else it lists the differences).
    compare_side_by_side: bool,
    /// The activity rail shows the name of each tool window beside its icon (View ▸ Rail Labels).
    rail_labels: bool,
    /// The activity rail shows the tools for other kinds of documents too (its More button).
    rail_all: bool,
    /// Characters the app's fonts lack are drawn with a font installed on this computer (Preferences ▸ Appearance).
    system_fonts: bool,
    /// Long lines wrap in the editor (View ▸ Soft Wrap). Off unless the person turns it on: XML, JSON and YAML are read by their lines
    /// and their indentation, a file opens as it always has, and a file saved before the switch says nothing about it.
    soft_wrap: bool,
    /// The editor marks spaces, tabs and line endings (View ▸ Show Whitespace). Off unless the person turns it on.
    show_whitespace: bool,
    /// The editor draws a line down each indentation level (View ▸ Indentation Guides). Off unless the person turns it on.
    indent_guides: bool,
    /// The XPath expressions and XQuery queries run from the Query tool's fields, newest first (never anything of a document).
    xpath_history: Vec<String>,
    xquery_history: Vec<String>,
    /// The folder open in the Project panel (kept when it cannot be read just now: the panel says so).
    project_folder: Option<String>,
    /// How wide a tab is shown, and how new documents are indented and ended (Preferences ▸ Editing).
    tab_width: usize,
    indent_size: usize,
    use_tabs: bool,
    /// `lf`, `crlf` or `cr`.
    new_line_ending: String,
    /// Typing writes pairs of quotes and brackets, and end tags.
    auto_pair: bool,
    auto_close: bool,
    /// How long after the last keystroke a document is validated while it is typed in.
    validation_delay_ms: u64,
    /// Schemas may be downloaded from this computer and the local network too.
    local_network: bool,
    /// The keyboard shortcuts the person chose, by command id (empty: none).
    shortcuts: std::collections::BTreeMap<String, String>,
    /// Who is asked for AI help, and what the person allowed (Preferences ▸ AI). Never a key.
    ai: ai::AiPrefs,
    /// The sender's logo, colour, footer and payment code on invoice PDFs (E-Rechnung ▸ PDF).
    invoice_branding: tools::einvoice::BrandingForm,
}

/// The shortest and the longest pause after which a document is validated.
const VALIDATION_DELAYS: std::ops::RangeInclusive<u64> = 200..=10_000;

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            workspace: Workbench::default().workspace().clone(),
            recent: Vec::new(),
            entry_mandatory: true,
            validate_typing: true,
            editor_zoom: 1.0,
            user_catalogs: Vec::new(),
            compare_side_by_side: true,
            rail_labels: true,
            rail_all: false,
            system_fonts: true,
            soft_wrap: false,
            show_whitespace: false,
            indent_guides: false,
            xpath_history: Vec::new(),
            xquery_history: Vec::new(),
            project_folder: None,
            tab_width: 4,
            indent_size: 2,
            use_tabs: false,
            new_line_ending: "lf".to_owned(),
            auto_pair: true,
            auto_close: true,
            validation_delay_ms: auto_validate::DELAY_MS,
            local_network: false,
            shortcuts: std::collections::BTreeMap::new(),
            ai: ai::AiPrefs::default(),
            invoice_branding: Default::default(),
        }
    }
}

impl Prefs {
    /// Read saved preferences; anything unreadable gives the defaults rather than an error.
    fn load(saved: Option<&str>) -> Self {
        let value: serde_json::Value = saved.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let mut prefs: Self = Self::deserialize(&value).unwrap_or_default();
        prefs.workspace = Workbench::load(&value).workspace().clone();
        prefs.editor_zoom = zoom::sanitized(prefs.editor_zoom);
        let editor = prefs.editor_preferences();
        (prefs.tab_width, prefs.indent_size) = (editor.tab_width, editor.indent_size);
        prefs.new_line_ending = editor.new_line_ending.label().to_ascii_lowercase();
        prefs.validation_delay_ms = prefs.validation_delay_ms.clamp(*VALIDATION_DELAYS.start(), *VALIDATION_DELAYS.end());
        prefs
    }

    /// The part of the preferences the editor follows.
    fn editor_preferences(&self) -> EditorPreferences {
        EditorPreferences {
            tab_width: self.tab_width,
            indent_size: self.indent_size,
            use_tabs: self.use_tabs,
            new_line_ending: match self.new_line_ending.as_str() {
                "crlf" => Eol::CrLf,
                "cr" => Eol::Cr,
                _ => Eol::Lf,
            },
            auto_pair: self.auto_pair,
            auto_close: self.auto_close,
        }
        .sanitized()
    }
}

pub struct XmlCraftApp {
    pub theme_preference: ThemePreference,
    /// The activity rail shows the name beside each icon (a saved preference).
    rail_labels: bool,
    /// The activity rail shows the tools for other kinds of documents too (a saved preference).
    rail_all: bool,
    /// Draw what the app's fonts lack with a font installed on this computer (a saved preference; see [`system_fonts`]).
    system_fonts: bool,
    /// Long lines wrap in the editor (View ▸ Soft Wrap, a saved preference). Only the drawing changes, never the text.
    soft_wrap: bool,
    /// The editor marks the whitespace (View ▸ Show Whitespace, a saved preference).
    show_whitespace: bool,
    /// The editor draws indentation guides (View ▸ Indentation Guides, a saved preference).
    indent_guides: bool,
    /// The editor area in two panes (View ▸ Split Editor), while it is split.
    split: Option<crate::split::Split>,
    pub mode: Mode,
    /// The editor and the panels around it: where each is, and which are shown.
    workbench: Workbench,
    pub palette_open: bool,
    pub palette_query: String,
    palette_last_query: String,
    palette_selected: usize,
    /// The open documents and the commands that act on them.
    pub session: Session,
    /// Works out each document's problems and outline in the background.
    analyzer: Analyzer,
    /// Checks each document against its DTD in the background, when asked (F8).
    validator: Validator,
    /// Finds where an XML Schema name is defined (F12), and the versions of the open documents when it was asked.
    definition: DefinitionFinder,
    definition_versions: Vec<(String, u64)>,
    /// Expands the XIncludes of a document in the background (the resources may be downloaded).
    xinclude: xmlcraft_engine::xinclude::XIncludeExpander,
    /// Make schemas and sample documents in the background, when the Generate dialogs ask.
    schema_generator: xmlcraft_engine::generate::SchemaGenerator,
    sample_generator: xmlcraft_engine::generate::SampleGenerator,
    /// Learns a JSON Schema from a data document in the background (Generate JSON Schema…), and the request it waits for.
    json_schema_generator: xmlcraft_engine::json_infer::JsonSchemaGenerator,
    json_schema_waiting: Option<u64>,
    /// Makes a sample from a JSON Schema in the background (Generate Sample JSON…), and the request it waits for.
    json_sample_generator: xmlcraft_engine::json_sample::JsonSampleGenerator,
    /// The request being waited for, and the schema it is made from.
    json_sample_waiting: Option<(u64, xmlcraft_engine::ai::grammar::Grammar)>,
    /// What the samples that are open were made from, so that values filled into them can be held against it.
    sample_grammars: std::collections::HashMap<u64, std::sync::Arc<xmlcraft_engine::ai::grammar::Grammar>>,
    /// Compares the documents of the Compare window.
    comparer: xmlcraft_engine::compare::Comparer,
    /// Evaluates the expressions of the XPath window.
    xpath: xmlcraft_engine::xpath::XPathRunner,
    /// Applies the stylesheets of the Transform window.
    xslt: xmlcraft_engine::xslt::XsltRunner,
    /// Runs the queries of the Query tool's XQuery tab.
    xquery: xmlcraft_engine::xquery::XQueryRunner,
    /// The Query tool window (XPath and XSLT): its forms and their last results.
    query: tools::query::QueryTool,
    /// Completion and history of the Query tool's fields.
    query_assist: tools::query_assist::Assist,
    /// The Compare tool window (compare and merge): its forms and the last comparison.
    compare: tools::compare::CompareTool,
    /// The Transform tool window (convert between formats): its form and the preview.
    transform: tools::transform::TransformTool,
    /// The HTTP & OpenAPI tool window: the operation, the request and the answer.
    http_tool: tools::http::HttpTool,
    /// The SOAP tool window: the request, the answer and the debugger's proxy (which runs whether or not the panel is shown).
    soap_tool: tools::soap::SoapTool,
    /// The Search tool window (Find in Files): its form and its last result.
    search: tools::search::SearchTool,
    /// The E-Rechnung tool window: its tab, the invoice model, the validation report and the PDF it made.
    einvoice: tools::einvoice::EInvoiceTool,
    folder_check: invoice_folder::FolderCheck,
    invoice_form: Option<Box<invoice_form::InvoiceForm>>,
    /// The Preview tool window: the page, the browser view and the copy for the system browser.
    preview: tools::preview::PreviewTool,
    /// The XBRL tool window: the facts, contexts, units and findings of an instance.
    xbrl: tools::xbrl::XbrlTool,
    /// The Schema tool window: the content-model diagram of the document's schema.
    schema_tool: tools::schema::SchemaTool,
    /// The Project tool window: the open folder, its tree, the problems of its check and its schema index.
    project: tools::project::ProjectTool,
    /// Where the Project panel moves deleted files: the person's Trash, where there is one.
    trash: Option<xmlcraft_platform::project_ops::Trash>,
    /// The Info tool window: what the schema says about what the caret is on.
    info_tool: tools::info::InfoTool,
    /// Counts the requests the Generate dialogs make, so that an answer says which it is for.
    generate_serial: u64,
    /// Fetches the schema a document names (Load Schema, Schema Resolution), and the request being waited for.
    schema_fetcher: xmlcraft_engine::schema_fetch::SchemaFetcher,
    loading_schema: Option<u64>,
    resolution_serial: Option<u64>,
    /// The completion being offered at the caret, if any (see `completion.rs`).
    completion: Option<completion::Completion>,
    /// Completion was asked for (Edit ▸ Complete), not set off by typing: the popup opens where nothing has been typed too.
    completion_explicit: bool,
    /// What XQuery completion keeps between keystrokes (the imported modules, the context document's names).
    xquery_assist: xquery_assist::Cache,
    /// Whether the editor had the keyboard at the last frame (the keys of a completion popup are the editor's only then).
    editor_has_focus: bool,
    /// Reads each document's DOCTYPE into a grammar in the background (what Entry Helpers offer comes from it).
    schemas: Schemas,
    /// What the threads of the SOAP and OpenAPI windows answer on.
    http: http_pane::HttpWorker,
    /// What the tab strip remembers: the tab last scrolled to and a tab being dragged.
    tab_strip: chrome::TabStripState,
    /// Autosave recovery: what is kept of unsaved documents, and what an earlier session left.
    recovery: recovery::Recovery,
    /// The user's snippet file (none: only the built-in snippets).
    snippets_file: Option<std::path::PathBuf>,
    /// Loads the XML Schema a document names, for Entry Helpers.
    xsd_schemas: xmlcraft_engine::xsd_schemas::XsdSchemas,
    rng_schemas: xmlcraft_engine::rng_schemas::RngSchemas,
    /// Grammars made from a document that are not saved yet.
    assign_offers: Vec<generate::AssignOffer>,
    /// Looks whether the files the grammars were read from changed.
    file_watch: xmlcraft_engine::file_watch::FileWatch,
    /// Loads the JSON Schema a JSON or YAML document names, for completion and hover.
    json_schemas: xmlcraft_engine::json_schemas::JsonSchemas,
    /// Entry Helpers write the content an element requires with it.
    entry_mandatory: bool,
    /// What the Entry Helpers filter field holds, the row chosen with the arrow keys (among those that can be chosen), and whether the
    /// keyboard is to go to the field at the next frame.
    entry_filter: String,
    entry_selected: usize,
    entry_focus: bool,
    /// Validate a document that names a grammar when it has been left alone for a moment (View: Schema ▸ Validate While Typing).
    validate_typing: bool,
    /// The editor's text size relative to normal (View ▸ Zoom In, Zoom Out, Actual Size; see [`zoom`]).
    editor_zoom: f32,
    /// The catalogs the person named, as paths (Preferences ▸ Schemas).
    user_catalogs: Vec<String>,
    /// What each of them maps, as it was last read.
    catalog_views: std::collections::HashMap<String, std::rc::Rc<catalog_ui::CatalogView>>,
    /// What the grammars a document names are downloaded with.
    network: Network,
    /// How long a text is left alone before that.
    validate_delay: std::time::Duration,
    /// The page of the Preferences window that is shown.
    preferences_page: preferences::Page,
    /// The keyboard shortcuts the person chose, and the Keyboard page of Preferences: the command whose keys are being recorded,
    /// what was said about the last ones, and the filter.
    shortcuts: std::sync::Arc<shortcuts::Shortcuts>,
    recording: Option<&'static str>,
    shortcut_note: String,
    shortcut_filter: String,
    /// The tip about the name the pointer rests on.
    /// What the attribute value at the caret may name, for the document, version and caret it was found for.
    reference_cache: completion::ReferenceCache,
    hover_help: hover_help::HoverHelp,
    /// The text typed into the Outline's filter box.
    outline_filter: String,
    /// Which problems the Problems panel lists, and the one last gone to (where it starts in the text).
    problem_filter: problems::Filter,
    /// (the document's id, where in its text); a switch of tab leaves the other document's marker alone.
    problem_selected: Option<(u64, usize)>,
    /// Line and column of the listed problems.
    problem_places: std::cell::RefCell<problems::Places>,
    /// The find and replace bar.
    find: find_bar::FindBar,
    /// The text typed into Go to Line, and whether its field is still to be given the keyboard (once, when the dialog opens).
    goto_input: String,
    goto_focus: bool,
    /// A check (F7) is waiting for the analysis of this version of this document, to report its result.
    check_pending: Option<(u64, u64)>,
    /// A validation (F8) is waiting for the result for this version of this document, to report it.
    validate_pending: Option<(u64, u64)>,
    /// A command (the jump to the matching tag, folding) that is waiting for the analysis of the text it was asked in.
    waiting: Option<after_analysis::Waiting>,
    /// What the editor keeps for each open document (layout caches, colouring), by document id.
    views: HashMap<u64, DocView>,
    /// The question being asked, if any.
    dialog: Option<Dialog>,
    /// AI help: the preferences, the connection, and what is being reviewed.
    ai: ai::AiState,
    pickers: Pickers,
    /// Answers the next file picker with these paths instead of showing one (tests and automation).
    pub pick_override: Option<Vec<std::path::PathBuf>>,
    /// The egui context, for commands that show panels and dialogs.
    ctx: Option<egui::Context>,
    /// Put the keyboard focus in the editor on the next frame.
    focus_editor: bool,
    /// The panel that is to be given the keyboard when it is next drawn (F6).
    pane_wanted: Option<Panel>,
    problem_keys: problems::ProblemKeys,
    /// The app is closing, one document at a time, asking about each that has unsaved changes.
    quitting: bool,
    /// Every question is answered: the next close request goes through.
    quit_confirmed: bool,
    /// Whether the window had the focus last frame, to notice getting it back.
    was_focused: bool,
    /// Commands for the window that a command asked for; sent on the next frame.
    viewport_commands: Vec<egui::ViewportCommand>,
    /// What the status bar says instead of "Ready": the last command's trouble, if any.
    pub status: String,
    /// The opt-in control channel (`--control`), when one is attached.
    control: Option<control::Control>,
    /// The file that tells clients where the control channel is; removed when the window closes for good.
    control_file: Option<std::path::PathBuf>,
    /// What the operating system asks for (macOS Apple events), once the app binary has connected it.
    os_requests: Option<Box<dyn FnMut() -> Vec<OsRequest>>>,
    /// On macOS the tab strip is the title bar.
    pub integrated_titlebar: bool,
    /// The colours currently installed in egui, so they are applied only when they change.
    applied: Option<ThemeKind>,
}

impl XmlCraftApp {
    /// An app that downloads nothing: what tests make. The program makes it with [`XmlCraftApp::with_network`].
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::with_network(cc, Network::none())
    }

    /// An app whose schemas and DTDs are downloaded with `network`.
    pub fn with_network(cc: &eframe::CreationContext<'_>, network: Network) -> Self {
        let saved = cc.storage.and_then(|s| s.get_string(STORAGE_KEY));
        Self::with_saved_preferences(cc, network, saved.as_deref())
    }

    /// An app made from preferences saved as [`eframe::App::save`] writes them (what a restart reads back), instead of eframe's storage.
    pub fn with_saved_preferences(cc: &eframe::CreationContext<'_>, network: Network, saved: Option<&str>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::install_fonts(&cc.egui_ctx);
        let prefs = Prefs::load(saved);
        if !prefs.system_fonts {
            system_fonts::install(&cc.egui_ctx, false);
        }
        let mut app = Self::with_prefs_and_network(prefs, network);
        app.ctx = Some(cc.egui_ctx.clone());
        let repaint = cc.egui_ctx.clone();
        app.analyzer.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.validator.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.definition.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.xinclude.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.schema_generator.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.sample_generator.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.json_schema_generator.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.json_sample_generator.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.comparer.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.xpath.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.xslt.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.xquery.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.schema_fetcher.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.schemas.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.xsd_schemas.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.rng_schemas.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.file_watch.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.schema_tool.on_done({
            let repaint = repaint.clone();
            move || repaint.request_repaint()
        });
        app.json_schemas.on_done(move || repaint.request_repaint());
        app
    }

    #[cfg(test)]
    fn with_prefs(prefs: Prefs) -> Self {
        Self::with_prefs_and_network(prefs, Network::none())
    }

    fn with_prefs_and_network(prefs: Prefs, network: Network) -> Self {
        network.set_user_catalogs(prefs.user_catalogs.clone());
        // The resolvers of the background workers are made when a request is: they see the catalogs as they are then.
        let resolvers = || -> ResolverFactory {
            let network = network.clone();
            std::sync::Arc::new(move |buffers| network.resolver(buffers))
        };
        let mut session = Session::new();
        session.set_recent(xmlcraft_engine::Recent::from_paths(prefs.recent.iter().map(std::path::PathBuf::from)));
        session.set_editor_preferences(prefs.editor_preferences());
        network.set_private_hosts(prefs.local_network);
        Self {
            theme_preference: prefs.theme,
            mode: Mode::default(),
            workbench: Workbench::from_workspace(prefs.workspace),
            palette_open: false,
            palette_query: String::new(),
            palette_last_query: String::new(),
            palette_selected: 0,
            session,
            analyzer: Analyzer::new(),
            // The external parts of a DTD, and the documents of a schema, are open documents, the DTDs and schemas that ship with the app
            // (found by their public identifiers and namespaces), files the person can read and what the web has (kept on
            // disk).
            validator: Validator::new(resolvers()),
            definition: DefinitionFinder::new(resolvers()),
            definition_versions: Vec::new(),
            xinclude: xmlcraft_engine::xinclude::XIncludeExpander::new(resolvers()),
            schema_generator: xmlcraft_engine::generate::SchemaGenerator::new(),
            sample_generator: xmlcraft_engine::generate::SampleGenerator::new(resolvers()),
            json_schema_generator: xmlcraft_engine::json_infer::JsonSchemaGenerator::new(),
            json_schema_waiting: None,
            json_sample_generator: xmlcraft_engine::json_sample::JsonSampleGenerator::new(resolvers()),
            json_sample_waiting: None,
            sample_grammars: std::collections::HashMap::new(),
            comparer: xmlcraft_engine::compare::Comparer::new(),
            xpath: xmlcraft_engine::xpath::XPathRunner::new(),
            xslt: xmlcraft_engine::xslt::XsltRunner::new(),
            xquery: xmlcraft_engine::xquery::XQueryRunner::new(resolvers()),
            query: tools::query::QueryTool::default(),
            query_assist: tools::query_assist::Assist::new(&prefs.xpath_history, &prefs.xquery_history),
            compare: tools::compare::CompareTool::new(prefs.compare_side_by_side),
            rail_labels: prefs.rail_labels,
            rail_all: prefs.rail_all,
            system_fonts: prefs.system_fonts,
            soft_wrap: prefs.soft_wrap,
            show_whitespace: prefs.show_whitespace,
            indent_guides: prefs.indent_guides,
            split: None,
            transform: tools::transform::TransformTool::default(),
            http_tool: tools::http::HttpTool::default(),
            soap_tool: tools::soap::SoapTool::default(),
            search: tools::search::SearchTool::default(),
            einvoice: {
                let mut tool = tools::einvoice::EInvoiceTool::default();
                tool.set_branding(prefs.invoice_branding.clone());
                tool
            },
            folder_check: invoice_folder::FolderCheck::default(),
            invoice_form: None,
            preview: tools::preview::PreviewTool::default(),
            xbrl: tools::xbrl::XbrlTool::default(),
            schema_tool: tools::schema::SchemaTool::new(resolvers()),
            project: tools::project::ProjectTool::with_root(prefs.project_folder.as_ref().map(std::path::PathBuf::from)),
            trash: xmlcraft_platform::project_ops::Trash::system(),
            info_tool: tools::info::InfoTool::default(),
            generate_serial: 0,
            schema_fetcher: xmlcraft_engine::schema_fetch::SchemaFetcher::new(resolvers()),
            loading_schema: None,
            resolution_serial: None,
            completion: None,
            completion_explicit: false,
            xquery_assist: xquery_assist::Cache::default(),
            editor_has_focus: false,
            outline_filter: String::new(),
            problem_filter: problems::Filter::All,
            problem_selected: None,
            problem_places: Default::default(),
            find: find_bar::FindBar::default(),
            goto_input: String::new(),
            goto_focus: false,
            check_pending: None,
            validate_pending: None,
            schemas: Schemas::new(resolvers()),
            http: http_pane::HttpWorker::default(),
            recovery: recovery::Recovery::default(),
            snippets_file: None,
            tab_strip: chrome::TabStripState::default(),
            xsd_schemas: xmlcraft_engine::xsd_schemas::XsdSchemas::new(resolvers()),
            rng_schemas: xmlcraft_engine::rng_schemas::RngSchemas::new(resolvers()),
            assign_offers: Vec::new(),
            file_watch: xmlcraft_engine::file_watch::FileWatch::new(std::sync::Arc::new(xmlcraft_platform::schema_files::LocalFiles)),
            json_schemas: xmlcraft_engine::json_schemas::JsonSchemas::new(resolvers()),
            entry_mandatory: prefs.entry_mandatory,
            entry_filter: String::new(),
            entry_selected: 0,
            entry_focus: false,
            validate_typing: prefs.validate_typing,
            editor_zoom: zoom::sanitized(prefs.editor_zoom),
            user_catalogs: prefs.user_catalogs.clone(),
            network,
            validate_delay: std::time::Duration::from_millis(prefs.validation_delay_ms),
            preferences_page: preferences::Page::default(),
            ai: ai::AiState::new(prefs.ai.clone()),
            shortcuts: std::sync::Arc::new(shortcuts::Shortcuts::load(&prefs.shortcuts)),
            recording: None,
            shortcut_note: String::new(),
            shortcut_filter: String::new(),
            reference_cache: None,
            hover_help: hover_help::HoverHelp::default(),
            waiting: None,
            views: HashMap::new(),
            dialog: None,
            pickers: Pickers::default(),
            catalog_views: std::collections::HashMap::new(),
            pick_override: None,
            ctx: None,
            focus_editor: false,
            pane_wanted: None,
            problem_keys: Default::default(),
            quitting: false,
            quit_confirmed: false,
            was_focused: true,
            viewport_commands: Vec::new(),
            status: String::new(),
            control: None,
            control_file: None,
            os_requests: None,
            integrated_titlebar: cfg!(target_os = "macos"),
            applied: None,
        }
    }

    fn prefs(&self) -> Prefs {
        Prefs {
            theme: self.theme_preference,
            workspace: self.workbench.workspace().clone(),
            recent: self.session.recent().paths().iter().filter_map(|path| path.to_str().map(str::to_owned)).collect(),
            entry_mandatory: self.entry_mandatory,
            validate_typing: self.validate_typing,
            editor_zoom: self.editor_zoom,
            user_catalogs: self.user_catalogs.clone(),
            compare_side_by_side: self.compare.side_by_side(),
            rail_labels: self.rail_labels,
            rail_all: self.rail_all,
            system_fonts: self.system_fonts,
            soft_wrap: self.soft_wrap,
            show_whitespace: self.show_whitespace,
            indent_guides: self.indent_guides,
            xpath_history: self.query_assist.xpath.history.entries().to_vec(),
            xquery_history: self.query_assist.xquery.history.entries().to_vec(),
            project_folder: self.project.root().and_then(|p| p.to_str().map(str::to_owned)),
            tab_width: self.session.editor_preferences().tab_width,
            indent_size: self.session.editor_preferences().indent_size,
            use_tabs: self.session.editor_preferences().use_tabs,
            new_line_ending: self.session.editor_preferences().new_line_ending.label().to_ascii_lowercase(),
            auto_pair: self.session.editor_preferences().auto_pair,
            auto_close: self.session.editor_preferences().auto_close,
            validation_delay_ms: u64::try_from(self.validate_delay.as_millis()).unwrap_or(*VALIDATION_DELAYS.end()),
            local_network: self.network.private_hosts(),
            shortcuts: self.shortcuts.save(),
            ai: self.ai.prefs.clone(),
            invoice_branding: self.einvoice.branding().clone(),
        }
    }

    /// Ask AI providers through `backend`: a test's own, so that nothing leaves the computer.
    pub fn set_ai_backend(&mut self, backend: AiBackend) {
        self.ai.backend = backend;
        self.ai.keys_changed();
    }

    /// The key under which [`eframe::App::save`] keeps the preferences.
    pub const STORAGE_KEY: &'static str = STORAGE_KEY;

    /// Whether a panel is shown.
    pub fn panel_visible(&self, panel: Panel) -> bool {
        self.workbench.is_visible(panel)
    }

    /// Show or hide a panel (the editor stays); what went wrong goes to the status bar.
    pub fn set_panel_visible(&mut self, panel: Panel, visible: bool) {
        if let Err(e) = self.workbench.set_visible(panel, visible) {
            self.status =
                crate::i18n::fmt(tl!("{panel} cannot be shown or hidden: {reason}"), &[("panel", panel.title()), ("reason", &e.to_string())]);
        }
    }

    /// Where a panel is, `None` while it is hidden.
    pub fn panel_place(&self, panel: Panel) -> Option<Place> {
        self.workbench.place(panel)
    }

    /// Whether the editor had the keyboard at the last frame (tests).
    pub fn editor_focused(&self) -> bool {
        self.editor_has_focus
    }

    /// Whether the SOAP debugger's proxy is listening.
    pub(crate) fn soap_running(&self) -> bool {
        self.soap_tool.proxy_running()
    }

    /// Whether a tool window has something to say about the document being shown: the rail draws its icon dimmed when it has not
    /// (what the rail asks, with what the command bar takes the document for).
    pub fn panel_relevant(&mut self, panel: Panel) -> bool {
        let Some(ctx) = self.ctx.clone() else { return panel.relevant(self.active_doc_kind()) };
        let bar = self.active_bar_kind(&ctx);
        panel.relevant_in(self.active_doc_kind(), bar, self.soap_running())
    }

    /// Whether a hidden tool window has news (the rail's dot): a search that finished while Search was hidden.
    pub fn panel_attention(&self, panel: Panel) -> bool {
        self.workbench.attention(panel)
    }

    /// The panels whose tab carries the accent underline at the last frame: the shown tab of each tab group of several.
    pub fn underlined_tabs(&self) -> Vec<Panel> {
        self.workbench.underlined().to_vec()
    }

    /// Change the arrangement of the panels, all or none, as a drag or a menu would.
    pub fn apply_layout(&mut self, actions: Vec<craft_ui::docking::Action<Panel>>) -> Result<(), String> {
        self.workbench.apply(actions).map(drop).map_err(|e| e.to_string())
    }

    /// Attach the opt-in control channel (`--control`): the returned client sends requests that the app answers at the start of
    /// each frame. Called once, before the first frame.
    pub fn attach_control(&mut self, ctx: &egui::Context) -> ControlClient {
        let (control, client) = control::attach(ctx);
        self.control = Some(control);
        client
    }

    /// Remember the control file, so it is removed when the app closes (it names a port nobody listens on after that).
    pub fn set_control_file(&mut self, file: std::path::PathBuf) {
        self.control_file = Some(file);
    }

    /// Remove the control file, once. Called when a close request is about to go through; on macOS the process ends in
    /// `terminate:` without returning to `main`, so the app cannot leave this to its caller.
    pub fn release_control_file(&mut self) {
        if let Some(file) = self.control_file.take() {
            let _ = std::fs::remove_file(file);
        }
    }

    /// The colours currently installed, once a frame has applied them.
    pub fn applied_theme(&self) -> Option<ThemeKind> {
        self.applied
    }

    /// Install the colours for the current preference and system setting, when they changed.
    fn sync_theme(&mut self, ctx: &egui::Context) {
        let system = ctx.system_theme().map(|t| t == egui::Theme::Dark);
        let kind = self.theme_preference.resolve(system, ThemeKind::Light);
        if self.applied != Some(kind) {
            theme::apply(ctx, kind);
            self.applied = Some(kind);
            // Open documents are coloured again, in the new theme's colours.
            for view in self.views.values_mut() {
                view.styler.set_theme(kind);
                view.restyle();
            }
        }
    }
}

impl eframe::App for XmlCraftApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_theme(ctx);
        shortcuts::publish(ctx, &self.shortcuts);
        if let Some(mut control) = self.control.take() {
            control.tick(ctx, self);
            self.control = Some(control);
        }
        self.handle_shortcuts(ctx);
        self.process_picks(ctx);
        self.handle_dropped_files(ctx);
        self.handle_os_requests(ctx);
        // Getting the window back: another program may have changed the files in the meantime.
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.was_focused {
            self.check_disk_changes();
            self.project.refresh();
        }
        self.was_focused = focused;
        // After everything above that can change a text, so that this frame asks for the analysis of the text it will draw.
        self.pump_analysis();
        self.pump_generate();
        self.pump_compare();
        self.pump_xpath();
        self.pump_xpath_debug(ctx);
        self.pump_transform();
        self.pump_xquery();
        self.pump_http();
        self.tick_proxy();
        self.recovery_tick(ctx);
        self.pump_schema_fetch();
        for command in self.viewport_commands.drain(..) {
            ctx.send_viewport_cmd(command);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.quit_confirmed || !self.has_unsaved_changes() {
                self.recovery_finish();
                self.release_control_file();
                self.close_preview();
            } else {
                // Unsaved work: stop the close and ask, document by document. The request may have come from the Dock menu or at log
                // out, with the app hidden, minimized or behind another: the question has to be seen. (Focusing does nothing for a
                // window that is not visible, so it is shown first.)
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                os_requests::bring_to_front(ctx);
                self.request_quit(ctx);
            }
        }
        // Last, so it sees any `CancelClose` above: on macOS a close quits through `terminate:` (the Touch Bar crash).
        craft_quit::on_close_request(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let t = theme::Tokens::get(ui.ctx());
        chrome::tab_strip(self, ui);
        chrome::command_bar(self, ui);
        // The status bar is outermost at the bottom, the problems panel sits above it; the rail is outermost on the left.
        chrome::status_bar(self, ui);
        // The palette before the editor: its keys are its own while it is open.
        palette::show(self, ui.ctx());
        // The rail is always there (on the home view with the document's tool windows disabled).
        chrome::activity_rail(self, ui);
        // The editor (with the document header, or the home view) and the panels around it, in the docking engine.
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel)).show(ui, |ui| workbench::show(self, ui));
        self.show_dialog(ui.ctx());
        self.show_drop_hint(ui.ctx());
        // Last: the browser view goes where the Preview panel was drawn, unless something drawn since is over it.
        self.sync_preview(ui.ctx(), frame);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        match serde_json::to_string(&self.prefs()) {
            Ok(json) => storage.set_string(STORAGE_KEY, json),
            Err(e) => log::warn!("could not save the preferences: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_shortcuts_are_saved_with_the_preferences_and_read_back() {
        let app = XmlCraftApp::with_prefs(Prefs::load(Some(r#"{"shortcuts":{"xml.validate":"Cmd+Alt+U","file.save":"K","no.such":"F6"}}"#)));
        let saved = app.prefs().shortcuts;
        // A letter alone would make typing run a command, and a command that is gone is forgotten.
        assert_eq!(saved.into_iter().collect::<Vec<_>>(), [("xml.validate".to_owned(), "Cmd+Alt+U".to_owned())]);
    }

    #[test]
    fn the_recent_files_are_saved_with_the_preferences_and_read_back() {
        let prefs = Prefs { recent: vec!["/x/a.xml".into(), "/x/b.xml".into(), "/x/a.xml".into()], ..Prefs::default() };
        let app = XmlCraftApp::with_prefs(prefs);
        // Read back without the repeat, newest first.
        assert_eq!(app.recent_files(), [std::path::PathBuf::from("/x/a.xml"), "/x/b.xml".into()]);
        let saved = serde_json::to_string(&app.prefs()).expect("serialises");
        let again = XmlCraftApp::with_prefs(Prefs::load(Some(&saved)));
        assert_eq!(again.recent_files(), app.recent_files());
        // Preferences from before there were recent files, and unreadable ones, give an empty list.
        assert!(XmlCraftApp::with_prefs(Prefs::load(Some(r#"{"left_open":false}"#))).recent_files().is_empty());
        assert!(XmlCraftApp::with_prefs(Prefs::load(Some("not json"))).recent_files().is_empty());
        assert!(XmlCraftApp::with_prefs(Prefs::load(Some(r#"{"recent":"nope"}"#))).recent_files().is_empty());
    }

    fn app_with_tabs(n: usize) -> XmlCraftApp {
        let mut app = XmlCraftApp::with_prefs(Prefs::default());
        for i in 0..n {
            app.session.open(Some(format!("/x/{i}.xml").into()), b"<a/>", None).expect("opens");
        }
        app
    }

    #[test]
    fn defaults_open_the_outline_entry_helpers_and_messages() {
        let p = Prefs::default();
        let app = XmlCraftApp::with_prefs(p.clone());
        assert!(Panel::ALL.iter().all(|panel| app.panel_visible(*panel) == panel.spec().default_visible));
        assert!(!app.panel_visible(Panel::Search), "Search waits for a search");
        assert_eq!(p.theme, ThemePreference::System);
    }

    #[test]
    fn preferences_round_trip() {
        let p = Prefs { theme: ThemePreference::Dark, ..Prefs::default() };
        let mut app = XmlCraftApp::with_prefs(p);
        app.set_panel_visible(Panel::Outline, false);
        app.apply_layout(vec![craft_ui::docking::Action::MovePanel {
            panel: Panel::EntryHelpers,
            to: craft_ui::docking::Target::NewDock { side: craft_ui::docking::Side::End },
        }])
        .expect("moves");
        let p = app.prefs();
        let json = serde_json::to_string(&p).expect("serialises");
        assert_eq!(Prefs::load(Some(&json)), p);
        let again = XmlCraftApp::with_prefs(Prefs::load(Some(&json)));
        assert!(!again.panel_visible(Panel::Outline));
        assert_eq!(again.panel_place(Panel::EntryHelpers), Some(Place::Right));
    }

    #[test]
    fn the_catalogs_the_person_named_are_remembered_and_given_to_the_network() {
        assert!(Prefs::default().user_catalogs.is_empty());
        assert!(Prefs::load(Some(r#"{"left_open": false}"#)).user_catalogs.is_empty(), "an old file that does not say has none");
        let named = Prefs { user_catalogs: vec!["/x/a.xml".into(), "/x/b.xml".into()], ..Prefs::default() };
        let again = Prefs::load(Some(&serde_json::to_string(&named).expect("serialises")));
        assert_eq!(again.user_catalogs, ["/x/a.xml", "/x/b.xml"]);
        let app = XmlCraftApp::with_prefs(again);
        assert_eq!(app.prefs().user_catalogs, ["/x/a.xml", "/x/b.xml"], "it is what the app saves, too");
        assert_eq!(app.network.user_catalogs().len(), 2, "and what its resolvers use");
        let mut app = app;
        app.add_user_catalog("/x/c.xml");
        assert_eq!(app.network.user_catalogs().len(), 3, "a catalog added later is used at once");
        app.remove_user_catalog(0);
        assert_eq!(app.network.user_catalogs().len(), 2, "and one removed is not");
    }

    #[test]
    fn the_zoom_is_remembered_and_one_in_the_file_is_kept_in_range() {
        assert_eq!(Prefs::default().editor_zoom, 1.0);
        assert_eq!(Prefs::load(Some(r#"{"left_open": false}"#)).editor_zoom, 1.0, "an old file that does not say");
        let zoomed = Prefs { editor_zoom: 1.5, ..Prefs::default() };
        let again = Prefs::load(Some(&serde_json::to_string(&zoomed).expect("serialises")));
        assert!((again.editor_zoom - 1.5).abs() < 1e-4);
        assert!((XmlCraftApp::with_prefs(again).prefs().editor_zoom - 1.5).abs() < 1e-4, "it is what the app saves, too");
        assert_eq!(Prefs::load(Some(r#"{"editor_zoom": 400.0}"#)).editor_zoom, zoom::MAX);
        assert_eq!(Prefs::load(Some(r#"{"editor_zoom": -1.0}"#)).editor_zoom, zoom::MIN);
    }

    #[test]
    fn validating_while_typing_is_on_unless_it_was_turned_off_and_it_is_remembered() {
        assert!(Prefs::default().validate_typing);
        assert!(Prefs::load(Some(r#"{"left_open": false}"#)).validate_typing, "an old file that does not say is on");
        let off = Prefs { validate_typing: false, ..Prefs::default() };
        let again = Prefs::load(Some(&serde_json::to_string(&off).expect("serialises")));
        assert!(!again.validate_typing);
        assert!(!XmlCraftApp::with_prefs(again).prefs().validate_typing, "it is what the app saves, too");
    }

    #[test]
    fn a_legacy_settings_file_with_the_old_work_offline_key_loads_and_downloading_is_unaffected() {
        // Settings saved by 0.4.0 and earlier have a `work_offline` key (the switch is gone): it is ignored, and the rest is read as it
        // was written.
        let legacy = r#"{"validate_typing": false, "work_offline": true, "editor_zoom": 1.5, "user_catalogs": ["a/catalog.xml"]}"#;
        let prefs = Prefs::load(Some(legacy));
        let expected = Prefs { validate_typing: false, editor_zoom: 1.5, user_catalogs: vec!["a/catalog.xml".to_owned()], ..Prefs::default() };
        assert_eq!(prefs, expected);
        // An app given a network that can download still downloads.
        let fetcher: std::sync::Arc<dyn xmlcraft_resolve::Fetcher> = std::sync::Arc::new(NeverAsked);
        let network = Network::new(Some(fetcher), None, std::sync::Arc::new(xmlcraft_resolve::FixedClock(0)));
        let app = XmlCraftApp::with_prefs_and_network(prefs, network);
        assert!(app.network.can_download());
        assert_eq!(app.command_checked("xml.work_offline"), None, "there is no such command");
        let saved = serde_json::to_string(&app.prefs()).expect("serializes");
        assert!(!saved.contains("work_offline"), "the old key is not written back: {saved}");
    }

    /// A client that is never asked (the test downloads nothing).
    struct NeverAsked;

    impl xmlcraft_resolve::Fetcher for NeverAsked {
        fn fetch(
            &self,
            url: &str,
            _: &xmlcraft_resolve::Conditions,
            _: &xmlcraft_resolve::FetchLimits,
        ) -> Result<xmlcraft_resolve::FetchOutcome, xmlcraft_resolve::FetchError> {
            Err(xmlcraft_resolve::FetchError::Network(format!("{url} was not to be asked")))
        }
    }

    #[test]
    fn unreadable_preferences_give_the_defaults() {
        for saved in [None, Some(""), Some("not json"), Some("[1,2]"), Some("{\"theme\": 7}"), Some("null")] {
            assert_eq!(Prefs::load(saved), Prefs::default(), "{saved:?}");
        }
    }

    #[test]
    fn hostile_preference_values_are_repaired() {
        // Sizes of 0.2.1 out of range are clamped to what its panes allowed.
        let p = Prefs::load(Some(r#"{"side_panels": {"messages_height": 1e30, "outline_width": -5.0, "helpers_width": 0.0}}"#));
        assert!(p.workspace.validate().is_ok());
        // Unknown fields and a missing field are tolerated.
        let app = XmlCraftApp::with_prefs(Prefs::load(Some(r#"{"future": true, "bottom_open": false}"#)));
        assert!(!app.panel_visible(Panel::Problems));
        assert!(app.panel_visible(Panel::Outline));
        // A damaged layout costs only the layout.
        let p = Prefs::load(Some(r#"{"theme": "Dark", "workspace": {"layout": 5}}"#));
        assert_eq!(p.theme, ThemePreference::Dark);
        assert_eq!(p.workspace, Prefs::default().workspace);
    }

    #[test]
    fn closing_a_tab_keeps_the_selection_sensible() {
        let mut app = app_with_tabs(3);
        app.session.set_active(Some(1));
        app.request_close(1);
        assert_eq!((app.tabs().len(), app.active()), (2, Some(0)), "the left neighbour becomes active");
        app.request_close(1);
        assert_eq!(app.active(), Some(0));
        app.request_close(0);
        assert_eq!((app.tabs().len(), app.active()), (0, None), "the home view when the last tab goes");
    }

    #[test]
    fn closing_before_the_active_tab_follows_it() {
        let mut app = app_with_tabs(3);
        app.session.set_active(Some(2));
        app.request_close(0);
        assert_eq!(app.active(), Some(1));
        assert_eq!(app.tabs()[1].name, "2.xml");
        app.session.set_active(None);
        app.request_close(0);
        assert_eq!(app.active(), None, "the home view stays");
    }

    #[test]
    fn closing_a_tab_that_does_not_exist_is_harmless() {
        let mut app = app_with_tabs(1);
        app.request_close(5);
        app.request_close(usize::MAX);
        assert_eq!(app.tabs().len(), 1);
        assert_eq!(XmlCraftApp::with_prefs(Prefs::default()).tabs().len(), 0);
    }

    #[test]
    fn a_tab_with_unsaved_changes_asks_before_it_closes() {
        let mut app = app_with_tabs(2);
        app.session.document_mut(1).expect("there").editor_mut().type_text("x");
        assert!(app.has_unsaved_changes());
        app.request_close(1);
        assert_eq!(app.tabs().len(), 2, "still open: the question comes first");
        assert!(matches!(app.dialog, Some(Dialog::Unsaved { .. })));
    }

    #[test]
    fn the_control_file_is_removed_once_and_only_by_the_app_that_owns_it() {
        let dir = std::env::temp_dir().join(format!("xmlcraft-control-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("control.json");
        std::fs::write(&file, "{}").expect("file");
        let mut app = XmlCraftApp::with_prefs(Prefs::default());
        app.release_control_file();
        assert!(file.exists(), "an app with no control file removes nothing");
        app.set_control_file(file.clone());
        app.release_control_file();
        assert!(!file.exists());
        app.release_control_file();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsaved_changes_are_noticed() {
        let mut app = app_with_tabs(2);
        assert!(!app.has_unsaved_changes());
        app.session.document_mut(1).expect("there").editor_mut().type_text("x");
        assert!(app.has_unsaved_changes());
    }
    #[test]
    fn the_rail_labels_are_on_unless_the_person_turned_them_off_and_that_is_saved() {
        assert!(Prefs::default().rail_labels);
        assert!(Prefs::load(Some(r#"{"left_open": false}"#)).rail_labels, "an old file that does not say shows the names");
        assert!(Prefs::load(Some("not json")).rail_labels);
        let off = Prefs { rail_labels: false, ..Prefs::default() };
        let again = Prefs::load(serde_json::to_string(&off).ok().as_deref());
        assert!(!again.rail_labels);
        let app = XmlCraftApp::with_prefs(again);
        assert_eq!(app.command_checked("view.rail_labels"), Some(false));
        assert!(!app.prefs().rail_labels, "it is what the app saves, too");
        assert!(chrome::rail_width(true) > chrome::rail_width(false) + 100.0, "the labelled rail has room for the names");
    }

    #[test]
    fn whether_the_rail_shows_the_other_tools_is_saved() {
        assert!(!Prefs::default().rail_all, "they rest until asked for");
        let on = Prefs { rail_all: true, ..Prefs::default() };
        let again = Prefs::load(serde_json::to_string(&on).ok().as_deref());
        assert!(again.rail_all);
        assert!(XmlCraftApp::with_prefs(again).prefs().rail_all);
    }

    #[test]
    fn the_query_fields_history_is_saved_with_the_preferences() {
        let saved = Prefs { xpath_history: vec!["//a".into()], xquery_history: vec!["1 + 1".into()], ..Prefs::default() };
        let loaded = Prefs::load(Some(&serde_json::to_string(&saved).expect("writes")));
        let app = XmlCraftApp::with_prefs(loaded);
        let again = app.prefs();
        assert_eq!((again.xpath_history, again.xquery_history), (vec!["//a".to_owned()], vec!["1 + 1".to_owned()]));
        assert!(Prefs::load(Some(r#"{"rail_labels": false}"#)).xpath_history.is_empty(), "a file from before has none");
    }

    #[test]
    fn whitespace_marks_and_guides_are_off_until_turned_on_and_then_saved() {
        assert!(!Prefs::default().show_whitespace && !Prefs::default().indent_guides);
        let old = Prefs::load(Some(r#"{"soft_wrap": true}"#));
        assert!(old.soft_wrap && !old.show_whitespace && !old.indent_guides, "a file from before the switches");
        let on = Prefs { show_whitespace: true, indent_guides: true, ..Prefs::default() };
        let again = Prefs::load(serde_json::to_string(&on).ok().as_deref());
        assert!(again.show_whitespace && again.indent_guides);
        let mut app = XmlCraftApp::with_prefs(again);
        for id in ["view.show_whitespace", "view.indent_guides"] {
            assert_eq!(app.command_checked(id), Some(true), "{id}");
        }
        assert!(app.prefs().show_whitespace && app.prefs().indent_guides, "it is what the app saves, too");
        app.show_whitespace = false;
        assert_eq!(app.command_checked("view.show_whitespace"), Some(false));
        assert!(!app.prefs().show_whitespace && app.prefs().indent_guides);
    }

    #[test]
    fn soft_wrap_is_off_unless_the_person_turned_it_on_and_that_is_saved() {
        assert!(!Prefs::default().soft_wrap);
        assert!(!Prefs::load(Some(r#"{"rail_labels": false}"#)).soft_wrap, "a file from before the switch keeps lines as they were");
        assert!(!Prefs::load(Some("not json")).soft_wrap);
        let on = Prefs { soft_wrap: true, ..Prefs::default() };
        let again = Prefs::load(serde_json::to_string(&on).ok().as_deref());
        assert!(again.soft_wrap);
        let mut app = XmlCraftApp::with_prefs(again);
        assert_eq!(app.command_checked("view.soft_wrap"), Some(true));
        assert!(app.prefs().soft_wrap, "it is what the app saves, too");
        app.soft_wrap = false;
        assert_eq!(app.command_checked("view.soft_wrap"), Some(false));
        assert!(!app.prefs().soft_wrap);
    }

    #[test]
    fn installed_fonts_for_other_scripts_are_on_unless_the_person_turned_them_off_and_that_is_saved() {
        assert!(Prefs::default().system_fonts);
        assert!(Prefs::load(Some(r#"{"rail_labels": false}"#)).system_fonts, "a file from before the switch keeps them on");
        let off = Prefs { system_fonts: false, ..Prefs::default() };
        let again = Prefs::load(serde_json::to_string(&off).ok().as_deref());
        assert!(!again.system_fonts);
        let mut app = XmlCraftApp::with_prefs(again);
        assert!(!app.system_fonts() && !app.prefs().system_fonts);
        app.set_system_fonts(true);
        assert!(app.prefs().system_fonts, "what the app saves follows the switch");
    }
}
