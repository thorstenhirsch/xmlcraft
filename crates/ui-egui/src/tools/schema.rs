//! Schema, the tool window of the content-model diagram. For an XML Schema it draws the components declared in it; for an XML document
//! the schema that describes it, with the element at the caret selected. A click selects a node and shows where it is declared (opening
//! the schema document), and the diagram stays while the files of one schema are moved between. Nodes open and close, the picture pans
//! and zooms, the arrow keys walk the tree, and the diagram and the documentation of the whole schema can be written to files. The
//! schema is changed from the diagram too (`edit`).
//!
//! The schema is read on a thread a moment after what it is made of changed (`xmlcraft_engine::schema_view`), with the resolver the app
//! validates with; the diagram is rebuilt from it (lazily and within limits) when what is shown of it changes.

mod edit;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use xmlcraft_engine::doc_kind::{DocKind, doc_kind};
use xmlcraft_engine::schema_view::{
    SchemaModel, SchemaModels, component_at, element_path, load_model, model_key, reveal_path, root_element_name, starting_component,
};
use xmlcraft_engine::validation::{OpenDocuments, ResolverFactory};
use xmlcraft_schema_view::layout::{self, BAR, Font, GLYPH, HANDLE, Layout, PAD_X, PAD_Y, STACK, is_pill, pill_label};
use xmlcraft_schema_view::svg::{SvgOptions, Theme, to_svg};
use xmlcraft_schema_view::{
    ComponentId, ComponentKind, Diagram, DocOptions, Expansion, MAX_LEVELS, Node, NodeKind, ViewState, build, default_roots, documentation,
};
use xmlcraft_xsd::model::QName;

use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::tools;
use crate::{Panel, XmlCraftApp, icons, widgets};

/// How long what the schema is made of is left alone before it is read again, in seconds.
const DEBOUNCE: f64 = 0.35;
/// The same for the caret, before the diagram follows it.
const FOLLOW_DEBOUNCE: f64 = 0.15;
/// How far into a document its root element is looked for.
const MAX_ROOT_BYTES: usize = 256 * 1024;
/// The largest document whose elements the diagram follows the caret through.
const MAX_FOLLOW_BYTES: usize = 4 * 1024 * 1024;
const MIN_ZOOM: f32 = 0.35;
const MAX_ZOOM: f32 = 2.0;
/// The room around the diagram in the canvas.
const MARGIN: f32 = 16.0;
/// The width of a panel from which the inspector stands beside the diagram, and how wide it is then.
const WIDE: f32 = 640.0;
const INSPECTOR: f32 = 236.0;
/// The most components the picker lists at once.
const PICKER_ROWS: usize = 300;
/// The most global elements drawn together, and how many a schema may declare for that to be how it opens.
const MAX_TOGETHER: usize = 200;
const TOGETHER_AT_FIRST: usize = 6;

/// A component by what it is called, which holds across readings of a schema.
type Named = (ComponentKind, QName);

/// The model of one document.
struct Shown {
    /// The document asked about.
    doc: u64,
    key: u64,
    model: Result<Arc<SchemaModel>, String>,
}

struct Drawn {
    diagram: Diagram,
    layout: Layout,
}

/// The state of the Schema tool window. A hidden tool keeps it.
pub(crate) struct SchemaTool {
    models: SchemaModels,
    /// The document the diagram is of (another of the same schema may be the one shown).
    source: Option<u64>,
    /// The request being waited for, and the wait before the next one.
    requested: Option<u64>,
    due: Option<(f64, u64)>,
    shown: Option<Shown>,
    root: Option<Named>,
    /// All global elements are drawn together, rather than the component `root`.
    together: bool,
    /// What was gone from, newest last: a component, or (`None`) all global elements.
    back: Vec<Option<Named>>,
    state: ViewState,
    drawn: Option<Drawn>,
    selected: Option<String>,
    /// What can be done with a node: of which reading of the schema, and which node.
    offers: Option<(u64, String, edit::NodeOffers)>,
    /// The name being typed for a new element or attribute.
    adding: Option<edit::Adding>,
    /// What is to be selected when the schema has been read again: its document and offset.
    select_after: Option<(String, usize)>,
    /// The schema was changed from here: it is read again without waiting, so that the next click acts on what is there.
    read_now: bool,
    /// How high the inspector was, where it is below the canvas.
    strip_height: f32,
    /// Where the top left of the diagram is, from the top left of the canvas.
    pan: Vec2,
    zoom: f32,
    /// The diagram is to be placed in the canvas anew, or the selected node brought into view, or a node kept where it was.
    place: bool,
    reveal: bool,
    anchor: Option<(String, Vec2)>,
    fit: bool,
    follow: bool,
    /// What of the active document was last looked at for the caret: the document, its version and the offset.
    seen_caret: Option<(u64, u64, usize)>,
    caret_due: Option<f64>,
    /// The picker's filter.
    filter: String,
    /// The canvas at the last frame.
    canvas: Rect,
}

impl std::fmt::Debug for SchemaTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchemaTool").field("root", &self.root).field("selected", &self.selected).field("zoom", &self.zoom).finish_non_exhaustive()
    }
}

impl SchemaTool {
    pub(crate) fn new(resolvers: ResolverFactory) -> Self {
        Self {
            models: SchemaModels::new(resolvers),
            source: None,
            requested: None,
            due: None,
            shown: None,
            root: None,
            together: false,
            back: Vec::new(),
            state: ViewState::default(),
            drawn: None,
            selected: None,
            offers: None,
            adding: None,
            select_after: None,
            read_now: false,
            strip_height: 0.0,
            pan: vec2(MARGIN, MARGIN),
            zoom: 1.0,
            place: true,
            reveal: false,
            anchor: None,
            fit: false,
            follow: true,
            seen_caret: None,
            caret_due: None,
            filter: String::new(),
            canvas: Rect::NOTHING,
        }
    }

    pub(crate) fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.models.on_done(notify);
    }

    /// What the tool shows, for `ui.state`.
    pub(crate) fn state(&self) -> serde_json::Value {
        let model = self.shown.as_ref().map(|s| match &s.model {
            Ok(m) => serde_json::json!({ "document": s.doc, "components": m.set.components().count(), "files": m.locations.len() }),
            Err(why) => serde_json::json!({ "document": s.doc, "error": why }),
        });
        let selected = self.selected_node().map(Node::accessible_name);
        serde_json::json!({
            "reading": self.requested.is_some() || self.due.is_some(),
            "model": model,
            "root": self.root.as_ref().map(|(k, n)| serde_json::json!({ "kind": k.name(), "name": n.local })),
            "all_globals": self.together,
            "nodes": self.drawn.as_ref().map(|d| d.diagram.nodes.len()),
            "selected": selected,
            "depth": self.state.depth,
            "zoom": (self.zoom * 100.0).round() / 100.0,
            "follow": self.follow,
        })
    }

    /// The document the diagram (and the Info window) is kept on while schema documents of its schema are looked at.
    pub(crate) fn keep(&mut self, source: u64) {
        self.source = Some(source);
    }

    /// The schema read for the document `source`, or why it could not be: none while it is being read.
    pub(crate) fn model_of(&self, source: u64) -> Option<&Result<Arc<SchemaModel>, String>> {
        self.shown.as_ref().filter(|s| s.doc == source).map(|s| &s.model)
    }

    /// Show `component` with the node `key` selected, opening what `state` opens (asked for from the Info window). `caret` is where the
    /// caret is, so that following it does not turn away at once.
    pub(crate) fn show_node(&mut self, component: ComponentId, state: &ViewState, key: &str, caret: Option<(u64, u64, usize)>) {
        self.set_root_id(component, true);
        for opened in &state.opened {
            self.state.closed.remove(opened);
            self.state.opened.insert(opened.clone());
        }
        self.drawn = None;
        self.selected = Some(key.to_owned());
        self.reveal = true;
        self.seen_caret = caret;
        self.caret_due = None;
    }

    fn model(&self) -> Option<&Arc<SchemaModel>> {
        self.shown.as_ref().and_then(|s| s.model.as_ref().ok())
    }

    fn selected_node(&self) -> Option<&Node> {
        let drawn = self.drawn.as_ref()?;
        let index = drawn.diagram.find(self.selected.as_deref()?)?;
        drawn.diagram.node(index)
    }

    fn root_id(&self) -> Option<ComponentId> {
        let (kind, name) = self.root.as_ref()?;
        self.model()?.set.find(kind.space(), name).filter(|&id| self.model().and_then(|m| m.set.component(id)).is_some_and(|c| c.kind == *kind))
    }

    /// The components the diagram starts at.
    fn roots(&self) -> Vec<ComponentId> {
        match self.model() {
            Some(model) if self.together => default_roots(&model.set, MAX_TOGETHER),
            _ => self.root_id().into_iter().collect(),
        }
    }

    /// Show all global elements together.
    fn show_together(&mut self, remember: bool) {
        if !self.together {
            if remember && self.root.is_some() {
                self.back.push(self.root.clone());
                if self.back.len() > 50 {
                    self.back.remove(0);
                }
            }
            self.together = true;
            self.state.opened.clear();
            self.state.closed.clear();
            self.selected = None;
            self.drawn = None;
            self.place = true;
        }
    }

    /// Show the component `named` (remembering the one shown, to go back to).
    fn set_root(&mut self, named: Named, remember: bool) {
        if !self.together && self.root.as_ref() == Some(&named) {
            return;
        }
        if remember && (self.together || self.root.is_some()) {
            self.back.push(if self.together { None } else { self.root.take() });
            if self.back.len() > 50 {
                self.back.remove(0);
            }
        }
        self.together = false;
        self.root = Some(named);
        self.state.opened.clear();
        self.state.closed.clear();
        self.selected = None;
        self.drawn = None;
        self.place = true;
    }

    fn set_root_id(&mut self, id: ComponentId, remember: bool) {
        let named = self.model().and_then(|m| m.set.component(id)).map(|c| (c.kind, c.name.clone()));
        if let Some(named) = named {
            self.set_root(named, remember);
        }
    }

    /// Rebuild the diagram at the next frame, keeping `key` where it is on the screen.
    fn rebuild(&mut self, key: Option<&str>) {
        if let Some(key) = key
            && let Some(drawn) = &self.drawn
            && let Some(index) = drawn.diagram.find(key)
            && let Some(Some(rect)) = drawn.layout.boxes.get(index)
        {
            self.anchor = Some((key.to_owned(), vec2(rect.x, rect.y) * self.zoom + self.pan));
        }
        self.drawn = None;
    }

    fn toggle(&mut self, key: &str) {
        let open = self.drawn.as_ref().and_then(|d| d.diagram.find(key).and_then(|i| d.diagram.node(i))).map(|n| n.expansion);
        match open {
            Some(Expansion::Open) => self.state.toggle(key, true),
            Some(Expansion::Closed) => self.state.toggle(key, false),
            _ => return,
        }
        self.rebuild(Some(key));
    }

    fn set_depth(&mut self, depth: usize) {
        let depth = depth.clamp(1, MAX_LEVELS);
        if depth != self.state.depth || !self.state.opened.is_empty() || !self.state.closed.is_empty() {
            self.state.depth = depth;
            self.state.opened.clear();
            self.state.closed.clear();
            let root = self.drawn.as_ref().and_then(|d| d.diagram.roots.first().and_then(|&r| d.diagram.node(r))).map(|n| n.key.clone());
            self.rebuild(root.as_deref());
        }
    }

    /// Zoom by `factor`, keeping the point `at` of the canvas where it is.
    fn zoom_by(&mut self, factor: f32, at: Vec2) {
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom.is_finite() && zoom != self.zoom {
            self.pan = at - (at - self.pan) * (zoom / self.zoom);
            self.zoom = zoom;
        }
    }
}

/// What a frame of the tool asked the app for.
#[derive(Default)]
struct Asked {
    /// A node to show the declaration of, and whether the editor is to have the keyboard after.
    jump: Option<(String, bool)>,
    export: Option<Export>,
    assign: bool,
    /// Show the diagram of the document shown rather than of the one it is kept on.
    follow_active: bool,
    /// A change to a node or to the schema, something to type the name of (of a node, or of the schema), a node to rename.
    edit: Option<(String, xmlcraft_engine::xsd_edit::Change)>,
    global: Option<xmlcraft_engine::xsd_edit::Change>,
    add: Option<(Option<String>, edit::Added)>,
    rename: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Export {
    Svg,
    Documentation,
}

impl XmlCraftApp {
    /// Schema Diagram: show the tool window.
    pub(crate) fn open_schema_diagram(&mut self) {
        self.show_tool(Panel::Schema);
    }

    /// The document the diagram is to be of: the one shown, unless that is one of the documents of the schema of another.
    pub(crate) fn schema_source(&self) -> Option<u64> {
        let active = self.session.active_document()?;
        let kept = self.schema_tool.source.filter(|&s| s != active.id() && self.session.position_of(s).is_some());
        if let Some(source) = kept
            && let Some(path) = active.path()
            && self.schema_tool.shown.as_ref().is_some_and(|s| s.doc == source)
            && let Some(model) = self.schema_tool.model()
            && model.locations.iter().any(|l| same_location(l, path))
        {
            return Some(source);
        }
        Some(active.id())
    }

    /// Ask for the model of `source` when what it is made of changed, and take the answers that arrived.
    pub(crate) fn update_schema_model(&mut self, ctx: &egui::Context, source: u64) {
        let now = ctx.input(|i| i.time);
        for (_, answer) in self.schema_tool.models.poll() {
            if self.schema_tool.requested == Some(answer.key) {
                self.schema_tool.requested = None;
                self.receive_schema_model(source, answer.key, answer.model);
            }
        }
        let Some(index) = self.session.position_of(source) else { return };
        let Some(doc) = self.session.document(index) else { return };
        let Some(analysis) = self.views.get(&source).and_then(|v| v.analysis.as_ref()) else {
            // The first reading of the document is on its way.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        };
        let schema = doc_kind(doc.name(), Some(analysis)) == DocKind::Xsd;
        let mut hints: Vec<(Option<String>, String)> = analysis.schema_hints.iter().map(|h| (h.namespace.clone(), h.location.clone())).collect();
        if hints.is_empty() {
            hints.push((analysis.root_namespace.clone(), String::new()));
        }
        let others: Vec<(String, u64)> = self
            .session
            .documents()
            .iter()
            .filter(|d| d.id() != source)
            .filter_map(|d| d.path().map(|p| (p.to_string_lossy().into_owned(), d.editor().version())))
            .collect();
        let key = model_key(schema.then(|| doc.editor().version()), &hints, None, doc.path(), &others);
        let tool = &mut self.schema_tool;
        let current = tool.shown.as_ref().is_some_and(|s| s.doc == source && s.key == key);
        if current || tool.requested == Some(key) {
            tool.due = None;
            return;
        }
        // A document asked about for the first time is read at once, and so is a change made from the diagram; typing waits for a quiet
        // moment.
        let asked_now = std::mem::take(&mut tool.read_now);
        let first = asked_now || (tool.shown.as_ref().is_none_or(|s| s.doc != source) && tool.requested.is_none());
        match tool.due {
            Some((due, wanted)) if wanted == key && !first => {
                if now < due {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
                    return;
                }
            }
            _ if !first => {
                tool.due = Some((now + DEBOUNCE, key));
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEBOUNCE));
                return;
            }
            _ => {}
        }
        tool.due = None;
        tool.requested = Some(key);
        let open = self.open_documents();
        let Some(doc) = self.session.document(index) else { return };
        self.schema_tool.models.submit(source, key, doc.editor().buffer(), doc.path(), None, open);
        ctx.request_repaint();
    }

    fn receive_schema_model(&mut self, source: u64, key: u64, model: Result<Arc<SchemaModel>, String>) {
        let tool = &mut self.schema_tool;
        let other_document = tool.shown.as_ref().is_none_or(|s| s.doc != source);
        if other_document {
            tool.root = None;
            tool.together = false;
            tool.back.clear();
            tool.state = ViewState::default();
            tool.selected = None;
            tool.place = true;
            tool.zoom = 1.0;
        }
        // Read again with nothing of the schema changed (another file was opened): what is selected stays.
        let unchanged = !other_document && tool.model().zip(model.as_ref().ok()).is_some_and(|(old, new)| old.texts == new.texts);
        tool.shown = Some(Shown { doc: source, key, model });
        tool.drawn = None;
        if !unchanged {
            tool.seen_caret = None;
        }
        let Some(model) = tool.model().cloned() else { return };
        // What a change from the diagram made is selected, followed or not.
        if let Some((location, offset)) = self.schema_tool.select_after.take()
            && let Some(index) = model.locations.iter().position(|l| *l == location || same_location(l, Path::new(&location)))
        {
            self.select_written_at(&model, index, offset);
            self.schema_tool.reveal = true;
        }
        let tool = &mut self.schema_tool;
        if tool.root_id().is_none() {
            // The component of the document's root element, or the schema's own first one.
            let root_name = self.session.position_of(source).and_then(|i| self.session.document(i)).filter(|_| !model.own).and_then(|d| {
                // The root element is near the start: the rest of a large document need not be parsed for it.
                let text = d.editor().text();
                let mut end = text.len().min(MAX_ROOT_BYTES);
                while !text.is_char_boundary(end) {
                    end = end.saturating_sub(1);
                }
                root_element_name(&xmlcraft_syntax::parse(text.get(..end)?).syntax())
            });
            let tool = &mut self.schema_tool;
            tool.root = None;
            if let Some(id) = starting_component(&model, root_name.as_ref()) {
                tool.set_root_id(id, false);
            }
            // A schema of a few global elements opens with all of them.
            let elements = model.set.of_kind(ComponentKind::Element).count();
            if model.own && other_document && (2..=TOGETHER_AT_FIRST).contains(&elements) {
                tool.show_together(false);
            }
        }
    }

    /// Let the diagram follow the caret of the document shown: the element (of a document) or the component (of a schema) it is in.
    fn follow_caret(&mut self, ctx: &egui::Context, source: u64) {
        let Some(model) = self.schema_tool.model().cloned() else { return };
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, offset) = (doc.id(), doc.editor().version(), doc.editor().primary().head());
        if self.schema_tool.seen_caret == Some((id, version, offset)) {
            return;
        }
        if !self.schema_tool.follow {
            self.schema_tool.seen_caret = Some((id, version, offset));
            return;
        }
        let now = ctx.input(|i| i.time);
        match self.schema_tool.caret_due {
            Some(due) if now < due => {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
                return;
            }
            Some(_) => {}
            // Not at once: a caret on its way somewhere is not where it is going.
            None if self.schema_tool.seen_caret.is_some() => {
                self.schema_tool.caret_due = Some(now + FOLLOW_DEBOUNCE);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(FOLLOW_DEBOUNCE));
                return;
            }
            None => {}
        }
        self.schema_tool.caret_due = None;
        self.schema_tool.seen_caret = Some((id, version, offset));
        let own_document = model.own && id == source;
        let schema_document = if own_document { Some(0) } else { doc.path().and_then(|p| model.locations.iter().position(|l| same_location(l, p))) };
        if let Some(index) = schema_document {
            self.select_written_at(&model, index, offset);
        } else if id == source && doc.editor().buffer().len() <= MAX_FOLLOW_BYTES {
            let path = element_path(&doc.editor().text(), offset);
            self.select_in_diagram(&model, &path);
        }
    }

    /// Select what is written at `offset` of the schema document `index`, turning to the component that holds it when it is not in
    /// the diagram.
    fn select_written_at(&mut self, model: &SchemaModel, index: usize, offset: usize) {
        self.ensure_diagram_built(model);
        let tool = &mut self.schema_tool;
        let found = |tool: &SchemaTool| {
            let drawn = tool.drawn.as_ref()?;
            let at = drawn.diagram.node_at(index, offset)?;
            drawn.diagram.node(at).map(|n| n.key.clone())
        };
        let mut key = found(tool);
        if key.is_none()
            && let Some(component) = component_at(model, index, offset)
        {
            tool.set_root_id(component, true);
            self.ensure_diagram_built(model);
            key = found(&self.schema_tool);
        }
        let tool = &mut self.schema_tool;
        if key.is_some() && key != tool.selected {
            tool.selected = key;
            tool.reveal = true;
        }
    }

    /// Select the element of the schema that the path of elements of the document names, opening the way to it.
    fn select_in_diagram(&mut self, model: &SchemaModel, path: &[QName]) {
        let Some(first) = path.first() else { return };
        let Some(component) = model.set.find(xmlcraft_schema_view::Space::Element, first) else { return };
        let tool = &mut self.schema_tool;
        if !(tool.together && tool.roots().contains(&component)) {
            tool.set_root_id(component, true);
        }
        let mut state = tool.state.clone();
        let Some(key) = reveal_path(model, component, &mut state, path) else { return };
        if state != tool.state {
            tool.state = state;
            tool.rebuild(Some(&key));
        }
        if tool.selected.as_ref() != Some(&key) {
            tool.selected = Some(key);
            tool.reveal = true;
        }
    }

    /// Build the diagram (without its layout, which needs the fonts) so that it can be looked in.
    fn ensure_diagram_built(&mut self, model: &SchemaModel) {
        let tool = &mut self.schema_tool;
        if tool.drawn.is_none() {
            let roots = tool.roots();
            if !roots.is_empty() {
                let diagram = build(&model.set, &roots, &tool.state);
                tool.drawn = Some(Drawn { diagram, layout: Layout::default() });
            }
        }
    }

    /// Show where the node `key` is declared, opening its schema document. Whether it is shown now.
    fn jump_to_declaration(&mut self, key: &str, focus: bool) -> bool {
        let Some(model) = self.schema_tool.model().cloned() else { return false };
        let Some(drawn) = &self.schema_tool.drawn else { return false };
        let Some(node) = drawn.diagram.find(key).and_then(|i| drawn.diagram.node(i)) else { return false };
        let Some(place) = node.declaration.clone().or_else(|| node.used_at.clone()) else { return false };
        let Some(index) = self.schema_document_of(&model, &place) else { return false };
        let Some(doc) = self.session.document_mut(index) else { return false };
        doc.editor_mut().break_undo_group();
        doc.editor_mut().set_selection(place.start, place.end);
        let (id, version, head) = (doc.id(), doc.editor().version(), doc.editor().primary().head());
        self.session.set_active(Some(index));
        // The caret was put there from here: the diagram is not to turn to what holds it.
        self.schema_tool.seen_caret = Some((id, version, head));
        if focus {
            self.focus_editor = true;
        }
        true
    }

    /// Ask where the diagram (as SVG) or the documentation of the schema is to be written.
    pub(crate) fn export_schema(&mut self, ctx: &egui::Context, what: Export) {
        let Some(doc) = self.session.active_document() else { return };
        if !doc.language().is_xml() {
            self.status = tl!("Schema diagrams are drawn for XML Schemas and XML documents").to_owned();
            return;
        }
        let stem = doc.path().and_then(Path::file_stem).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "schema".to_owned());
        let directory = doc.path().and_then(Path::parent).map(Path::to_path_buf);
        match what {
            Export::Svg => {
                let shown = self.schema_tool.root.as_ref().filter(|_| !self.schema_tool.together);
                let root = shown.map(|(_, n)| n.local.clone()).unwrap_or(stem);
                self.pick_schema_out(ctx, what, &format!("{root}.svg"), directory);
            }
            Export::Documentation => {
                self.pick_schema_out(ctx, what, &format!("{stem}-documentation.html"), directory);
            }
        }
    }

    /// Write the export to `path` on a thread: the picture of the diagram as shown, or the documentation of the schema.
    pub(crate) fn write_schema_export(&mut self, ctx: &egui::Context, what: Export, path: PathBuf) {
        let Some(source) = self.schema_source() else { return };
        let Some(doc) = self.session.position_of(source).and_then(|i| self.session.document(i)) else { return };
        // The schema already read for this document is used; otherwise the thread reads it.
        let model = self.schema_tool.shown.as_ref().filter(|s| s.doc == source).and_then(|s| s.model.as_ref().ok()).cloned();
        let named = model.as_ref().and(self.schema_tool.root.clone());
        let together = model.is_some() && self.schema_tool.together;
        let state = self.schema_tool.state.clone();
        let theme = if Tokens::get(ctx).dark() { Theme::Dark } else { Theme::Light };
        let text = doc.editor().text();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let title = doc.name().to_owned();
        let open = self.open_documents();
        let network = self.network.clone();
        let target = path.clone();
        let started = self.spawn_http(move || {
            let result = xmlcraft_engine::guard(|| {
                let model = match model {
                    Some(model) => model,
                    None => {
                        let resolver = network.resolver(Arc::new(OpenDocuments::new(open)));
                        Arc::new(load_model(&text, &location, None, &resolver)?)
                    }
                };
                write_export(&model, what, (named.as_ref(), together), &state, theme, &title, &target)
            })
            .unwrap_or_else(Err);
            Outcome::SchemaExport { path: target, result }
        });
        match started {
            Ok(()) => self.status = tl!("Writing…").to_owned(),
            Err(why) => self.status = why,
        }
    }

    /// An export finished.
    pub(crate) fn schema_exported(&mut self, path: &Path, result: Result<(), String>) {
        let file = path.display().to_string();
        match result {
            Ok(()) => self.status = fmt(tl!("Saved {file}"), &[("file", &file)]),
            Err(why) => self.message(tl!("Couldn't write the file"), fmt(tl!("{path}: {error}"), &[("path", &file), ("error", &why)])),
        }
    }
}

/// Whether the schema location `location` is the file at `path`.
pub(crate) fn same_location(location: &str, path: &Path) -> bool {
    let normal = xmlcraft_resolve::normalized(location);
    normal == xmlcraft_resolve::normalized(&path.to_string_lossy())
        || std::fs::canonicalize(location).is_ok_and(|a| std::fs::canonicalize(path).is_ok_and(|b| a == b))
}

fn write_export(
    model: &SchemaModel,
    what: Export,
    (named, together): (Option<&Named>, bool),
    state: &ViewState,
    theme: Theme,
    title: &str,
    target: &Path,
) -> Result<(), String> {
    let text = match what {
        Export::Svg => {
            let (roots, title) = if together {
                (default_roots(&model.set, MAX_TOGETHER), tl!("Content model of the global elements").to_owned())
            } else {
                let id = named
                    .and_then(|(kind, name)| model.set.find(kind.space(), name))
                    .or_else(|| starting_component(model, None))
                    .ok_or_else(|| "the schema declares nothing to draw".to_owned())?;
                let name = model.set.component(id).map(|c| c.name.local.clone()).unwrap_or_default();
                (vec![id], fmt(tl!("Content model of {name}"), &[("name", &name)]))
            };
            to_svg(&build(&model.set, &roots, state), &SvgOptions { theme, title: &title, ..SvgOptions::default() })
        }
        Export::Documentation => documentation(&model.set, &DocOptions { title: Some(title.to_owned()), ..DocOptions::default() }).html,
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        xmlcraft_platform::files::write_file(target, text.as_bytes()).map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (text, target);
        Err("saving files is not available in the browser yet".to_owned())
    }
}

// --- drawing ---------------------------------------------------------------------------------------------------------------------

fn accent(kind: NodeKind, t: &Tokens) -> Color32 {
    let [r, g, b] = layout::accent(kind, t.dark());
    Color32::from_rgb(r, g, b)
}

fn font_of(font: Font, zoom: f32) -> FontId {
    let size = font.size() * zoom;
    match font {
        Font::Title => theme::semibold(size),
        Font::Subtitle | Font::Badge => theme::medium(size),
        Font::Note => theme::regular(size),
    }
}

/// One line of text at `at` (its left middle), ending in "…" when it is wider than `room`.
fn line(painter: &egui::Painter, at: Pos2, room: f32, text: &str, font: FontId, color: Color32, italic: bool) {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: room.max(0.0) + 0.5, max_rows: 1, break_anywhere: true, ..Default::default() };
    if italic {
        for section in &mut job.sections {
            section.format.italics = true;
        }
    }
    let galley = painter.layout_job(job);
    painter.galley(pos2(at.x, at.y - galley.size().y / 2.0), galley, color);
}

/// The outline of a rounded rectangle, for a dashed stroke.
fn rounded_outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    let mut out = Vec::with_capacity(4 * 7 + 1);
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), -90.0f32),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (pos2(rect.left() + r, rect.bottom() - r), 90.0),
        (pos2(rect.left() + r, rect.top() + r), 180.0),
    ];
    for (center, start) in corners {
        for step in 0..=6u8 {
            let angle = (start + f32::from(step) * 15.0).to_radians();
            out.push(center + r * vec2(angle.cos(), angle.sin()));
        }
    }
    if let Some(&first) = out.first() {
        out.push(first);
    }
    out
}

struct Style {
    t: Tokens,
    zoom: f32,
}

impl Style {
    fn line_color(&self) -> Color32 {
        self.t.text_faint.gamma_multiply(if self.t.dark() { 0.65 } else { 0.55 })
    }

    fn node(&self, painter: &egui::Painter, node: &Node, rect: Rect, selected: bool, hovered: bool) {
        let (t, zoom) = (&self.t, self.zoom);
        let pill = is_pill(node.kind);
        let radius = if pill { rect.height() / 2.0 } else { 7.0 * zoom };
        let kind = accent(node.kind, t);
        let border = if node.flags.missing {
            tools_error(t)
        } else if selected {
            t.accent
        } else if hovered {
            t.border.lerp_to_gamma(t.text_muted, 0.6)
        } else {
            t.border.lerp_to_gamma(t.text_muted, 0.18)
        };
        let fill = if selected {
            t.accent_soft
        } else if pill {
            t.hover.lerp_to_gamma(t.card, 0.25)
        } else {
            t.card
        };
        let stroke = Stroke::new(if selected { 1.8 } else { 1.0 }, border);
        let corner = CornerRadius::same(radius.clamp(0.0, 255.0) as u8);
        if node.repeats() && node.kind != NodeKind::Attribute {
            let behind = rect.translate(Vec2::splat(STACK * zoom));
            painter.rect(behind, corner, t.card, Stroke::new(1.0, t.border), StrokeKind::Inside);
        }
        // A soft shadow lifts the boxes off the canvas.
        if !pill {
            painter.rect_filled(rect.translate(vec2(0.0, 1.5 * zoom)), corner, t.page_shadow.gamma_multiply(0.35));
        }
        painter.rect_filled(rect, corner, fill);
        if node.optional() || node.kind == NodeKind::Base {
            let outline = rounded_outline(rect.shrink(0.5), radius);
            painter.extend(egui::Shape::dashed_line(&outline, stroke, 4.5 * zoom.max(0.6), 3.0 * zoom.max(0.6)));
        } else {
            painter.rect_stroke(rect, corner, stroke, StrokeKind::Inside);
        }
        let badge = node.occurrence();
        if pill {
            let mut x = rect.left() + PAD_X * zoom;
            if node.kind.is_compositor() {
                self.glyph(painter, node.kind, pos2(x - 1.0 * zoom, rect.center().y - GLYPH * zoom / 2.0));
                x += (GLYPH + 5.0) * zoom;
            }
            let badge_width = badge.as_deref().map_or(0.0, |b| {
                let galley = painter.layout_no_wrap(b.to_owned(), font_of(Font::Badge, zoom), t.text_muted);
                let width = galley.size().x;
                painter.galley(pos2(rect.right() - PAD_X * zoom - width, rect.center().y - galley.size().y / 2.0), galley, t.text_muted);
                width + 6.0 * zoom
            });
            let room = rect.right() - PAD_X * zoom - badge_width - x;
            line(painter, pos2(x, rect.center().y), room + 2.0, &pill_label(node), font_of(Font::Subtitle, zoom), t.text, false);
            return;
        }
        let bar = Rect::from_min_max(
            pos2(rect.left() + 2.0 * zoom, rect.top() + 5.0 * zoom),
            pos2(rect.left() + (BAR + 1.0) * zoom, rect.bottom() - 5.0 * zoom),
        );
        painter.rect_filled(bar, CornerRadius::same(2), kind);
        let left = rect.left() + (BAR + PAD_X - 1.0) * zoom;
        let room = rect.right() - (PAD_X - 4.0) * zoom - left;
        let mut y = rect.top() + PAD_Y * zoom;
        let title_height = Font::Title.line() * zoom;
        let badge_width = badge.as_deref().map_or(0.0, |b| {
            let color = if node.repeats() { kind } else { t.text_muted };
            let galley = painter.layout_no_wrap(b.to_owned(), font_of(Font::Badge, zoom), color);
            let width = galley.size().x;
            let at = pos2(rect.right() - 8.0 * zoom - width, y + title_height / 2.0 - galley.size().y / 2.0);
            painter.galley(at, galley, color);
            width + 8.0 * zoom
        });
        let title_color = if node.flags.missing {
            tools_error(t)
        } else if node.flags.inherited && node.kind != NodeKind::Base {
            t.text_muted
        } else {
            t.text
        };
        line(
            painter,
            pos2(left, y + title_height / 2.0),
            room - badge_width,
            &node.title(),
            font_of(Font::Title, zoom),
            title_color,
            node.flags.abstract_,
        );
        y += title_height;
        if let Some(sub) = node.subtitle() {
            let height = Font::Subtitle.line() * zoom;
            let color =
                if node.type_component.is_some() || node.kind == NodeKind::ComplexType { accent(NodeKind::ComplexType, t) } else { t.text_muted };
            line(painter, pos2(left, y + height / 2.0), room, &sub, font_of(Font::Subtitle, zoom), color, false);
            y += height;
        }
        if let Some(note) = &node.note {
            let height = Font::Note.line() * zoom;
            line(painter, pos2(left, y + height / 2.0), room, note, font_of(Font::Note, zoom), t.text_muted, false);
        }
    }

    fn glyph(&self, painter: &egui::Painter, kind: NodeKind, at: Pos2) {
        let (lines, dots) = layout::glyph(kind);
        let zoom = self.zoom;
        let color = self.t.text_muted;
        for &(x1, y1, x2, y2) in lines {
            painter.line_segment([at + vec2(x1, y1) * zoom, at + vec2(x2, y2) * zoom], Stroke::new(1.2 * zoom.max(0.7), color));
        }
        for &(x, y, r) in dots {
            painter.circle_filled(at + vec2(x, y) * zoom, r * zoom, color);
        }
    }

    /// The button that opens or closes a node, on its right edge.
    fn handle(&self, painter: &egui::Painter, center: Pos2, open: bool, hovered: bool) {
        let t = &self.t;
        // (Zoomed out it shrinks with its box, or it covers what the box says.)
        let r = HANDLE * self.zoom.max(0.45);
        let fill = if hovered { t.accent_soft } else { t.card };
        let edge = if hovered { t.accent } else { self.line_color() };
        painter.circle(center, r, fill, Stroke::new(1.0, edge));
        let ink = if hovered { t.accent_text } else { t.text };
        let arm = r * 0.5;
        painter.line_segment([center - vec2(arm, 0.0), center + vec2(arm, 0.0)], Stroke::new(1.3, ink));
        if !open {
            painter.line_segment([center - vec2(0.0, arm), center + vec2(0.0, arm)], Stroke::new(1.3, ink));
        }
    }
}

fn tools_error(t: &Tokens) -> Color32 {
    crate::editor_view::SyntaxTokens::for_kind(t.kind).error
}

// --- the panel ---------------------------------------------------------------------------------------------------------------------

/// The body of the Schema panel.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut XmlCraftApp) {
    let bound = tools::bound(app);
    let Some(bound) = bound else {
        kit::tool_body(ui, false, |ui| {
            tools::needs(ui, tl!("No schema to draw"), tl!("Open an XML Schema, or an XML document that names one."));
        });
        return;
    };
    if !bound.xml {
        kit::tool_body(ui, false, |ui| {
            tools::bound_line(ui, &bound.name);
            tools::needs(ui, tl!("This is not XML"), tl!("Schema diagrams are drawn for XML Schemas and XML documents."));
        });
        return;
    }
    let Some(source) = app.schema_source() else { return };
    app.schema_tool.source = Some(source);
    app.update_schema_model(ui.ctx(), source);
    app.follow_caret(ui.ctx(), source);
    let pinned = (source != bound.id)
        .then(|| app.session.position_of(source).and_then(|i| app.session.document(i)).map(|d| d.name().to_owned()).unwrap_or_default());
    let mut asked = Asked::default();
    let tool = &mut app.schema_tool;
    let loading = tool.requested.is_some() || tool.due.is_some();
    let current = tool.shown.as_ref().filter(|s| s.doc == source);
    let failure = current.and_then(|s| s.model.as_ref().err().cloned());
    let has_model = current.is_some_and(|s| s.model.is_ok());
    let name = pinned.clone().unwrap_or_else(|| bound.name.clone());
    kit::tool_body(ui, false, |ui| {
        if !has_model {
            tools::bound_line(ui, &name);
            if let Some(why) = &failure {
                ui.add_space(kit::GAP);
                kit::banner(ui, Tone::Warn, &sentence(why));
                ui.add_space(kit::GAP);
                if kit::pill_sized(ui, kit::PillKind::Secondary, Some("book-open"), tl!("Assign Schema…"), kit::TOOL_CONTROL).clicked() {
                    asked.assign = true;
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Reading the schema…"));
                });
            }
            return;
        }
        toolbar(ui, tool, &name, pinned.is_some(), loading, &mut asked);
        if tool.adding.as_ref().is_some_and(edit::Adding::of_the_schema) {
            edit::name_field(ui, tool, &mut asked);
        }
        ui.add_space(4.0);
        diagram(ui, tool, &mut asked);
    });
    if asked.follow_active {
        app.schema_tool.source = None;
        app.schema_tool.shown = None;
        ui.ctx().request_repaint();
    }
    if let Some((key, focus)) = asked.jump {
        app.jump_to_declaration(&key, focus);
    }
    if let Some((key, what)) = asked.add {
        if key.is_some() {
            app.schema_tool.selected.clone_from(&key);
        }
        app.schema_tool.adding = Some(edit::Adding::new(key, what));
        ui.ctx().request_repaint();
    }
    if let Some(change) = asked.global {
        app.change_schema(&change);
        ui.ctx().request_repaint();
    }
    if let Some((key, change)) = asked.edit {
        app.change_schema_node(&key, &change);
        ui.ctx().request_repaint();
    }
    // Rename is the editor's command, on the declaration.
    if let Some(key) = asked.rename
        && app.jump_to_declaration(&key, false)
    {
        app.execute("xml.rename_element");
    }
    if let Some(export) = asked.export {
        app.export_schema(ui.ctx(), export);
    }
    if asked.assign {
        app.execute("xml.assign_schema");
    }
}

/// The row above the canvas: which component, how deep, how large, and what can be written.
fn toolbar(ui: &mut egui::Ui, tool: &mut SchemaTool, document: &str, pinned: bool, loading: bool, asked: &mut Asked) {
    let t = Tokens::get(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        ui.add_enabled_ui(!tool.back.is_empty(), |ui| {
            if icons::button(ui, "chevron-left", 26.0, false, tl!("Back to the component shown before")).clicked() {
                match tool.back.pop() {
                    Some(Some(named)) => tool.set_root(named, false),
                    Some(None) => tool.show_together(false),
                    None => {}
                }
            }
        });
        picker(ui, tool);
        ui.add_space(8.0);
        let depth = tool.state.depth;
        ui.add_enabled_ui(depth > 1, |ui| {
            if icons::button(ui, "minus", 26.0, false, tl!("Show one level less")).clicked() {
                tool.set_depth(depth.saturating_sub(1));
            }
        });
        let levels = fmt(tl!("Levels: {n}"), &[("n", &depth.to_string())]);
        ui.label(egui::RichText::new(levels).font(theme::medium(12.0)).color(t.text_muted));
        if icons::button(ui, "plus", 26.0, false, tl!("Show one level more")).clicked() {
            tool.set_depth(depth.saturating_add(1));
        }
        ui.add_space(8.0);
        let centre = tool.canvas.size() / 2.0;
        if icons::button(ui, "search", 26.0, false, tl!("Fit the diagram in the panel")).clicked() {
            tool.fit = true;
        }
        let zoom = format!("{:.0} %", tool.zoom * 100.0);
        let response = ui.add(egui::Button::new(egui::RichText::new(&zoom).font(theme::medium(12.0)).color(t.text_muted)).frame(false));
        widgets::name_for_assistive_technology(ui, &response, tl!("Actual size"));
        if response.on_hover_text(tl!("Actual size")).clicked() {
            tool.zoom_by(1.0 / tool.zoom, centre);
        }
        ui.add_space(8.0);
        if kit::toggle_chip(ui, tool.follow, tl!("Follow caret")).clicked() {
            tool.follow = !tool.follow;
            tool.seen_caret = None;
        }
        ui.add_space(8.0);
        // A schema that is the document itself gets new components here.
        if tool.model().is_some_and(|m| m.own) {
            let button = widgets::ghost_button_sized(ui, "plus", tl!("Add to schema"), 26.0);
            egui::Popup::menu(&button).show(|ui| {
                for (label, what) in [(tl!("New element…"), edit::Added::GlobalElement), (tl!("New type…"), edit::Added::Type)] {
                    if ui.button(label).clicked() {
                        asked.add = Some((None, what));
                        ui.close();
                    }
                }
            });
        }
        if widgets::ghost_button_sized(ui, "file-code", tl!("Export SVG…"), 26.0).clicked() {
            asked.export = Some(Export::Svg);
        }
        if widgets::ghost_button_sized(ui, "file-text", tl!("Documentation…"), 26.0).clicked() {
            asked.export = Some(Export::Documentation);
        }
        if loading {
            ui.spinner();
        }
        if pinned {
            let label = fmt(tl!("of {name}"), &[("name", document)]);
            if kit::chip(ui, Tone::Accent, Some("pin"), &label, true).on_hover_text(tl!("Show the diagram of the file shown instead")).clicked() {
                asked.follow_active = true;
            }
        }
    });
    let problems = tool.model().map(|m| m.problems.clone()).unwrap_or_default();
    if let Some(first) = problems.first() {
        let text = if problems.len() > 1 {
            fmt(tl!("The schema has problems: {first} (and {more} more)"), &[("first", first), ("more", &(problems.len() - 1).to_string())])
        } else {
            fmt(tl!("The schema has problems: {first}"), &[("first", first)])
        };
        ui.add(egui::Label::new(egui::RichText::new(text).font(theme::regular(11.5)).color(tools_error(&t))).truncate())
            .on_hover_text(problems.join("\n"));
    }
}

/// The component shown, and the others to choose from.
fn picker(ui: &mut egui::Ui, tool: &mut SchemaTool) {
    let t = Tokens::get(ui.ctx());
    let shown = tool.root.as_ref().filter(|_| !tool.together);
    let current = match shown {
        Some((_, name)) => name.local.clone(),
        None if tool.together => tl!("All global elements").to_owned(),
        None => tl!("Choose a component").to_owned(),
    };
    let kind = shown.map(|(kind, _)| kind.label()).unwrap_or_default();
    let label = egui::RichText::new(&current).font(theme::semibold(12.5)).color(t.text);
    let button = egui::Button::new((label, icons::image("chevron-down", 12.0, t.icon))).min_size(vec2(120.0, 26.0));
    if !kind.is_empty() {
        ui.label(egui::RichText::new(kind).font(theme::regular(11.5)).color(t.text_muted));
    }
    let response = ui.add(button);
    widgets::name_for_assistive_technology(ui, &response, &fmt(tl!("Component shown: {name}"), &[("name", &current)]));
    let Some(model) = tool.model().cloned() else { return };
    let mut chosen = None;
    let mut all = false;
    egui::Popup::menu(&response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_width(280.0);
        let field = ui.add(egui::TextEdit::singleline(&mut tool.filter).hint_text(tl!("Filter components")).desired_width(f32::INFINITY));
        widgets::name_for_assistive_technology(ui, &field, tl!("Filter components"));
        let wanted = tool.filter.to_lowercase();
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            let mut listed = 0usize;
            let mut left = 0usize;
            if wanted.is_empty() && model.set.of_kind(ComponentKind::Element).nth(1).is_some() {
                if ui.selectable_label(tool.together, tl!("All global elements")).clicked() {
                    all = true;
                    ui.close();
                }
                ui.separator();
            }
            for kind in ComponentKind::ALL {
                let mut heading = false;
                for (_, component) in model.set.of_kind(kind) {
                    if !wanted.is_empty() && !component.name.local.to_lowercase().contains(&wanted) {
                        continue;
                    }
                    if listed >= PICKER_ROWS {
                        left += 1;
                        continue;
                    }
                    listed += 1;
                    if !heading {
                        heading = true;
                        ui.label(egui::RichText::new(kind.label().to_uppercase()).font(theme::semibold(10.5)).color(t.text_faint));
                    }
                    let selected = !tool.together && tool.root.as_ref().is_some_and(|(k, n)| *k == kind && *n == component.name);
                    let row = ui.selectable_label(selected, &component.name.local);
                    if row.clicked() {
                        chosen = Some((kind, component.name.clone()));
                        ui.close();
                    }
                }
            }
            if listed == 0 {
                ui.label(egui::RichText::new(tl!("No component matches")).color(t.text_muted));
            }
            if left > 0 {
                ui.label(egui::RichText::new(fmt(tl!("{n} more: filter to see them"), &[("n", &left.to_string())])).color(t.text_muted));
            }
        });
    });
    if all {
        tool.show_together(true);
    }
    if let Some(named) = chosen {
        tool.filter.clear();
        tool.set_root(named, true);
    }
}

/// Build and lay out the diagram when it is not: measured with the fonts it is drawn with.
fn laid_out(ui: &egui::Ui, tool: &mut SchemaTool) {
    let Some(model) = tool.model().cloned() else { return };
    let needs = tool.drawn.as_ref().is_none_or(|d| d.layout.boxes.len() != d.diagram.nodes.len());
    if !needs {
        return;
    }
    let diagram = match tool.drawn.take() {
        Some(drawn) => drawn.diagram,
        None => {
            let roots = tool.roots();
            if roots.is_empty() {
                return;
            }
            build(&model.set, &roots, &tool.state)
        }
    };
    let mut measure = |text: &str, font: Font| widgets::text_width(ui, text, &font_of(font, 1.0));
    let layout = layout::layout(&diagram, &mut measure);
    tool.drawn = Some(Drawn { diagram, layout });
}

/// Where the top of a diagram `height` high goes in a canvas `room` high. One that fits is centred, also when that leaves less than
/// the usual margin: all of it is better seen than any of it cut off. A taller one starts with its root in the middle.
fn top_of(height: f32, room: f32, root_centre: f32) -> f32 {
    if height <= room { (room - height) / 2.0 } else { (room / 2.0 - root_centre).clamp((room - height - MARGIN).min(MARGIN), MARGIN) }
}

/// Put the diagram where it is to be seen: after a change of root, a fit, a node that moved or a selection from elsewhere.
fn place(tool: &mut SchemaTool, canvas: Vec2) {
    let Some(drawn) = &tool.drawn else { return };
    let size = vec2(drawn.layout.width, drawn.layout.height);
    let rect_of = |key: &str| drawn.diagram.find(key).and_then(|i| drawn.layout.boxes.get(i).copied().flatten());
    if let Some((key, at)) = tool.anchor.take()
        && let Some(rect) = rect_of(&key)
    {
        tool.pan = at - vec2(rect.x, rect.y) * tool.zoom;
        tool.place = false;
    }
    if tool.fit {
        tool.fit = false;
        let room = canvas - Vec2::splat(2.0 * MARGIN);
        let zoom = (room.x / size.x.max(1.0)).min(room.y / size.y.max(1.0));
        tool.zoom = if zoom.is_finite() { zoom.clamp(MIN_ZOOM, 1.0) } else { 1.0 };
        tool.place = true;
    }
    if tool.place {
        tool.place = false;
        let scaled = size * tool.zoom;
        let root = drawn.diagram.roots.first().and_then(|&r| drawn.layout.boxes.get(r).copied().flatten());
        let root_centre = root.map_or(0.0, |r| r.center_y()) * tool.zoom;
        tool.pan = vec2(MARGIN, top_of(scaled.y, canvas.y, root_centre));
    }
    if tool.reveal {
        tool.reveal = false;
        if let Some(rect) = tool.selected.as_deref().and_then(rect_of) {
            let lo = vec2(rect.x, rect.y) * tool.zoom + tool.pan;
            let hi = lo + vec2(rect.w, rect.h) * tool.zoom;
            if lo.x < MARGIN || hi.x > canvas.x - MARGIN {
                tool.pan.x += (canvas.x * 0.55 - (lo.x + hi.x) / 2.0).min(MARGIN - lo.x + (rect.x * tool.zoom));
            }
            if lo.y < MARGIN || hi.y > canvas.y - MARGIN {
                tool.pan.y += canvas.y / 2.0 - (lo.y + hi.y) / 2.0;
            }
        }
    }
}

fn canvas(ui: &mut egui::Ui, tool: &mut SchemaTool, asked: &mut Asked, below: f32) {
    let t = Tokens::get(ui.ctx());
    laid_out(ui, tool);
    let size = vec2(ui.available_width(), (ui.available_height() - below).max(60.0));
    let (rect, background) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let background_id = background.id;
    background.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, tl!("Schema diagram")));
    tool.canvas = rect;
    place(tool, rect.size());
    pan_and_zoom(ui, tool, rect, &background);
    // Enter and Space also count as clicks of what has the keyboard: here they are the keys of the tree (`keys`), not a click.
    let typed = ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    if background.clicked() && !typed {
        background.request_focus();
        tool.selected = None;
    }
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(rect, CornerRadius::same(8), t.pasteboard, Stroke::new(1.0, t.divider), StrokeKind::Inside);
    let Some(drawn) = &tool.drawn else {
        line(&painter, rect.center() - vec2(80.0, 0.0), 160.0, tl!("Nothing to draw"), theme::regular(12.5), t.text_muted, false);
        return;
    };
    let style = Style { t, zoom: tool.zoom };
    let origin = rect.min + tool.pan;
    let zoom = tool.zoom;
    let at = |p: (f32, f32)| origin + vec2(p.0, p.1) * zoom;
    for connector in &drawn.layout.connectors {
        let points: Vec<Pos2> = connector.points.iter().map(|&p| at(p)).collect();
        if Rect::from_points(&points).expand(2.0).intersects(rect) {
            let dashed = drawn.diagram.node(connector.child).is_some_and(Node::optional);
            let stroke = Stroke::new(1.2, style.line_color());
            if dashed {
                painter.extend(egui::Shape::dashed_line(&points, stroke, 4.0, 3.0));
            } else {
                painter.add(egui::Shape::line(points, stroke));
            }
        }
    }
    let mut clicked_node: Option<(String, bool)> = None;
    let mut toggled: Option<String> = None;
    let mut focused: Option<egui::Id> = None;
    let mut reached: Option<String> = None;
    let mut dragged = Vec2::ZERO;
    // The node whose menu is asked for or open.
    let mut menu_on: Option<(String, Response)> = None;
    for (index, node) in drawn.diagram.nodes.iter().enumerate() {
        let Some(Some(b)) = drawn.layout.boxes.get(index) else { continue };
        let screen = Rect::from_min_size(at((b.x, b.y)), vec2(b.w, b.h) * zoom);
        if !screen.expand(STACK + HANDLE * 2.0).intersects(rect) {
            continue;
        }
        let visible = screen.intersect(rect);
        let id = background_id.with(&node.key);
        let mut hovered = false;
        let selected = tool.selected.as_deref() == Some(node.key.as_str());
        let mut response: Option<Response> = None;
        if visible.is_positive() {
            let resp = ui.interact(visible, id, Sense::click_and_drag());
            let name = node.accessible_name();
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &name));
            hovered = resp.hovered();
            if resp.dragged() {
                dragged += resp.drag_delta();
            }
            if resp.has_focus() {
                focused = Some(resp.id);
            }
            response = Some(resp);
        }
        style.node(&painter, node, screen, selected, hovered);
        if let Some(resp) = response {
            // Reached with Tab: the node is the one the keys act on.
            if resp.gained_focus() {
                reached = Some(node.key.clone());
            }
            if resp.clicked() && !typed {
                resp.request_focus();
                if node.kind == NodeKind::Attributes {
                    toggled = Some(node.key.clone());
                }
                clicked_node = Some((node.key.clone(), resp.double_clicked()));
            }
            if resp.double_clicked() {
                clicked_node = Some((node.key.clone(), true));
            }
            if resp.secondary_clicked() || resp.context_menu_opened() {
                menu_on = Some((node.key.clone(), resp.clone()));
            }
            if node.documentation.is_some() || !node.details.is_empty() {
                resp.on_hover_ui_at_pointer(|ui| tooltip(ui, node));
            }
        }
        if node.expansion != Expansion::Leaf {
            let center = pos2(screen.right(), screen.center().y);
            let open = node.expansion == Expansion::Open;
            let hit = Rect::from_center_size(center, Vec2::splat((HANDLE * 2.0 + 4.0) * zoom.max(0.7))).intersect(rect);
            let mut over = false;
            if hit.is_positive() {
                let resp = ui.interact(hit, id.with("toggle"), Sense::click());
                let label = if open { tl!("Collapse {name}") } else { tl!("Expand {name}") };
                let label = fmt(label, &[("name", &node.title())]);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                over = resp.hovered() || resp.has_focus();
                if theme::hand(resp).clicked() {
                    toggled = Some(node.key.clone());
                }
            }
            style.handle(&painter, center, open, over);
        }
    }
    if drawn.diagram.truncated {
        let note = tl!("Shortened: the content model is very large. Close what is not needed, or show fewer levels.");
        line(&painter, rect.left_bottom() + vec2(10.0, -12.0), rect.width() - 20.0, note, theme::medium(11.5), t.text_muted, false);
    }
    tool.pan += dragged;
    if reached.is_some() {
        tool.selected = reached;
    }
    keys(ui, tool, asked, background_id, focused);
    if let Some((key, response)) = menu_on {
        tool.selected = Some(key.clone());
        let found = tool.offers_of_selected().unwrap_or_default();
        response.context_menu(|ui| edit::menu(ui, &found, &key, asked));
    }
    if let Some(key) = toggled {
        tool.selected = Some(key.clone());
        tool.toggle(&key);
        ui.ctx().request_repaint();
    }
    if let Some((key, double)) = clicked_node {
        tool.selected = Some(key.clone());
        // The pill that holds the attributes opens them; it is declared nowhere.
        let declared = tool.selected_node().is_some_and(|n| n.declaration.is_some() || n.used_at.is_some());
        if declared {
            asked.jump = Some((key, double));
        }
        ui.ctx().request_repaint();
    }
}

/// The diagram with the inspector of what is selected: beside it where the panel is wide, below it where it is narrow.
fn diagram(ui: &mut egui::Ui, tool: &mut SchemaTool, asked: &mut Asked) {
    let height = ui.available_height();
    if ui.available_width() >= WIDE {
        let width = ui.available_width() - INSPECTOR - ui.spacing().item_spacing.x;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(width, height), column, |ui| canvas(ui, tool, asked, 0.0));
            ui.allocate_ui_with_layout(vec2(INSPECTOR, height), column, |ui| {
                ui.set_width(INSPECTOR);
                egui::ScrollArea::vertical().id_salt("xmlcraft-schema-inspector").show(ui, |ui| inspector(ui, tool, asked));
            });
        });
    } else {
        // Below: the diagram leaves what the inspector took the last time, and no more than half.
        let below = tool.strip_height.min(height / 2.0);
        canvas(ui, tool, asked, below);
        let shown = egui::ScrollArea::vertical().id_salt("xmlcraft-schema-inspector").show(ui, |ui| inspector(ui, tool, asked));
        let used = shown.content_size.y + ui.spacing().item_spacing.y;
        if (used - tool.strip_height).abs() > 0.5 {
            tool.strip_height = used;
            ui.ctx().request_repaint();
        }
    }
}

fn pan_and_zoom(ui: &mut egui::Ui, tool: &mut SchemaTool, rect: Rect, background: &Response) {
    if background.dragged() {
        tool.pan += background.drag_delta();
    }
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let Some(pointer) = pointer.filter(|p| rect.contains(*p)) else { return };
    if !ui.ctx().rect_contains_pointer(ui.layer_id(), rect) {
        return;
    }
    let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
    if zoom != 1.0 {
        tool.zoom_by(zoom, pointer - rect.min);
    } else if scroll != Vec2::ZERO {
        tool.pan += scroll;
        // The wheel is the diagram's here, not a scroll area's around it.
        ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
    }
}

/// The arrow keys walk the tree, Space opens and closes, Enter goes to the declaration, + and - zoom.
fn keys(ui: &mut egui::Ui, tool: &mut SchemaTool, asked: &mut Asked, canvas: egui::Id, node: Option<egui::Id>) {
    let focused = ui.memory(|m| m.focused());
    let Some(focused) = focused.filter(|&f| f == canvas || Some(f) == node) else { return };
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(focused, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() });
    });
    // (Before the arrows of the tree, which would take Alt with them.)
    if let Some(key) = tool.selected.clone() {
        edit::keys(ui, &key, asked);
    }
    let pressed = |ui: &mut egui::Ui, key: egui::Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
    let centre = tool.canvas.size() / 2.0;
    if pressed(ui, egui::Key::Plus) || pressed(ui, egui::Key::Equals) {
        tool.zoom_by(1.2, centre);
    }
    if pressed(ui, egui::Key::Minus) {
        tool.zoom_by(1.0 / 1.2, centre);
    }
    if pressed(ui, egui::Key::Num0) {
        tool.fit = true;
    }
    let Some(drawn) = &tool.drawn else { return };
    let current = tool.selected.as_deref().and_then(|k| drawn.diagram.find(k)).or_else(|| drawn.diagram.roots.first().copied());
    let Some(current) = current else { return };
    let Some(here) = drawn.diagram.node(current) else { return };
    let mut to = None;
    let mut toggle = None;
    if pressed(ui, egui::Key::ArrowLeft) {
        to = here.parent.or(Some(current));
    } else if pressed(ui, egui::Key::ArrowRight) {
        match here.expansion {
            Expansion::Closed => toggle = Some(here.key.clone()),
            Expansion::Open => to = here.children.first().copied(),
            Expansion::Leaf => to = Some(current),
        }
    } else if pressed(ui, egui::Key::ArrowUp) {
        to = Some(neighbour(drawn, current, false));
    } else if pressed(ui, egui::Key::ArrowDown) {
        to = Some(neighbour(drawn, current, true));
    } else if pressed(ui, egui::Key::Space) {
        if here.expansion != Expansion::Leaf {
            toggle = Some(here.key.clone());
        }
    } else if pressed(ui, egui::Key::Enter) {
        asked.jump = Some((here.key.clone(), true));
    }
    let chosen = to.and_then(|i| drawn.diagram.node(i)).map(|n| n.key.clone());
    if let Some(key) = chosen {
        tool.selected = Some(key);
        tool.reveal = true;
        ui.memory_mut(|m| m.request_focus(canvas));
        ui.ctx().request_repaint();
    }
    if let Some(key) = toggle {
        tool.selected = Some(key.clone());
        tool.toggle(&key);
        ui.memory_mut(|m| m.request_focus(canvas));
        ui.ctx().request_repaint();
    }
}

/// The node above or below `current`: its sibling, else the nearest box of the same column.
fn neighbour(drawn: &Drawn, current: usize, down: bool) -> usize {
    let siblings = drawn.diagram.node(current).and_then(|n| n.parent).and_then(|p| drawn.diagram.node(p));
    if let Some(parent) = siblings
        && let Some(at) = parent.children.iter().position(|&c| c == current)
    {
        let next = if down { at.checked_add(1) } else { at.checked_sub(1) };
        if let Some(&found) = next.and_then(|n| parent.children.get(n)) {
            return found;
        }
    }
    let Some(Some(here)) = drawn.layout.boxes.get(current) else { return current };
    drawn
        .layout
        .boxes
        .iter()
        .enumerate()
        .filter_map(|(i, b)| b.map(|b| (i, b)))
        .filter(|(_, b)| (b.x - here.x).abs() < 24.0 && if down { b.y > here.y } else { b.y < here.y })
        .min_by(|(_, a), (_, b)| (a.y - here.y).abs().total_cmp(&(b.y - here.y).abs()))
        .map_or(current, |(i, _)| i)
}

fn tooltip(ui: &mut egui::Ui, node: &Node) {
    let t = Tokens::get(ui.ctx());
    ui.set_max_width(360.0);
    ui.label(egui::RichText::new(node.accessible_name()).font(theme::semibold(12.5)));
    if let Some(doc) = &node.documentation {
        ui.label(egui::RichText::new(doc).font(theme::regular(12.0)));
    }
    for (key, value) in node.details.iter().filter(|(k, _)| *k != "type documentation").take(10) {
        ui.label(egui::RichText::new(format!("{key}: {value}")).font(theme::regular(11.5)).color(t.text_muted));
    }
}

/// `why` (an error's words) with its first letter a capital.
pub(crate) fn sentence(why: &str) -> String {
    let mut letters = why.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The second line under the canvas: the documentation of the node, else what else is known of it.
fn said_of(node: &Node) -> String {
    let said = node
        .documentation
        .clone()
        .unwrap_or_else(|| node.details.iter().filter(|(k, _)| *k != "type").map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(" · "));
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What is said of the selected node, and what can be done with it and with the schema.
fn inspector(ui: &mut egui::Ui, tool: &mut SchemaTool, asked: &mut Asked) {
    let t = Tokens::get(ui.ctx());
    let Some(node) = tool.selected_node().cloned() else {
        ui.add(egui::Label::new(egui::RichText::new(tl!("Select a part of the diagram to see and change it.")).color(t.text_muted)).wrap());
        return;
    };
    let model = tool.model().cloned();
    let root_component = tool.root_id().filter(|_| !tool.together);
    // A node whose component or type is another one can be shown by itself.
    let other = node.component.filter(|c| Some(*c) != root_component).or(node.type_component);
    let other = other.filter(|c| Some(*c) != root_component);
    let mut facts = vec![node.kind.name().to_owned()];
    if let Some(sub) = node.subtitle() {
        facts.push(sub);
    }
    if let Some(occurs) = node.occurrence() {
        facts.push(occurs);
    }
    if let Some(note) = &node.note {
        facts.push(note.clone());
    }
    if let (Some(model), Some(place)) = (&model, &node.declaration)
        && let Some(location) = model.locations.get(place.document).filter(|l| !l.is_empty())
    {
        facts.push(location.rsplit(['/', '\\']).next().unwrap_or(location).to_owned());
    }
    ui.add(egui::Label::new(egui::RichText::new(node.title()).font(theme::semibold(13.0)).color(t.text)).truncate());
    ui.add(egui::Label::new(egui::RichText::new(facts.join(" · ")).font(theme::regular(12.0)).color(t.text_muted)).wrap());
    edit::controls(ui, tool, &node, asked);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if (node.declaration.is_some() || node.used_at.is_some())
            && widgets::ghost_button_sized(ui, "external-link", tl!("Go to declaration"), 24.0).clicked()
        {
            asked.jump = Some((node.key.clone(), true));
        }
        if let Some(other) = other
            && widgets::ghost_button_sized(ui, "list-tree", tl!("Show by itself"), 24.0).clicked()
        {
            tool.set_root_id(other, true);
        }
    });
    let said = said_of(&node);
    if !said.is_empty() {
        let label = egui::Label::new(egui::RichText::new(&said).font(theme::regular(12.0)).color(t.text)).truncate();
        ui.add(label).on_hover_text(&said);
    }
}

#[cfg(test)]
mod tests {
    use super::{MARGIN, top_of};

    #[test]
    fn a_diagram_that_fits_is_shown_whole_however_little_room_is_left_around_it() {
        for height in [1.0, 200.0, 266.0, 275.0] {
            let top = top_of(height, 275.0, 140.0);
            assert!(top >= 0.0 && top + height <= 275.0, "{height}: {top}");
        }
        // A taller one has its root in the middle, and no gap above it or below it.
        assert_eq!(top_of(1000.0, 275.0, 500.0), 137.5 - 500.0);
        assert_eq!(top_of(1000.0, 275.0, 0.0), MARGIN);
        assert_eq!(top_of(1000.0, 275.0, 1000.0), 275.0 - 1000.0 - MARGIN);
    }
}
