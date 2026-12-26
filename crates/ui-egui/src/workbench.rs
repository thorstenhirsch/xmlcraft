//! The Workbench: the document's editor in the middle and the tool windows around it, hosted by the craft-ui docking engine
//! ([`craft_ui::docking`]). A *tool window* is any panel that is not the editor. Tool windows dock in a column on the left or the
//! right edge (stacked one above the other there) or in tab groups below the editor; they never float, and nothing goes above the
//! editor or into it ([`Workbench::apply`] refuses it).
//!
//! Everything is keyed by [`Panel`] with one table, [`Panel::spec`] (key, title, icon, rail zone, default place and visibility, the
//! command that toggles it): a new tool window is a new variant and a row there; the default layout, the rail and the saved names come
//! from it. The arrangement is a [`Workspace`], saved with the preferences ([`Workbench::load`] drops panels it does not know, repairs
//! or replaces what it reads, and migrates the pane switches of 0.2.1).

use craft_ui::docking::{
    Action, Column, DockArea, DockContent, DockError, DockHeights, DockStyle, Group, Layout, MAX_DEPTH, Node, PanelLimits, Permissions, Side, Sides,
    Workspace,
};
use craft_ui::layout::{SplitAxis, SplitSize};
use egui::{Align, Color32, vec2};
use serde::{Deserialize, Serialize};
use xmlcraft_engine::doc_kind::DocKind;

use crate::bar_actions::BarKind;

use crate::i18n::tl;
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, editor_view, icons};

/// Width of the side column in the default layout.
pub const COLUMN_WIDTH: f32 = 264.0;
/// Height of the bottom frame in the default layout: the Problems list with its filters. The editor has the rest.
pub const BOTTOM_HEIGHT: f32 = 220.0;
/// While the bottom frame holds a tool with a form or a table (Search, Compare, Schema, XBRL), a height nobody has chosen is this.
pub const TALL_BOTTOM_HEIGHT: f32 = 360.0;
/// In a window too short for that and an editor this high, the bottom frame gives way (until someone resizes it), down to
/// [`BOTTOM_SHARE`] of the height.
const EDITOR_KEEPS: f32 = 420.0;
const BOTTOM_SHARE: f32 = 0.4;
/// Width of the right column in the default layout: the tool windows put forms in it.
pub const RIGHT_COLUMN_WIDTH: f32 = 340.0;
/// The egui id of the dock area.
const AREA: &str = "xmlcraft-workbench";
/// Height of a group's tab strip, and width of the group header at its end (the Close button).
const STRIP: f32 = 26.0;

/// What the Workbench hosts: the editor, and the tool windows around it. Saved in the preferences by [`PanelSpec::key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Panel {
    /// The document header and the editor, grid or home view; always shown, never moved.
    Editor,
    Outline,
    EntryHelpers,
    Problems,
    /// The folder worked with as a whole: its files, the problems of its check, Find in Schemas.
    Project,
    /// Find in Files.
    Search,
    /// XPath and XSLT.
    Query,
    /// Compare and merge documents.
    Compare,
    /// Convert between formats.
    Transform,
    /// HTTP requests made from an OpenAPI description.
    Http,
    /// SOAP requests made from a WSDL, and the SOAP debugger.
    Soap,
    /// Electronic invoices: what one says, its validation by the rules of its standard, and the hybrid PDF made from it.
    EInvoice,
    /// The document as a browser shows it: an HTML page, the HTML an XSLT stylesheet makes of an XML document, an SVG image, or the
    /// tree of other XML (`tools/preview.rs`).
    Preview,
    /// XBRL instances and Inline XBRL: the facts, contexts and units, and the findings of the instance, its taxonomy and its dimensions.
    Xbrl,
    /// The content-model diagram of the schema of the document (`tools/schema.rs`).
    Schema,
    /// What the schema says about what the caret is on (`tools/info.rs`).
    Info,
}

/// Which part of the rail a tool window belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The editor itself (not a tool window).
    Editor,
    /// About the document being shown: nothing to show on the home view.
    Document,
    /// About the files and the work around the documents: useful without a document too.
    Workspace,
}

/// Where a tool window goes in a fresh layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultPlace {
    Center,
    Left,
    /// A tab of the first group of the left column.
    LeftTab,
    Right,
    Bottom,
}

/// One row of the panel table: everything the Workbench, the rail, the menus and the saved layout know about a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelSpec {
    /// The stable name: saved in the preferences, and what `ui.state` reports.
    pub key: &'static str,
    pub title: &'static str,
    /// The Lucide icon (the rail and the tab).
    pub icon: &'static str,
    pub zone: Zone,
    pub default_place: DefaultPlace,
    pub default_visible: bool,
    /// The command that toggles the panel (none for the editor).
    pub command: Option<&'static str>,
}

/// Where a panel is now, as `ui.state` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    Floating,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Center => "center",
            Self::Floating => "floating",
        }
    }
}

impl Panel {
    /// A tool of the bottom frame that has a form or a table, which the low frame of the Problems list is too small for.
    fn needs_height(self) -> bool {
        self != Panel::Problems && self.spec().default_place == DefaultPlace::Bottom
    }

    /// A tool for one kind of document (a web service, an invoice, a page, XBRL): the rail leaves it out while it has nothing to say.
    pub(crate) fn specialised(self) -> bool {
        matches!(self, Self::Http | Self::Soap | Self::EInvoice | Self::Preview | Self::Xbrl)
    }

    /// Every panel, in the order the rail, the default layout and `ui.state` list them.
    pub const ALL: [Panel; 16] = [
        Panel::Editor,
        Panel::Outline,
        Panel::EntryHelpers,
        Panel::Problems,
        Panel::Project,
        Panel::Search,
        Panel::Query,
        Panel::Compare,
        Panel::Transform,
        Panel::Http,
        Panel::Soap,
        Panel::EInvoice,
        Panel::Preview,
        Panel::Xbrl,
        Panel::Schema,
        Panel::Info,
    ];

    /// The panel table: the one place a panel is described.
    pub fn spec(self) -> PanelSpec {
        let tool = |key, title, icon, zone, default_place, default_visible, command| PanelSpec {
            key,
            title,
            icon,
            zone,
            default_place,
            default_visible,
            command: Some(command),
        };
        match self {
            Self::Editor => PanelSpec {
                key: "editor",
                title: tl!("Editor"),
                icon: "file-code",
                zone: Zone::Editor,
                default_place: DefaultPlace::Center,
                default_visible: true,
                command: None,
            },
            Self::Outline => tool("outline", tl!("Outline"), "list-tree", Zone::Document, DefaultPlace::Left, true, "view.outline"),
            Self::EntryHelpers => {
                tool("entry_helpers", tl!("Entry Helpers"), "braces", Zone::Document, DefaultPlace::Left, true, "view.entry_helpers")
            }
            Self::Problems => tool("problems", tl!("Problems"), "triangle-alert", Zone::Document, DefaultPlace::Bottom, true, "view.messages"),
            Self::Project => tool("project", tl!("Project"), "folder", Zone::Workspace, DefaultPlace::LeftTab, false, "view.project"),
            Self::Search => tool("search", tl!("Search"), "file-search", Zone::Workspace, DefaultPlace::Bottom, false, "view.search"),
            Self::Query => tool("query", tl!("Query"), "square-terminal", Zone::Workspace, DefaultPlace::Right, false, "view.tool.query"),
            Self::Compare => tool("compare", tl!("Compare"), "git-compare", Zone::Workspace, DefaultPlace::Bottom, false, "view.tool.compare"),
            Self::Transform => {
                tool("transform", tl!("Transform"), "arrow-left-right", Zone::Workspace, DefaultPlace::Right, false, "view.tool.transform")
            }
            Self::Http => tool("http", tl!("HTTP & OpenAPI"), "send", Zone::Workspace, DefaultPlace::Right, false, "view.tool.http"),
            Self::Soap => tool("soap", tl!("SOAP"), "cloud", Zone::Workspace, DefaultPlace::Right, false, "view.tool.soap"),
            Self::EInvoice => tool("einvoice", tl!("E-Rechnung"), "receipt-text", Zone::Workspace, DefaultPlace::Right, false, "view.tool.einvoice"),
            Self::Preview => tool("preview", tl!("Preview"), "globe", Zone::Workspace, DefaultPlace::Right, false, "view.tool.preview"),
            // (A wide table: below the editor.)
            Self::Xbrl => tool("xbrl", tl!("XBRL"), "rows-3", Zone::Workspace, DefaultPlace::Bottom, false, "view.tool.xbrl"),
            // (A diagram wants width: below the editor.)
            Self::Schema => tool("schema", tl!("Schema"), "book-open", Zone::Workspace, DefaultPlace::Bottom, false, "view.tool.schema"),
            Self::Info => tool("info", tl!("Info"), "info", Zone::Workspace, DefaultPlace::Right, false, "view.tool.info"),
        }
    }

    /// The tool windows (every panel but the editor), in table order.
    pub fn tools() -> impl Iterator<Item = Panel> {
        Self::ALL.into_iter().filter(|p| p.spec().zone != Zone::Editor)
    }

    pub fn title(self) -> &'static str {
        self.spec().title
    }

    pub fn icon(self) -> &'static str {
        self.spec().icon
    }

    /// The name `ui.state` uses, and the saved one.
    pub fn key(self) -> &'static str {
        self.spec().key
    }

    /// The tool window that the command `id` toggles.
    pub fn of_command(id: &str) -> Option<Panel> {
        Self::tools().find(|p| p.spec().command == Some(id))
    }

    /// The panel saved under `name`: its key, or the variant name the M11.1 builds saved.
    pub fn from_name(name: &str) -> Option<Panel> {
        Self::ALL.into_iter().find(|p| p.key() == name || format!("{p:?}") == name)
    }

    /// Whether the panel has something to say about a document of this kind (`None`: the home view). A tool that is not relevant is
    /// still shown when asked; the rail dims it.
    pub fn relevant(self, kind: Option<DocKind>) -> bool {
        self.relevant_in(kind, None, false)
    }

    /// [`Self::relevant`] with what the command bar knows about the document ([`BarKind`]: a WSDL, an OpenAPI description), and whether
    /// the SOAP debugger's proxy is listening (the SOAP panel has something to say then, whatever the document).
    pub(crate) fn relevant_in(self, kind: Option<DocKind>, bar: Option<BarKind>, proxy_running: bool) -> bool {
        match (self.spec().zone, kind) {
            (Zone::Document, None) => false,
            _ if self == Panel::EntryHelpers => matches!(kind, Some(DocKind::Xml | DocKind::Xsd | DocKind::Dtd | DocKind::Html)),
            // XPath and XSLT work on XML documents (a schema is one).
            _ if self == Panel::Query => matches!(kind, Some(DocKind::Xml | DocKind::Xsd)),
            _ if matches!(self, Panel::Compare | Panel::Transform) => kind.is_some(),
            _ if self == Panel::Http => bar == Some(BarKind::OpenApi),
            _ if self == Panel::Soap => bar == Some(BarKind::Wsdl) || proxy_running,
            // An invoice, or the XML of a PDF (a hybrid invoice).
            _ if self == Panel::EInvoice => bar == Some(BarKind::Invoice),
            // A page, an XML document that names a stylesheet, an SVG image (plain XML can be shown too, as a tree), Inline XBRL.
            _ if self == Panel::Preview => {
                matches!(bar, Some(BarKind::Html | BarKind::Rendered)) || (kind == Some(DocKind::Html) && bar == Some(BarKind::Xbrl))
            }
            // An XBRL 2.1 instance or an Inline XBRL document.
            _ if self == Panel::Xbrl => bar == Some(BarKind::Xbrl),
            // A schema, or an XML document that may name one.
            _ if matches!(self, Panel::Schema | Panel::Info) => matches!(kind, Some(DocKind::Xml | DocKind::Xsd)),
            _ => true,
        }
    }

    /// What may happen to the panel: the editor stays where it is and takes no tabs (panels may open beside it); tool panels move and
    /// close but never float.
    pub fn permissions(self) -> Permissions {
        match self {
            Self::Editor => Permissions { accepts_splits: true, ..Permissions::PROTECTED },
            _ => Permissions { floatable: false, ..Permissions::default() },
        }
    }

    fn limits(self) -> PanelLimits {
        match self {
            Self::Editor => PanelLimits { min: vec2(320.0, 160.0), ..PanelLimits::default() },
            _ => PanelLimits { min: vec2(200.0, 60.0), ..PanelLimits::default() },
        }
    }
}

impl Serialize for Panel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

impl<'de> Deserialize<'de> for Panel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Panel::from_name(&name).ok_or_else(|| serde::de::Error::custom(format!("unknown panel {name:?}")))
    }
}

/// The arrangement of the panels, and the commands that change it.
#[derive(Clone, Debug, PartialEq)]
pub struct Workbench {
    workspace: Workspace<Panel>,
    /// Tool windows that have news while they are hidden (a search that finished): the rail marks them until they are shown.
    attention: Vec<Panel>,
    /// The panels whose tab was underlined at the last frame (the shown tab of a group of several), for tests.
    underlined: Vec<Panel>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self { workspace: default_workspace(), attention: Vec::new(), underlined: Vec::new() }
    }
}

/// The default arrangement, from the panel table: a column on the left with the `Left` panels stacked one above the other, the
/// `Right` panels as the tabs of one group in a column on the right, the editor, and the `Bottom` panels as tabs of one group below it. Panels the table does not
/// show by default are in it too (where they come back); [`default_workspace`] hides them.
pub fn default_layout() -> Layout<Panel> {
    let at = |place: DefaultPlace| Panel::tools().filter(move |p| p.spec().default_place == place).collect::<Vec<_>>();
    // The left column stacks its panels, one group each (the `LeftTab` panels are tabs of the first); the right column's panels are
    // the tabs of one group.
    let dock = |side: Side, panels: Vec<Panel>| {
        let groups = if side == Side::End {
            vec![Group::new(panels, 0)]
        } else {
            let tabbed = at(DefaultPlace::LeftTab);
            panels
                .into_iter()
                .enumerate()
                .map(|(n, p)| {
                    if n > 0 || tabbed.is_empty() {
                        return Group::new(vec![p], 0);
                    }
                    // The tabs come first; the panel the group is shown for is the active one.
                    let mut together = tabbed.clone();
                    together.push(p);
                    let shown = together.len() - 1;
                    Group::new(together, shown)
                })
                .collect()
        };
        Node::Dock { side, columns: vec![Column::new(groups, if side == Side::End { RIGHT_COLUMN_WIDTH } else { COLUMN_WIDTH })] }
    };
    let editor = Node::Tabs { panels: vec![Panel::Editor], active: 0 };
    let bottom = at(DefaultPlace::Bottom);
    let mut root = if bottom.is_empty() {
        editor
    } else {
        let tabs = Node::Tabs { panels: bottom, active: 0 };
        Node::Split { axis: SplitAxis::Vertical, size: SplitSize::FixedSecond(BOTTOM_HEIGHT), first: Box::new(editor), second: Box::new(tabs) }
    };
    let right = at(DefaultPlace::Right);
    if !right.is_empty() {
        root = Node::Split {
            axis: SplitAxis::Horizontal,
            size: SplitSize::FixedSecond(RIGHT_COLUMN_WIDTH),
            first: Box::new(root),
            second: Box::new(dock(Side::End, right)),
        };
    }
    let left = at(DefaultPlace::Left);
    if !left.is_empty() {
        root = Node::Split {
            axis: SplitAxis::Horizontal,
            size: SplitSize::FixedFirst(COLUMN_WIDTH),
            first: Box::new(dock(Side::Start, left)),
            second: Box::new(root),
        };
    }
    Layout { root: Some(root), floating: Vec::new() }
}

fn default_workspace() -> Workspace<Panel> {
    let mut workspace = Workspace::new(default_layout());
    hide_the_hidden_by_default(&mut workspace);
    workspace
}

/// Hide the panels the table does not show by default (in reverse table order, so that they come back as one group).
fn hide_the_hidden_by_default(workspace: &mut Workspace<Panel>) {
    for panel in Panel::ALL.into_iter().rev() {
        if !panel.spec().default_visible
            && let Err(e) = workspace.set_visible(panel, false, None, |p| p.permissions())
        {
            log::warn!("the default layout cannot hide {panel:?}: {e}");
        }
    }
}

/// Whether a workspace keeps the Workbench's rules: nothing floats and nothing is above the editor (the engine's permissions keep
/// tabs out of the editor and the editor where it is).
fn check(workspace: &Workspace<Panel>) -> Result<(), DockError> {
    if !workspace.layout.floating.is_empty() {
        return Err(DockError::NotAllowed);
    }
    let mut found = Vec::new();
    if let Some(root) = &workspace.layout.root {
        walk(root, None, 0, &mut found);
    }
    if found.iter().any(|(_, place)| matches!(place, Place::Top | Place::Floating)) {
        return Err(DockError::NotAllowed);
    }
    Ok(())
}

/// A saved workspace with the panels this build does not know dropped (their places, and where they would come back), the rest as
/// saved. Panel names are read as text first, so one unknown name costs that panel only, not the layout.
fn read_workspace(saved: &serde_json::Value) -> Result<Workspace<Panel>, String> {
    let named = Workspace::<String>::deserialize(saved).map_err(|e| e.to_string())?;
    named.validate().map_err(|e| e.to_string())?;
    let mut named = named;
    let known = |name: &String| Panel::from_name(name).is_some();
    let permissions = |name: &String| Panel::from_name(name).map_or_else(Permissions::default, Panel::permissions);
    // Unknown panels go to `hidden` (with nothing to add from an empty default), and are dropped from there below.
    named.reconcile(known, permissions, &Workspace::new(Layout::default()));
    let mut value = serde_json::to_value(&named).map_err(|e| e.to_string())?;
    if let Some(hidden) = value.get_mut("hidden").and_then(serde_json::Value::as_array_mut) {
        // A hidden panel this build does not know, or one that would come back beside one, is forgotten.
        hidden.retain(|entry| <(Panel, craft_ui::docking::Location<Panel>)>::deserialize(entry).is_ok());
    }
    Workspace::<Panel>::deserialize(&value).map_err(|e| e.to_string())
}

/// The pane switches and sizes of 0.2.1 (`left_open`, `right`, `bottom_open`, `side_panels`), read one by one from saved preferences
/// that have no workspace yet: a value of the wrong kind says nothing.
#[derive(Debug, Default)]
struct Legacy {
    left_open: Option<bool>,
    right_open: Option<bool>,
    bottom_open: Option<bool>,
    outline_width: Option<f32>,
    messages_height: Option<f32>,
}

impl Legacy {
    fn read(prefs: &serde_json::Value) -> Self {
        let size = |key: &str| prefs.get("side_panels").and_then(|s| s.get(key)).and_then(serde_json::Value::as_f64).map(|v| v as f32);
        Self {
            left_open: prefs.get("left_open").and_then(serde_json::Value::as_bool),
            // `null` (closed) or `"EntryHelpers"`.
            right_open: prefs.get("right").map(|v| !v.is_null()),
            bottom_open: prefs.get("bottom_open").and_then(serde_json::Value::as_bool),
            outline_width: size("outline_width"),
            messages_height: size("messages_height"),
        }
    }
}

/// A saved size within reach of the panes of 0.2.1, else `None`.
fn legacy_size(value: Option<f32>, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    value.filter(|v| v.is_finite()).map(|v| v.clamp(*range.start(), *range.end()))
}

impl Workbench {
    /// The workbench saved in `prefs` (the whole preferences object): a saved workspace that reads and validates, without the panels
    /// this build does not know and fitted to the ones it has; else, when there is none, the default layout with the pane switches and
    /// sizes of 0.2.1 applied; else the default. Never fails: anything wrong gives the default layout (and a line in the log).
    pub fn load(prefs: &serde_json::Value) -> Self {
        let default = default_workspace();
        if let Some(saved) = prefs.get("workspace") {
            let mut workspace = match read_workspace(saved) {
                Ok(workspace) => workspace,
                Err(e) => {
                    log::warn!("the saved panel layout is unreadable, using the default: {e}");
                    return Self::default();
                }
            };
            if let Err(e) = workspace.validate() {
                log::warn!("the saved panel layout is damaged, using the default: {e}");
                return Self::default();
            }
            workspace.reconcile(|_| true, |p| p.permissions(), &default);
            if workspace.validate().is_err() || check(&workspace).is_err() || !workspace.layout.contains(&Panel::Editor) {
                log::warn!("the saved panel layout breaks the Workbench's rules, using the default");
                return Self::default();
            }
            if let Some(root) = workspace.layout.root.as_mut() {
                size_bottom(root, 0);
            }
            return Self { workspace, attention: Vec::new(), underlined: Vec::new() };
        }
        Self::migrated(&Legacy::read(prefs))
    }

    fn migrated(legacy: &Legacy) -> Self {
        let mut bench = Self::default();
        // The default layout's paths: the root split (dock | the rest), and in its second child the editor over the bottom frame.
        let mut sizes = Vec::new();
        if let Some(width) = legacy_size(legacy.outline_width, 240.0..=520.0) {
            sizes.push(Action::ResizeSplit { path: Vec::new(), size: SplitSize::FixedFirst(width) });
            sizes.push(Action::ResizeColumn { panel: Panel::Outline, width });
        }
        if let Some(height) = legacy_size(legacy.messages_height, 120.0..=600.0) {
            sizes.push(Action::ResizeSplit { path: vec![true], size: SplitSize::FixedSecond(height) });
        }
        if let Err(e) = bench.apply(sizes) {
            log::warn!("could not keep the pane sizes of the saved preferences: {e}");
        }
        let shown = [(Panel::Outline, legacy.left_open), (Panel::EntryHelpers, legacy.right_open), (Panel::Problems, legacy.bottom_open)];
        for (panel, visible) in shown {
            if let Some(visible) = visible
                && let Err(e) = bench.set_visible(panel, visible)
            {
                log::warn!("could not restore {panel:?}: {e}");
            }
        }
        bench
    }

    /// A workspace from the preferences ([`Workbench::load`] has read and repaired it); one that does not validate gives the default.
    pub fn from_workspace(workspace: Workspace<Panel>) -> Self {
        if workspace.validate().is_ok() && check(&workspace).is_ok() && workspace.layout.contains(&Panel::Editor) {
            Self { workspace, attention: Vec::new(), underlined: Vec::new() }
        } else {
            Self::default()
        }
    }

    /// What is saved.
    pub fn workspace(&self) -> &Workspace<Panel> {
        &self.workspace
    }

    pub fn is_visible(&self, panel: Panel) -> bool {
        self.workspace.layout.contains(&panel)
    }

    /// Change the workspace on a copy, and keep the copy only when the change worked and keeps the Workbench's rules ([`check`]).
    fn change<T>(&mut self, change: impl FnOnce(&mut Workspace<Panel>) -> Result<T, DockError>) -> Result<T, DockError> {
        let mut proposed = self.workspace.clone();
        let out = change(&mut proposed)?;
        if let Some(root) = proposed.layout.root.as_mut() {
            size_bottom(root, 0);
        }
        check(&proposed)?;
        self.workspace = proposed;
        self.attention.retain(|p| !self.workspace.layout.contains(p));
        Ok(out)
    }

    /// Show a panel where it was last (or where the default layout has it), or hide it. The editor cannot be hidden.
    pub fn set_visible(&mut self, panel: Panel, visible: bool) -> Result<(), DockError> {
        if self.is_visible(panel) == visible {
            return Ok(());
        }
        self.change(|w| w.set_visible(panel, visible, None, |p| p.permissions()))
    }

    /// Show a panel and make it the shown tab of its group.
    pub fn reveal(&mut self, panel: Panel) -> Result<(), DockError> {
        self.change(|w| w.set_visible(panel, true, None, |p| p.permissions()))
    }

    /// Back to the default arrangement (View ▸ Reset Layout); the panels the default does not show are hidden, where they come back.
    pub fn reset(&mut self) {
        let mut workspace = self.workspace.clone();
        workspace.reset(&default_layout());
        hide_the_hidden_by_default(&mut workspace);
        self.workspace = if workspace.validate().is_ok() && check(&workspace).is_ok() { workspace } else { default_workspace() };
        self.attention.clear();
    }

    /// Whether a hidden tool window has news ([`Self::set_attention`]).
    pub fn attention(&self, panel: Panel) -> bool {
        self.attention.contains(&panel) && !self.is_visible(panel)
    }

    /// Apply the actions of a gesture or a command, all or none, with the panels' permissions. Refused: anything that floats a panel or
    /// puts one above the editor.
    pub fn apply(&mut self, actions: Vec<Action<Panel>>) -> Result<Vec<Panel>, DockError> {
        if actions.is_empty() {
            return Ok(Vec::new());
        }
        self.change(|w| w.apply_all(actions, |p| p.permissions()))
    }

    /// Mark a hidden tool window: it has news. A shown one needs no mark.
    pub fn set_attention(&mut self, panel: Panel) {
        if !self.is_visible(panel) && !self.attention.contains(&panel) {
            self.attention.push(panel);
        }
    }

    /// The arrangement drawn on the home view: the same, without the document's tool windows (there is no document).
    fn home_layout(&self) -> Layout<Panel> {
        let mut workspace = self.workspace.clone();
        for panel in Panel::tools().filter(|p| p.spec().zone == Zone::Document) {
            if workspace.set_visible(panel, false, None, |p| p.permissions()).is_err() {
                return Layout { root: Some(Node::Tabs { panels: vec![Panel::Editor], active: 0 }), floating: Vec::new() };
            }
        }
        workspace.layout
    }

    /// Where each shown panel is, in [`Panel::ALL`] order.
    pub fn places(&self) -> Vec<(Panel, Place)> {
        let mut found = Vec::new();
        if let Some(root) = &self.workspace.layout.root {
            walk(root, None, 0, &mut found);
        }
        for window in &self.workspace.layout.floating {
            found.extend(window.panels().map(|p| (*p, Place::Floating)));
        }
        Panel::ALL.iter().filter_map(|panel| found.iter().find(|(p, _)| p == panel).copied()).collect()
    }

    /// The panels whose tab carries the accent line now: the shown tab of each group of several.
    pub fn underlined(&self) -> &[Panel] {
        &self.underlined
    }

    pub fn place(&self, panel: Panel) -> Option<Place> {
        self.places().into_iter().find(|(p, _)| *p == panel).map(|(_, place)| place)
    }
}

/// The bottom frame is low for the Problems list and tall for a tool that needs room: a height nobody has chosen follows what the
/// frame holds.
fn size_bottom(node: &mut Node<Panel>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Node::Split { axis, size, first, second, .. } = node {
        if *axis == SplitAxis::Vertical && holds_editor(first, 0) {
            let (from, to) = if holds_tall(second, 0) { (BOTTOM_HEIGHT, TALL_BOTTOM_HEIGHT) } else { (TALL_BOTTOM_HEIGHT, BOTTOM_HEIGHT) };
            if *size == SplitSize::FixedSecond(from) {
                *size = SplitSize::FixedSecond(to);
            }
        }
        size_bottom(first, depth + 1);
        size_bottom(second, depth + 1);
    }
}

/// Whether a tool that needs height is in `node`.
fn holds_tall(node: &Node<Panel>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match node {
        Node::Tabs { panels, .. } => panels.iter().any(|p| p.needs_height()),
        Node::Stack { entries } => entries.iter().any(|e| e.panel.needs_height()),
        Node::Split { first, second, .. } => holds_tall(first, depth + 1) || holds_tall(second, depth + 1),
        _ => false,
    }
}

/// The bottom frame's default height is for a tall window: in a short one (`height` is what there is) the editor comes first
/// ([`EDITOR_KEEPS`]). A height someone has chosen is left as it is.
fn fit_bottom(node: &mut Node<Panel>, height: f32, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Node::Split { axis, size, first, second, .. } = node {
        if *axis == SplitAxis::Vertical
            && let SplitSize::FixedSecond(wanted) = *size
            && (wanted == BOTTOM_HEIGHT || wanted == TALL_BOTTOM_HEIGHT)
            && holds_editor(first, 0)
        {
            *size = SplitSize::FixedSecond((height - EDITOR_KEEPS).max(height * BOTTOM_SHARE).clamp(120.0, wanted));
        }
        fit_bottom(first, height, depth + 1);
        fit_bottom(second, height, depth + 1);
    }
}

/// Whether the editor is in `node`.
fn holds_editor(node: &Node<Panel>, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match node {
        Node::Tabs { panels, .. } => panels.contains(&Panel::Editor),
        Node::Split { first, second, .. } => holds_editor(first, depth + 1) || holds_editor(second, depth + 1),
        _ => false,
    }
}

/// Collect where the panels of `node` are: a dock's by its side, a frame's by where it is from the editor (`around`, the side of the
/// nearest split that has the editor on its other side).
fn walk(node: &Node<Panel>, around: Option<Place>, depth: usize, out: &mut Vec<(Panel, Place)>) {
    if depth > MAX_DEPTH {
        return;
    }
    let frame_place = |panel: &Panel| if *panel == Panel::Editor { Place::Center } else { around.unwrap_or(Place::Center) };
    match node {
        Node::Dock { side, columns } => {
            let place = if *side == Side::Start { Place::Left } else { Place::Right };
            for column in columns {
                for group in &column.groups {
                    out.extend(group.panels.iter().map(|p| (*p, place)));
                }
            }
        }
        Node::Tabs { panels, .. } => out.extend(panels.iter().map(|p| (*p, frame_place(p)))),
        Node::Stack { entries } => out.extend(entries.iter().map(|e| (e.panel, frame_place(&e.panel)))),
        Node::Split { axis, first, second, .. } => {
            let (before, after) = match axis {
                SplitAxis::Horizontal => (Place::Left, Place::Right),
                SplitAxis::Vertical => (Place::Top, Place::Bottom),
            };
            match (holds_editor(first, depth + 1), holds_editor(second, depth + 1)) {
                (true, false) => {
                    walk(first, around, depth + 1, out);
                    walk(second, Some(after), depth + 1, out);
                }
                (false, true) => {
                    walk(first, Some(before), depth + 1, out);
                    walk(second, around, depth + 1, out);
                }
                _ => {
                    walk(first, around, depth + 1, out);
                    walk(second, around, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

/// The docking chrome in XmlCraft's colours: compact strips, no floating, and drops only at the sides and below the editor.
fn style(ui: &egui::Ui) -> DockStyle {
    let t = Tokens::get(ui.ctx());
    let mut style = DockStyle::from_ui(ui);
    style.tab_height = STRIP;
    style.background = t.panel;
    style.tab_background = t.chrome;
    style.active_background = t.panel;
    style.text = t.text;
    // (A tab's own look, its weight and its colour on hover, comes from `Content::label`; the active tab's underline from `show`.)
    style.inactive_text = t.text_muted;
    style.border = egui::Stroke::new(1.0, t.divider);
    style.accent = t.accent;
    style.font = theme::semibold(12.0);
    style.min_tab_width = style.font.size * 2.5 + 24.0;
    style.gap = 0.0;
    // The bar above a dock column (it drags the column and collapses it to icons) is hidden: a column moves by its groups' tabs, and
    // the rail shows and hides the panels.
    style.column_bar_height = 0.0;
    // Nothing floats: a drop on no target does nothing, and the outer edge takes drops only below (above the editor is not a place).
    style.float_on_empty_drop = false;
    style.title_bar_docks = false;
    style.close_button = false;
    style.drop_edges = Sides { left: false, right: false, top: false, bottom: true };
    labels(&mut style);
    style
}

/// The docking engine's words, in the interface language.
fn labels(style: &mut DockStyle) {
    let words: [(&mut String, &str); 24] = [
        (&mut style.float_label, tl!("Float Panel")),
        (&mut style.close_label, tl!("Close Panel")),
        (&mut style.move_panel_to_label, tl!("Move Panel to Group")),
        (&mut style.panels_label, tl!("Panels")),
        (&mut style.resize_label, tl!("Resize panels")),
        (&mut style.resize_window_label, tl!("Resize panel window")),
        (&mut style.move_group_label, tl!("Move tab group")),
        (&mut style.close_group_label, tl!("Close Tab Group")),
        (&mut style.minimize_label, tl!("Minimize")),
        (&mut style.expand_label, tl!("Expand")),
        (&mut style.float_group_label, tl!("Float Tab Group")),
        (&mut style.move_group_to_label, tl!("Move Group To")),
        (&mut style.auto_collapse_label, tl!("Auto-Collapse Iconic Panels")),
        (&mut style.move_column_label, tl!("Move panel column")),
        (&mut style.collapse_to_icons_label, tl!("Collapse to Icons")),
        (&mut style.expand_panels_label, tl!("Expand Panels")),
        (&mut style.collapse_column_label, tl!("Collapse column to icons")),
        (&mut style.expand_column_label, tl!("Expand column")),
        (&mut style.move_window_label, tl!("Move panel window")),
        (&mut style.close_window_label, tl!("Close panel window")),
        (&mut style.close_others_label, tl!("Close Other Panels in Group")),
        (&mut style.maximize_label, tl!("Maximize Frame")),
        (&mut style.restore_frame_label, tl!("Restore Frame Size")),
        (&mut style.float_hint_label, tl!("Hold {key} to undock")),
    ];
    for (field, word) in words {
        *field = word.to_owned();
    }
}

/// Draws the workbench into the rest of the window (after the bars and the rail). On the home view the document's tool windows are
/// left out and the arrangement cannot be changed (it is the documents' arrangement); the others can still be closed.
pub fn show(app: &mut XmlCraftApp, ui: &mut egui::Ui) {
    let home = app.session.active().is_none();
    // (What is drawn, not what is kept: a taller window gets the default height back.)
    let mut layout = if home { app.workbench.home_layout() } else { app.workbench.workspace.layout.clone() };
    if let Some(root) = layout.root.as_mut() {
        fit_bottom(root, ui.available_height(), 0);
    }
    let style = style(ui);
    let groups = groups_of(&layout);
    let mut content = Content { app, close: Vec::new(), groups: &groups, active_text: style.text };
    let output = DockArea::new(egui::Id::unique(AREA)).show_content(ui, &layout, &style, &mut content);
    let Content { app, close, .. } = content;
    app.workbench.underlined = underline_active_tabs(ui, &groups);
    if let Some(e) = output.error {
        app.status = crate::i18n::fmt(tl!("The panels cannot go there: {reason}"), &[("reason", &e.to_string())]);
    }
    if !home && let Err(e) = app.workbench.apply(output.actions) {
        app.status = crate::i18n::fmt(tl!("The panels cannot go there: {reason}"), &[("reason", &e.to_string())]);
    }
    for panel in close {
        if let Err(e) = app.workbench.set_visible(panel, false) {
            app.status = crate::i18n::fmt(tl!("{panel} cannot close: {reason}"), &[("panel", panel.title()), ("reason", &e.to_string())]);
        }
    }
}

impl XmlCraftApp {
    /// The panels that are shown in front, the editor's among them.
    fn shown_panels(&self) -> Vec<(Vec<Panel>, usize)> {
        let home = self.session.active().is_none();
        let layout = if home { self.workbench.home_layout() } else { self.workbench.workspace.layout.clone() };
        groups_of(&layout).into_iter().map(|g| (g.panels, g.active)).collect()
    }

    /// The panel that has the keyboard.
    pub fn focused_pane(&self) -> Option<Panel> {
        let ctx = self.ctx.as_ref()?;
        // The tool windows first: what is kept of the editor is only brought up to date while its text is drawn, not its grid.
        let shown = self.shown_panels().into_iter().filter_map(|(panels, active)| panels.get(active).copied());
        let tool = shown.into_iter().find(|p| *p != Panel::Editor && self.workbench.is_visible(*p) && crate::tools::has_keyboard(ctx, *p));
        // The grid reads the keys while no control has them.
        let editor = || {
            let in_grid = self.grid_shown() && ctx.memory(|m| m.focused()).is_none();
            let written_in = !self.grid_shown() && self.editor_has_focus;
            (in_grid || written_in || crate::tools::has_keyboard(ctx, Panel::Editor)).then_some(Panel::Editor)
        };
        tool.or_else(editor)
    }

    /// Give the keyboard to the panel after the one that has it, or with `back` the one before: the editor and every open tool window,
    /// in the order of the layout.
    pub(crate) fn cycle_pane(&mut self, back: bool) {
        // A question that is being asked keeps the keyboard.
        if self.dialog.is_some() {
            return;
        }
        let order: Vec<Panel> = self.shown_panels().into_iter().flat_map(|(panels, _)| panels).filter(|p| self.workbench.is_visible(*p)).collect();
        let len = order.len();
        let at = self.focused_pane().and_then(|current| order.iter().position(|p| *p == current));
        let next = match at {
            Some(at) if back => at.saturating_add(len).saturating_sub(1),
            Some(at) => at.saturating_add(1),
            None if back => len.saturating_sub(1),
            None => 0,
        };
        if let Some(panel) = next.checked_rem(len).and_then(|i| order.get(i)).copied() {
            self.focus_pane_of(panel);
        }
    }

    /// Have the rows of `panel` take the keyboard as they are next drawn, or no longer.
    fn ask_rows_for_keyboard(&mut self, panel: Panel, take: bool) {
        match panel {
            Panel::Outline => self.outline_take_keyboard(take),
            Panel::Project => self.project.take_keyboard(take),
            Panel::Problems => self.problems_take_keyboard(take),
            _ => {}
        }
    }

    /// Show `panel` in front and give it the keyboard: its chosen row where it has rows, else its first control.
    fn focus_pane_of(&mut self, panel: Panel) {
        if panel != Panel::Editor
            && let Err(e) = self.workbench.reveal(panel)
        {
            self.status = crate::i18n::fmt(tl!("{panel} cannot be shown: {reason}"), &[("panel", panel.title()), ("reason", &e.to_string())]);
            return;
        }
        self.focus_editor = panel == Panel::Editor && self.session.active().is_some();
        self.pane_wanted = (!self.focus_editor).then_some(panel);
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }
}

struct Content<'a> {
    app: &'a mut XmlCraftApp,
    /// Panels whose Close button was clicked this frame.
    close: Vec<Panel>,
    /// The tab groups of the layout being drawn, and the colour the engine gives an active tab's label (and a menu item's).
    groups: &'a [TabGroup],
    active_text: Color32,
}

/// The panels of one tab group, and which of them is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TabGroup {
    panels: Vec<Panel>,
    active: usize,
}

/// Every tab group of `layout`, docked or floating (a stacked panel is a group of its own).
fn groups_of(layout: &Layout<Panel>) -> Vec<TabGroup> {
    fn walk(node: &Node<Panel>, depth: usize, out: &mut Vec<TabGroup>) {
        if depth > MAX_DEPTH {
            return;
        }
        match node {
            Node::Tabs { panels, active } => out.push(TabGroup { panels: panels.clone(), active: *active }),
            Node::Stack { entries } => out.extend(entries.iter().map(|e| TabGroup { panels: vec![e.panel], active: 0 })),
            Node::Dock { columns, .. } => {
                for column in columns {
                    out.extend(column.groups.iter().map(|g| TabGroup { panels: g.panels.clone(), active: g.active }));
                }
            }
            Node::Split { first, second, .. } => {
                walk(first, depth + 1, out);
                walk(second, depth + 1, out);
            }
            // (A kind of node a newer engine adds has no tabs this knows of.)
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(root) = &layout.root {
        walk(root, 0, &mut out);
    }
    for window in &layout.floating {
        walk(&window.root, 0, &mut out);
    }
    out
}

/// How a tab's name is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabLook {
    /// The shown tab of a group of several: semibold, in the text colour, underlined in the accent.
    Active,
    /// The one tab of a group: semibold, in the text colour, no underline (there is nothing to tell it from).
    Single,
    /// Another tab of a group: regular, muted, in the text colour under the pointer.
    Inactive { hovered: bool },
    /// Not a tab: a panel's name in one of the engine's menus.
    Menu,
}

impl TabLook {
    /// `drawn_active`: the engine drew the label in its active colour (an active tab, or a menu item).
    fn of(groups: &[TabGroup], panel: Panel, drawn_active: bool, hovered: bool) -> Self {
        let group = groups.iter().find(|g| g.panels.contains(&panel));
        let shown = group.is_some_and(|g| g.panels.get(g.active) == Some(&panel));
        match (drawn_active, shown, group.map_or(1, |g| g.panels.len())) {
            (false, ..) => Self::Inactive { hovered },
            (true, true, 1) => Self::Single,
            (true, true, _) => Self::Active,
            (true, false, _) => Self::Menu,
        }
    }

    fn font(self, size: f32) -> egui::FontId {
        match self {
            Self::Active | Self::Single => theme::semibold(size),
            Self::Inactive { .. } | Self::Menu => theme::regular(size),
        }
    }

    fn color(self, t: &Tokens) -> Color32 {
        match self {
            Self::Inactive { hovered: false } => t.text_muted,
            Self::Active | Self::Single | Self::Inactive { hovered: true } | Self::Menu => t.text,
        }
    }
}

/// The egui id of a panel's tab. (The engine's convention, `area.with(("tab", panel))`, which its own tests and its focus keeping use;
/// it has no accessor for it.)
fn tab_id(panel: Panel) -> egui::Id {
    egui::Id::unique(AREA).with(("tab", panel))
}

/// Height of the line under the shown tab of a group of several.
const UNDERLINE: f32 = 2.0;

/// The accent line under the shown tab of each group that has several (the engine has no style for it, so it is drawn over its strip).
/// Returns the panels it underlined.
fn underline_active_tabs(ui: &egui::Ui, groups: &[TabGroup]) -> Vec<Panel> {
    let t = Tokens::get(ui.ctx());
    let mut underlined = Vec::new();
    for group in groups.iter().filter(|g| g.panels.len() > 1) {
        let Some(panel) = group.panels.get(group.active) else { continue };
        let Some(tab) = ui.ctx().read_response(tab_id(*panel)) else { continue };
        let rect = tab.rect;
        if !rect.is_positive() || !rect.is_finite() {
            continue;
        }
        let line = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - UNDERLINE), rect.right_bottom());
        ui.painter().with_clip_rect(ui.clip_rect()).rect_filled(line, 0.0, t.accent);
        underlined.push(*panel);
    }
    underlined
}

impl Content<'_> {
    fn panel_body(&mut self, ui: &mut egui::Ui, panel: &Panel) {
        match panel {
            Panel::Editor => editor_body(ui, self.app),
            // A tool window draws its own frame (`kit::tool_body`).
            Panel::Project => crate::tools::project::body(ui, self.app),
            Panel::Search => crate::tools::search::body(ui, self.app),
            Panel::Query => crate::tools::query::body(ui, self.app),
            Panel::Compare => crate::tools::compare::body(ui, self.app),
            Panel::Transform => crate::tools::transform::body(ui, self.app),
            Panel::Http => crate::tools::http::body(ui, self.app),
            Panel::Soap => crate::tools::soap::body(ui, self.app),
            Panel::EInvoice => crate::tools::einvoice::body(ui, self.app),
            Panel::Preview => crate::tools::preview::body(ui, self.app),
            Panel::Xbrl => crate::tools::xbrl::body(ui, self.app),
            Panel::Schema => crate::tools::schema::body(ui, self.app),
            Panel::Info => crate::tools::info::body(ui, self.app),
            // The tab strip names the panel: the bodies start a little below it (they drew their own title above them before).
            // (The Outline's toolbar sits right under the tab strip.)
            Panel::Outline => crate::outline::body(ui, self.app),
            Panel::EntryHelpers => {
                ui.add_space(2.0);
                crate::entry_helpers::body(ui, self.app);
            }
            Panel::Problems => {
                ui.add_space(8.0);
                crate::problems::body(ui, self.app);
            }
        }
    }
}

impl DockContent<Panel> for Content<'_> {
    fn body(&mut self, ui: &mut egui::Ui, panel: &Panel) {
        // Escape in a panel gives the keyboard back to the editor (the panel stays).
        let tool = panel.spec().zone != Zone::Editor;
        // (With a completion list or a menu open, Escape closes that and nothing else.)
        let escape = tool && crate::tools::escape_pending(ui, *panel) && !self.app.query_assist.is_open() && !egui::Popup::is_any_open(ui.ctx());
        let take = self.app.pane_wanted.take_if(|wanted| wanted == panel).is_some();
        crate::tools::pane_anchor(ui, *panel, false, take);
        // A panel with rows gives one of them the keyboard as it draws them (which the first control then does not keep).
        if take {
            self.app.ask_rows_for_keyboard(*panel, true);
        }
        self.panel_body(ui, panel);
        if take {
            // (Not asked for later: a panel that drew no rows would otherwise take the keyboard when it next has some.)
            self.app.ask_rows_for_keyboard(*panel, false);
        }
        crate::tools::pane_anchor(ui, *panel, true, take);
        // (The editor's place is noted for the home view, which is drawn in it.)
        crate::tools::note_focus(ui, *panel);
        if escape {
            self.app.focus_editor = true;
        }
    }

    fn logical_label(&self, panel: &Panel) -> String {
        panel.title().to_owned()
    }

    fn label(&mut self, ui: &egui::Ui, panel: &Panel, logical: &str, font: &egui::FontId, color: Color32) -> egui::WidgetText {
        let t = Tokens::get(ui.ctx());
        let hovered = ui.ctx().read_response(tab_id(*panel)).is_some_and(|r| r.hovered());
        let look = TabLook::of(self.groups, *panel, color == self.active_text, hovered);
        egui::RichText::new(logical).font(look.font(font.size)).color(look.color(&t)).into()
    }

    fn permissions(&self, panel: &Panel) -> Permissions {
        panel.permissions()
    }

    // A file tree wants the height: while the Project panel is shown it fills its column, and Entry Helpers keeps a modest one.
    fn dock_heights(&self, panel: &Panel) -> Option<DockHeights> {
        let project_shown = self.groups.iter().any(|g| g.panels.get(g.active) == Some(&Panel::Project));
        match panel {
            Panel::Project => Some(DockHeights::new(320.0).fill(440.0)),
            Panel::EntryHelpers if project_shown => Some(DockHeights::new(220.0).compact(150.0)),
            _ => None,
        }
    }

    fn limits(&self, panel: &Panel) -> PanelLimits {
        panel.limits()
    }

    fn icon(&self, panel: &Panel) -> Option<egui::ImageSource<'static>> {
        Some(icons::source(panel.icon()))
    }

    fn group_header_width(&self, _panels: &[Panel], active: &Panel, _floating: bool, strip_width: f32) -> f32 {
        if active.permissions().closable { STRIP.min(strip_width) } else { 0.0 }
    }

    fn group_header(&mut self, ui: &mut egui::Ui, _panels: &[Panel], active: &Panel, _floating: bool) {
        if !active.permissions().closable {
            return;
        }
        let rect = ui.max_rect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(Align::Center)), |ui| {
            let label = crate::i18n::fmt(tl!("Close {title}"), &[("title", active.title())]);
            if icons::button(ui, "x", 22.0, false, &label).clicked() {
                self.close.push(*active);
            }
        });
    }
}

/// The editor panel: the document header above the editor, grid or home view.
fn editor_body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    crate::header::show(app, ui);
    let t = Tokens::get(ui.ctx());
    let fill: Color32 = if app.session.has_document() { editor_view::editor_colors(&t).background } else { t.pasteboard };
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(fill)).show(ui, |ui| app.central(ui));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(bench: &Workbench) -> Vec<(Panel, &'static str)> {
        bench.places().into_iter().map(|(p, place)| (p, place.name())).collect()
    }

    #[test]
    fn the_shown_tab_of_a_group_of_several_stands_out_and_a_lone_tab_is_not_underlined() {
        let mut bench = Workbench::default();
        bench.set_visible(Panel::Search, true).expect("search");
        let groups = groups_of(&bench.workspace.layout);
        let bottom = groups.iter().find(|g| g.panels.contains(&Panel::Problems)).expect("the bottom group");
        assert_eq!(bottom.panels.len(), 2, "{groups:?}");
        let (shown, other) = match bottom.panels.get(bottom.active) {
            Some(Panel::Problems) => (Panel::Problems, Panel::Search),
            _ => (Panel::Search, Panel::Problems),
        };
        assert_eq!(TabLook::of(&groups, shown, true, false), TabLook::Active);
        assert_eq!(TabLook::of(&groups, other, false, false), TabLook::Inactive { hovered: false });
        assert_eq!(TabLook::of(&groups, other, false, true), TabLook::Inactive { hovered: true });
        // The same colour on a panel that is not shown is a menu item.
        assert_eq!(TabLook::of(&groups, other, true, false), TabLook::Menu);
        assert_eq!(TabLook::of(&groups, Panel::Outline, true, false), TabLook::Single);
        let t = Tokens::for_kind(theme::ThemeKind::Light);
        assert_eq!((TabLook::Active.color(&t), TabLook::Active.font(12.0)), (t.text, theme::semibold(12.0)));
        assert_eq!((TabLook::Single.color(&t), TabLook::Single.font(12.0)), (t.text, theme::semibold(12.0)));
        let inactive = TabLook::Inactive { hovered: false };
        assert_eq!((inactive.color(&t), inactive.font(12.0)), (t.text_muted, theme::regular(12.0)));
        assert_eq!(TabLook::Inactive { hovered: true }.color(&t), t.text);
    }

    #[test]
    fn the_default_layout_stacks_the_outline_over_the_entry_helpers_on_the_left_and_problems_below() {
        let bench = Workbench::default();
        assert!(bench.workspace().validate().is_ok());
        assert_eq!(places(&bench), [(Panel::Editor, "center"), (Panel::Outline, "left"), (Panel::EntryHelpers, "left"), (Panel::Problems, "bottom")]);
        let Some(Node::Split { first, .. }) = &bench.workspace().layout.root else { panic!("a split") };
        let Node::Dock { columns, .. } = first.as_ref() else { panic!("a dock first") };
        assert_eq!(columns.len(), 1, "one column");
        assert_eq!(columns[0].groups.len(), 2, "two stacked groups");
        assert_eq!(columns[0].width, COLUMN_WIDTH);
    }

    #[test]
    fn the_bottom_frame_is_low_for_problems_and_grows_while_a_tool_needs_room() {
        let height = |bench: &Workbench| {
            let mut node = bench.workspace().layout.root.clone().expect("a layout");
            for _ in 0..8 {
                match node {
                    Node::Split { axis: SplitAxis::Vertical, size, first, .. } if holds_editor(&first, 0) => return Some(size),
                    Node::Split { first, second, .. } => node = if holds_editor(&first, 0) { *first } else { *second },
                    _ => return None,
                }
            }
            None
        };
        let mut bench = Workbench::default();
        assert_eq!(height(&bench), Some(SplitSize::FixedSecond(BOTTOM_HEIGHT)));
        bench.reveal(Panel::Schema).expect("shows");
        assert_eq!(height(&bench), Some(SplitSize::FixedSecond(TALL_BOTTOM_HEIGHT)));
        bench.set_visible(Panel::Schema, false).expect("hides");
        assert_eq!(height(&bench), Some(SplitSize::FixedSecond(BOTTOM_HEIGHT)));
        // A saved layout with the height every version so far had, and only Problems below, gets the low frame too.
        let mut saved = Workbench::default();
        if let Some(root) = saved.workspace.layout.root.as_mut() {
            fn raise(node: &mut Node<Panel>) {
                if let Node::Split { size, first, second, .. } = node {
                    if *size == SplitSize::FixedSecond(BOTTOM_HEIGHT) {
                        *size = SplitSize::FixedSecond(TALL_BOTTOM_HEIGHT);
                    }
                    raise(first);
                    raise(second);
                }
            }
            raise(root);
        }
        let prefs = serde_json::json!({ "workspace": serde_json::to_value(saved.workspace()).expect("writes") });
        assert_eq!(height(&Workbench::load(&prefs)), Some(SplitSize::FixedSecond(BOTTOM_HEIGHT)));
    }

    #[test]
    fn the_tools_placed_on_the_right_are_the_tabs_of_one_group_and_hidden_by_default() {
        let mut bench = Workbench::default();
        let right: Vec<Panel> = Panel::tools().filter(|p| p.spec().default_place == DefaultPlace::Right).collect();
        assert!(!right.is_empty());
        assert!(right.iter().all(|p| !p.spec().default_visible && !bench.is_visible(*p)), "all hidden by default");
        for panel in &right {
            bench.set_visible(*panel, true).expect("shows");
            assert_eq!(bench.place(*panel), Some(Place::Right), "{panel:?}");
        }
        let groups = groups_of(&bench.workspace.layout);
        let group = groups.iter().find(|g| g.panels.contains(&right[0])).expect("a group");
        assert_eq!(group.panels, right, "one group of tabs, in table order: {groups:?}");
    }

    #[test]
    fn panels_hide_and_come_back_where_they_were() {
        let mut bench = Workbench::default();
        for panel in [Panel::Outline, Panel::EntryHelpers, Panel::Problems] {
            bench.set_visible(panel, false).expect("hides");
            assert!(!bench.is_visible(panel));
        }
        assert_eq!(places(&bench), [(Panel::Editor, "center")]);
        for panel in [Panel::Outline, Panel::EntryHelpers, Panel::Problems] {
            bench.set_visible(panel, true).expect("shows");
        }
        assert_eq!(bench.workspace().layout, Workbench::default().workspace().layout, "the same arrangement again");
        // In the other order too.
        for panel in [Panel::Problems, Panel::EntryHelpers, Panel::Outline] {
            bench.set_visible(panel, false).expect("hides");
        }
        for panel in [Panel::Problems, Panel::EntryHelpers, Panel::Outline] {
            bench.set_visible(panel, true).expect("shows");
        }
        assert_eq!(places(&bench), places(&Workbench::default()));
    }

    #[test]
    fn the_editor_cannot_be_hidden_moved_or_tabbed_into_and_nothing_floats() {
        let mut bench = Workbench::default();
        assert!(bench.set_visible(Panel::Editor, false).is_err());
        assert!(bench.is_visible(Panel::Editor));
        let before = bench.clone();
        assert!(bench.apply(vec![Action::Float { panel: Panel::Outline, rect: [10.0, 10.0, 200.0, 200.0] }]).is_err(), "no floating");
        assert!(
            bench
                .apply(vec![Action::Move {
                    panel: Panel::Outline,
                    anchor: Panel::Editor,
                    placement: craft_ui::docking::Placement::Tab { before: None },
                }])
                .is_err(),
            "no tabs in the editor"
        );
        assert!(
            bench.apply(vec![Action::MovePanel { panel: Panel::Editor, to: craft_ui::docking::Target::NewDock { side: Side::End } }]).is_err(),
            "the editor stays"
        );
        assert_eq!(bench, before, "a refused action changes nothing");
    }

    #[test]
    fn a_panel_moved_to_the_end_dock_is_on_the_right() {
        let mut bench = Workbench::default();
        bench
            .apply(vec![Action::MovePanel { panel: Panel::EntryHelpers, to: craft_ui::docking::Target::NewDock { side: Side::End } }])
            .expect("moves");
        assert_eq!(bench.place(Panel::EntryHelpers), Some(Place::Right));
        assert_eq!(bench.place(Panel::Outline), Some(Place::Left));
        // Hidden and shown again, it goes back to the right.
        bench.set_visible(Panel::EntryHelpers, false).expect("hides");
        bench.set_visible(Panel::EntryHelpers, true).expect("shows");
        assert_eq!(bench.place(Panel::EntryHelpers), Some(Place::Right));
    }

    #[test]
    fn a_saved_workspace_round_trips() {
        let mut bench = Workbench::default();
        bench
            .apply(vec![Action::MovePanel { panel: Panel::EntryHelpers, to: craft_ui::docking::Target::NewDock { side: Side::End } }])
            .expect("moves");
        bench.set_visible(Panel::Problems, false).expect("hides");
        let json = serde_json::json!({ "workspace": serde_json::to_value(bench.workspace()).expect("serializes") });
        let again = Workbench::load(&json);
        assert_eq!(again, bench);
        assert_eq!(again.place(Panel::EntryHelpers), Some(Place::Right));
        assert!(!again.is_visible(Panel::Problems));
    }

    #[test]
    fn the_pane_switches_of_0_2_1_are_migrated() {
        // Preferences as 0.2.1 wrote them.
        let saved = r#"{"theme":"Dark","left_open":false,"right":"EntryHelpers","bottom_open":false,
            "side_panels":{"outline_width":300.0,"helpers_width":330.0,"messages_height":180.0},
            "recent":[],"entry_mandatory":true,"validate_typing":true,"work_offline":false,"editor_zoom":1.0,"user_catalogs":[]}"#;
        let bench = Workbench::load(&serde_json::from_str(saved).expect("json"));
        assert!(!bench.is_visible(Panel::Outline));
        assert!(bench.is_visible(Panel::EntryHelpers));
        assert!(!bench.is_visible(Panel::Problems));
        assert_eq!(bench.place(Panel::EntryHelpers), Some(Place::Left));
        let mut bench = bench;
        bench.set_visible(Panel::Problems, true).expect("shows");
        bench.set_visible(Panel::Outline, true).expect("shows");
        let Some(Node::Split { size, first, second, .. }) = &bench.workspace().layout.root else { panic!("a split") };
        assert_eq!(*size, SplitSize::FixedFirst(300.0), "the Outline's width");
        let Node::Dock { columns, .. } = first.as_ref() else { panic!("a dock") };
        assert_eq!(columns[0].width, 300.0);
        assert_eq!(columns[0].groups.iter().map(|g| g.panels.clone()).collect::<Vec<_>>(), [vec![Panel::Outline], vec![Panel::EntryHelpers]]);
        let Node::Split { size, .. } = second.as_ref() else { panic!("the bottom split") };
        assert_eq!(*size, SplitSize::FixedSecond(180.0), "the Problems height");
        // The Entry Helpers closed, and sizes out of range.
        let bench = Workbench::load(&serde_json::json!({ "right": null, "side_panels": { "outline_width": 1e30, "messages_height": "x" } }));
        assert!(!bench.is_visible(Panel::EntryHelpers) && bench.is_visible(Panel::Outline) && bench.is_visible(Panel::Problems));
        // Nothing said: the default.
        assert_eq!(Workbench::load(&serde_json::json!({ "theme": "Light" })), Workbench::default());
        assert_eq!(Workbench::load(&serde_json::Value::Null), Workbench::default());
    }

    #[test]
    fn a_corrupt_layout_gives_the_default() {
        let bad = [
            serde_json::json!("a layout"),
            serde_json::json!({ "layout": { "root": { "Tabs": { "panels": ["Outline", "Outline"], "active": 0 } }, "floating": [] } }),
            serde_json::json!({ "layout": { "root": { "Tabs": { "panels": ["Outline"], "active": 7 } }, "floating": [] } }),
            serde_json::json!({ "version": 99, "layout": { "root": null, "floating": [] } }),
            serde_json::json!({ "layout": { "root": { "Split": { "axis": "Vertical", "size": { "Ratio": 7.0 },
                "first": { "Tabs": { "panels": ["Editor"], "active": 0 } }, "second": { "Tabs": { "panels": ["Problems"], "active": 0 } } } },
                "floating": [] } }),
        ];
        for workspace in bad {
            let bench = Workbench::load(&serde_json::json!({ "workspace": workspace }));
            assert_eq!(bench, Workbench::default(), "{workspace}");
        }
        // A layout that reads but lacks panels gets them back, and the editor is always there.
        let partial =
            serde_json::json!({ "workspace": { "layout": { "root": { "Tabs": { "panels": ["Outline"], "active": 0 } }, "floating": [] } } });
        let bench = Workbench::load(&partial);
        assert!(bench.is_visible(Panel::Editor), "the editor is always shown");
        assert!(bench.workspace().validate().is_ok());
    }

    #[test]
    fn a_deep_hostile_tree_does_not_overflow_the_stack() {
        // Deeper than the engine allows (the preferences file is read with serde_json's own nesting limit, 128).
        let mut node = serde_json::json!({ "Tabs": { "panels": ["Editor"], "active": 0 } });
        for _ in 0..100 {
            node = serde_json::json!({ "Split": { "axis": "Vertical", "size": { "Ratio": 0.5 }, "first": node, "second": { "Tabs": { "panels": [], "active": 0 } } } });
        }
        let bench = Workbench::load(&serde_json::json!({ "workspace": { "layout": { "root": node, "floating": [] } } }));
        assert_eq!(bench, Workbench::default());
    }

    #[test]
    fn the_panel_table_names_each_panel_once_and_every_tool_has_a_command() {
        let keys: std::collections::HashSet<_> = Panel::ALL.iter().map(|p| p.key()).collect();
        assert_eq!(keys.len(), Panel::ALL.len(), "keys are unique");
        for panel in Panel::ALL {
            let spec = panel.spec();
            assert_eq!(Panel::from_name(spec.key), Some(panel), "{panel:?} reads back by its key");
            assert_eq!(Panel::from_name(&format!("{panel:?}")), Some(panel), "and by the name the M11.1 builds saved");
            assert_eq!(serde_json::to_value(panel).ok(), Some(serde_json::json!(spec.key)), "it is saved by its key");
            assert_eq!(spec.command.is_none(), panel == Panel::Editor, "{panel:?}");
            assert!(crate::icons::exists(spec.icon), "{panel:?}");
            if let Some(command) = spec.command {
                assert!(xmlcraft_engine::commands::command(command).is_some(), "{command} is registered");
            }
        }
        // The tool windows are the table without the editor, the document's first and the workspace's after them.
        let tools: Vec<Panel> = Panel::tools().collect();
        assert_eq!(tools, Panel::ALL[1..], "every panel but the editor");
        assert_eq!(&tools[..3], [Panel::Outline, Panel::EntryHelpers, Panel::Problems]);
        assert!(tools[3..].iter().all(|p| p.spec().zone == Zone::Workspace), "{tools:?}");
        assert_eq!(Panel::Search.spec().zone, Zone::Workspace);
        assert!(Panel::from_name("Gizmo").is_none() && Panel::from_name("").is_none());
    }

    #[test]
    fn the_list_of_panels_has_every_panel_once_in_the_order_of_the_table() {
        // (An exhaustive match: a new variant does not compile until it is placed here, and so in `Panel::ALL`.)
        fn place(panel: Panel) -> usize {
            match panel {
                Panel::Editor => 0,
                Panel::Outline => 1,
                Panel::EntryHelpers => 2,
                Panel::Problems => 3,
                Panel::Project => 4,
                Panel::Search => 5,
                Panel::Query => 6,
                Panel::Compare => 7,
                Panel::Transform => 8,
                Panel::Http => 9,
                Panel::Soap => 10,
                Panel::EInvoice => 11,
                Panel::Preview => 12,
                Panel::Xbrl => 13,
                Panel::Schema => 14,
                Panel::Info => 15,
            }
        }
        assert_eq!(Panel::ALL.iter().map(|p| place(*p)).collect::<Vec<_>>(), (0..Panel::ALL.len()).collect::<Vec<_>>());
    }

    #[test]
    fn what_a_tool_is_relevant_for() {
        assert!(Panel::EntryHelpers.relevant(Some(DocKind::Xsd)) && !Panel::EntryHelpers.relevant(Some(DocKind::Json)));
        assert!(!Panel::Outline.relevant(None), "no document, no outline");
        assert!(Panel::Outline.relevant(Some(DocKind::Yaml)) && Panel::Search.relevant(None));
        assert!(Panel::Query.relevant(Some(DocKind::Xml)) && !Panel::Query.relevant(Some(DocKind::Json)) && !Panel::Query.relevant(None));
        assert!(!Panel::EInvoice.relevant(Some(DocKind::Xml)), "plain XML is no invoice");
        assert!(Panel::EInvoice.relevant_in(Some(DocKind::Xml), Some(BarKind::Invoice), false));
        assert!(!Panel::EInvoice.relevant_in(None, None, false));
        assert!(Panel::Preview.relevant_in(Some(DocKind::Html), Some(BarKind::Html), false), "a page");
        assert!(Panel::Preview.relevant_in(Some(DocKind::Xml), Some(BarKind::Rendered), false), "XML with a stylesheet, or SVG");
        assert!(!Panel::Preview.relevant_in(Some(DocKind::Xml), Some(BarKind::Xml), false), "plain XML: dimmed (it is shown as a tree)");
        assert!(!Panel::Preview.relevant_in(None, None, false));
        assert!(!Panel::Xbrl.relevant(Some(DocKind::Xml)), "plain XML is no XBRL instance");
        assert!(Panel::Xbrl.relevant_in(Some(DocKind::Xml), Some(BarKind::Xbrl), false));
        assert!(Panel::Xbrl.relevant_in(Some(DocKind::Html), Some(BarKind::Xbrl), false), "Inline XBRL");
        assert!(Panel::Preview.relevant_in(Some(DocKind::Html), Some(BarKind::Xbrl), false), "Inline XBRL is a page");
    }

    #[test]
    fn search_is_hidden_by_default_and_comes_up_as_a_tab_next_to_problems() {
        let mut bench = Workbench::default();
        assert!(!bench.is_visible(Panel::Search));
        bench.reveal(Panel::Search).expect("shows");
        assert_eq!(bench.place(Panel::Search), Some(Place::Bottom));
        let Some(Node::Split { second, .. }) = &bench.workspace().layout.root else { panic!("a split") };
        let Node::Split { second: bottom, .. } = second.as_ref() else { panic!("the editor over the bottom frame") };
        assert_eq!(**bottom, Node::Tabs { panels: vec![Panel::Problems, Panel::Search], active: 1 }, "one group, Search shown");
        // Revealed again from behind Problems, it is the shown tab again.
        bench.apply(vec![Action::Activate { panel: Panel::Problems }]).expect("activates");
        bench.reveal(Panel::Search).expect("shows");
        let Some(Node::Split { second, .. }) = &bench.workspace().layout.root else { panic!("a split") };
        let Node::Split { second: bottom, .. } = second.as_ref() else { panic!("the bottom frame") };
        assert!(matches!(bottom.as_ref(), Node::Tabs { active: 1, .. }));
    }

    #[test]
    fn nothing_goes_above_the_editor() {
        use craft_ui::docking::{Placement, Target, Zone as DropZone};
        let mut bench = Workbench::default();
        let before = bench.clone();
        let above = [
            Action::Move { panel: Panel::Problems, anchor: Panel::Editor, placement: Placement::Split(DropZone::Top) },
            Action::MovePanel { panel: Panel::Outline, to: Target::At { anchor: Panel::Editor, placement: Placement::Split(DropZone::Top) } },
            Action::MoveGroup { panel: Panel::Problems, to: Target::At { anchor: Panel::Editor, placement: Placement::Split(DropZone::Top) } },
            Action::MovePanel { panel: Panel::Problems, to: Target::Float { rect: None } },
        ];
        for action in above {
            assert!(bench.apply(vec![action.clone()]).is_err(), "{action:?}");
            assert_eq!(bench, before, "a refused action changes nothing: {action:?}");
        }
        // Below and beside it is fine.
        bench
            .apply(vec![Action::Move { panel: Panel::Outline, anchor: Panel::Editor, placement: Placement::Split(DropZone::Bottom) }])
            .expect("below");
        assert_eq!(bench.place(Panel::Outline), Some(Place::Bottom));
        // A saved layout with a panel above the editor is not taken.
        let mut top = Workbench::default().workspace().clone();
        top.layout.root = Some(Node::Split {
            axis: SplitAxis::Vertical,
            size: SplitSize::FixedFirst(100.0),
            first: Box::new(Node::Tabs { panels: vec![Panel::Problems], active: 0 }),
            second: Box::new(Node::Tabs { panels: vec![Panel::Editor], active: 0 }),
        });
        let json = serde_json::json!({ "workspace": serde_json::to_value(&top).expect("serializes") });
        assert_eq!(Workbench::load(&json), Workbench::default());
    }

    #[test]
    fn unknown_panels_in_a_saved_layout_are_dropped_and_the_rest_is_kept() {
        let mut bench = Workbench::default();
        bench
            .apply(vec![Action::MovePanel { panel: Panel::EntryHelpers, to: craft_ui::docking::Target::NewDock { side: Side::End } }])
            .expect("moves");
        let mut saved = serde_json::to_value(bench.workspace()).expect("serializes");
        // A later build's panels: a tab next to Problems, a group in the left column, and one hidden.
        // (serde_json writes the keys of an object in order.)
        let outline = r#"{"active":0,"height":null,"minimized":false,"panels":["outline"]}"#;
        let text = saved.to_string().replacen(r#"["problems"]"#, r#"["problems","gizmo"]"#, 1).replacen(
            outline,
            &format!(r#"{outline},{{"active":0,"panels":["widget"]}}"#),
            1,
        );
        saved = serde_json::from_str(&text).expect("still json");
        if let Some(hidden) = saved.get_mut("hidden").and_then(serde_json::Value::as_array_mut) {
            hidden.push(serde_json::json!(["sprocket", { "floating": null, "anchor": "gizmo", "placement": { "Tab": { "before": null } }, "size": null, "stack": null }]));
        }
        assert!(saved.to_string().contains("gizmo") && saved.to_string().contains("widget"), "the test edits the saved layout: {saved}");
        let again = Workbench::load(&serde_json::json!({ "workspace": saved }));
        assert_eq!(places(&again), places(&bench), "everything else as saved");
        assert_eq!(again.place(Panel::EntryHelpers), Some(Place::Right));
        assert!(again.workspace().validate().is_ok());
        assert!(!serde_json::to_string(again.workspace()).expect("serializes").contains("gizmo"));
        // Search, which the saved layout hid, still comes back next to Problems.
        let mut again = again;
        again.reveal(Panel::Search).expect("shows");
        assert_eq!(again.place(Panel::Search), Some(Place::Bottom));
        // A layout of nothing but unknown panels keeps the editor.
        let only = serde_json::json!({ "workspace": { "layout": { "root": { "Tabs": { "panels": ["Gizmo"], "active": 0 } }, "floating": [] } } });
        let bench = Workbench::load(&only);
        assert!(bench.is_visible(Panel::Editor) && bench.workspace().validate().is_ok());
    }

    #[test]
    fn a_short_window_is_not_given_over_to_the_bottom_frame() {
        let fitted = |chosen: f32, height: f32| {
            let tabs = |panel| Box::new(Node::Tabs { panels: vec![panel], active: 0 });
            let (first, second) = (tabs(Panel::Editor), tabs(Panel::Problems));
            let mut node = Node::Split { axis: SplitAxis::Vertical, size: SplitSize::FixedSecond(chosen), first, second };
            fit_bottom(&mut node, height, 0);
            let Node::Split { size, .. } = node else { panic!("a split") };
            size
        };
        assert_eq!(fitted(TALL_BOTTOM_HEIGHT, 600.0), SplitSize::FixedSecond(240.0));
        assert_eq!(fitted(TALL_BOTTOM_HEIGHT, 1200.0), SplitSize::FixedSecond(TALL_BOTTOM_HEIGHT));
        assert_eq!(fitted(BOTTOM_HEIGHT, 600.0), SplitSize::FixedSecond(BOTTOM_HEIGHT));
        assert_eq!(fitted(BOTTOM_HEIGHT, 400.0), SplitSize::FixedSecond(160.0));
        // A window of 900 has room for both.
        assert_eq!(fitted(TALL_BOTTOM_HEIGHT, 790.0), SplitSize::FixedSecond(TALL_BOTTOM_HEIGHT));
        // A height someone chose is theirs.
        assert_eq!(fitted(500.0, 600.0), SplitSize::FixedSecond(500.0));
    }

    #[test]
    fn news_is_marked_only_while_hidden_and_reset_brings_back_the_default() {
        let mut bench = Workbench::default();
        bench.set_attention(Panel::Search);
        assert!(bench.attention(Panel::Search), "hidden: marked");
        bench.reveal(Panel::Search).expect("shows");
        assert!(!bench.attention(Panel::Search), "shown: seen");
        bench.set_visible(Panel::Search, false).expect("hides");
        assert!(!bench.attention(Panel::Search), "and not marked again by hiding it");
        bench.reveal(Panel::Search).expect("shows");
        bench.set_attention(Panel::Search);
        assert!(!bench.attention(Panel::Search), "a shown panel needs no mark");
        bench
            .apply(vec![Action::MovePanel { panel: Panel::EntryHelpers, to: craft_ui::docking::Target::NewDock { side: Side::End } }])
            .expect("moves");
        bench.set_visible(Panel::Outline, false).expect("hides");
        bench.reset();
        assert_eq!(places(&bench), places(&Workbench::default()));
        assert!(!bench.is_visible(Panel::Search), "hidden again, as by default");
        bench.reveal(Panel::Search).expect("shows");
        assert_eq!(bench.place(Panel::Search), Some(Place::Bottom), "where it comes back");
    }
}
