//! XSLT back-mapping in the XSLT tab: after a mapped transformation, a click in the result shows the instruction that wrote that
//! place and the source node it was working on, and a click in the stylesheet or the source shows what was written from there.
//! The places are marked in the text of whichever of the documents is shown, for as long as their text is the one mapped.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use xmlcraft_query::{BackMapping, MappedEntry};

use crate::XmlCraftApp;
use crate::i18n::{fmt, tl};
use crate::{kit, widgets};

/// The most characters of a node shown in the card.
const EXCERPT: usize = 40;
/// The most places marked in a document.
const MAX_MARKS: usize = 5_000;

/// A document of a mapped transformation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Role {
    /// The open document it is, when it is open.
    pub id: Option<u64>,
    pub path: Option<PathBuf>,
    pub name: String,
    /// Its text as it was mapped.
    pub text: Arc<str>,
    /// Where each line of the text starts.
    lines: Arc<[usize]>,
}

impl Role {
    pub(crate) fn new(id: Option<u64>, path: Option<PathBuf>, name: String, text: &str) -> Self {
        let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        Self { id, path, name, text: text.into(), lines }
    }

    /// The line `offset` of the text is on, from 1.
    fn line(&self, offset: usize) -> usize {
        self.lines.partition_point(|&start| start <= offset)
    }

    fn is(&self, id: u64, path: Option<&std::path::Path>) -> bool {
        self.id == Some(id) || (path.is_some() && self.path.as_deref() == path)
    }
}

/// Which document of a mapping one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoleKind {
    Result,
    Source,
    Module(usize),
}

/// What is looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    /// A place of the result (an entry of the mapping).
    Entry(usize),
    /// An element of a module of the stylesheet and the entries it wrote.
    Written { module: usize, element: Range<usize>, entries: Vec<usize> },
    /// A node of the source and the entries written while working on it.
    From { node: Range<usize>, entries: Vec<usize> },
    /// A place nothing is known of.
    Nothing(RoleKind),
}

/// What a button of the card asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Instruction(usize),
    Source(Range<usize>),
    Output(Range<usize>),
    Forget,
}

/// The syntax tree of the source, parsed when first asked for. (It is of the source role's text, which never changes: two are equal.)
#[derive(Clone, Debug, Default)]
struct Tree(Option<xmlcraft_syntax::Parse>);

impl PartialEq for Tree {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Tree {}

/// A mapped transformation and what is looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Origins {
    mapping: Arc<BackMapping>,
    result: Role,
    source: Role,
    modules: Vec<Role>,
    focus: Option<Focus>,
    /// The places to mark of the document last asked for, while the focus is the same.
    marked: Option<(RoleKind, Vec<Range<usize>>)>,
    tree: Tree,
    /// The caret last seen in each document of the mapping.
    seen: BTreeMap<u64, usize>,
    /// For each document, the version last compared with the mapped text and whether it was the same.
    current: BTreeMap<u64, (u64, bool)>,
    /// The document whose text was clicked at the last frame.
    pub clicked: Option<u64>,
}

/// Whether `text` is the module's mapped text: the same but for what was blanked to read it (a DOCTYPE, `xsl:decimal-format`).
fn same_text(text: &str, mapped: &str) -> bool {
    text.len() == mapped.len() && text.bytes().zip(mapped.bytes()).all(|(a, b)| a == b || b == b' ')
}

/// The end of the start tag that begins at `from` (the `>` outside quotes).
fn start_tag_end(text: &str, from: usize) -> usize {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate().skip(from) {
        match (quote, b) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return i + 1,
            _ => {}
        }
    }
    text.len()
}

/// What shows of a node of `text` in one line: an element's start tag, or the text, cut.
fn excerpt(text: &str, range: &Range<usize>) -> String {
    let Some(node) = text.get(range.clone()) else { return String::new() };
    let shown = if node.starts_with('<') { node.get(..start_tag_end(node, 0)).unwrap_or(node) } else { node };
    // (Only the beginning is shown: not the whole of a long text is gone through.)
    let shown = shown.char_indices().nth(4 * EXCERPT).map_or(shown, |(cut, _)| shown.get(..cut).unwrap_or(shown));
    let line: String = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(EXCERPT) {
        Some((cut, _)) => format!("{}…", line.get(..cut).unwrap_or_default()),
        None => line,
    }
}

/// The ranges sorted, those inside another left out and the overlapping ones joined.
fn outermost(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    ranges.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start < last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
        if out.len() >= MAX_MARKS {
            break;
        }
    }
    out
}

impl Origins {
    /// A new mapping: `result` is the document just opened with its text; `modules` the stylesheet's modules in the order of the
    /// mapping (the stylesheet first).
    pub(crate) fn new(mapping: Arc<BackMapping>, result: Role, source: Role, modules: Vec<Role>) -> Self {
        Self {
            mapping,
            result,
            source,
            modules,
            focus: None,
            marked: None,
            tree: Tree::default(),
            seen: BTreeMap::new(),
            current: BTreeMap::new(),
            clicked: None,
        }
    }

    fn role(&self, kind: RoleKind) -> Option<&Role> {
        match kind {
            RoleKind::Result => Some(&self.result),
            RoleKind::Source => Some(&self.source),
            RoleKind::Module(i) => self.modules.get(i),
        }
    }

    fn role_mut(&mut self, kind: RoleKind) -> Option<&mut Role> {
        match kind {
            RoleKind::Result => Some(&mut self.result),
            RoleKind::Source => Some(&mut self.source),
            RoleKind::Module(i) => self.modules.get_mut(i),
        }
    }

    /// Which document of the mapping the open document `id` (at `path`) is.
    pub(crate) fn kind_of(&self, id: u64, path: Option<&std::path::Path>) -> Option<RoleKind> {
        if self.result.is(id, path) {
            return Some(RoleKind::Result);
        }
        if self.source.is(id, path) {
            return Some(RoleKind::Source);
        }
        self.modules.iter().position(|m| m.is(id, path)).map(RoleKind::Module)
    }

    /// Whether the open document `id` at `version` still has the text that was mapped.
    pub(crate) fn is_current(&mut self, kind: RoleKind, id: u64, version: u64, text: impl FnOnce() -> String) -> bool {
        if let Some(&(seen, same)) = self.current.get(&id)
            && seen == version
        {
            return same;
        }
        let same = self.role(kind).is_some_and(|role| match kind {
            RoleKind::Module(_) => same_text(&text(), &role.text),
            _ => *text() == *role.text,
        });
        self.current.insert(id, (version, same));
        same
    }

    /// Note where the caret of a document of the mapping is: when it moved, or the text was clicked, look at what is there.
    pub(crate) fn observe(&mut self, kind: RoleKind, id: u64, caret: usize) {
        if let Some(role) = self.role_mut(kind) {
            role.id = Some(id);
        }
        let clicked = self.clicked == Some(id);
        if clicked {
            self.clicked = None;
        }
        let moved = self.seen.insert(id, caret).is_some_and(|before| before != caret);
        if moved || clicked {
            self.focus = Some(self.look(kind, caret));
            self.marked = None;
        }
    }

    /// The caret of `id` was put at `caret` by the card: not a new look.
    fn put(&mut self, id: u64, caret: usize) {
        self.seen.insert(id, caret);
    }

    fn look(&mut self, kind: RoleKind, caret: usize) -> Focus {
        let found = match kind {
            RoleKind::Result => {
                let at = |offset| self.mapping.entry_at(offset);
                // (A caret at the end of a place is in it for a person.)
                at(caret).or_else(|| caret.checked_sub(1).and_then(at)).map(Focus::Entry)
            }
            RoleKind::Module(module) => self.mapping.written_by(module, caret).map(|(element, entries)| Focus::Written { module, element, entries }),
            RoleKind::Source => {
                let parsed = self.tree.0.get_or_insert_with(|| xmlcraft_syntax::parse(&self.source.text));
                self.mapping.written_from(&parsed.syntax(), caret).map(|(node, entries)| Focus::From { node, entries })
            }
        };
        found.unwrap_or(Focus::Nothing(kind))
    }

    fn entry(&self, k: usize) -> Option<&MappedEntry> {
        self.mapping.entries.get(k)
    }

    /// The source node is the document node: everything, which is not worth marking.
    fn is_whole_source(&self, range: &Range<usize>) -> bool {
        range.start == 0 && range.end >= self.source.text.len()
    }

    /// The start tags of the instructions of module `module` that wrote these entries.
    fn start_tags(&self, entries: &[usize], module: usize) -> Vec<Range<usize>> {
        entries
            .iter()
            .filter_map(|&k| self.entry(k)?.instruction)
            .filter_map(|i| self.mapping.instructions.get(i))
            .filter(|i| i.module == Some(module))
            .map(|i| i.start_tag.clone())
            .collect()
    }

    /// The places to mark in a document of the mapping.
    pub(crate) fn marks(&mut self, kind: RoleKind) -> Vec<Range<usize>> {
        if let Some((_, marked)) = self.marked.as_ref().filter(|(of, _)| *of == kind) {
            return marked.clone();
        }
        let marked = self.work_out_marks(kind);
        self.marked = Some((kind, marked.clone()));
        marked
    }

    fn work_out_marks(&self, kind: RoleKind) -> Vec<Range<usize>> {
        let outputs = |entries: &[usize]| entries.iter().filter_map(|&k| Some(self.entry(k)?.output.clone())).collect::<Vec<_>>();
        let found = match (&self.focus, kind) {
            (Some(Focus::Entry(k)), RoleKind::Result) => outputs(&[*k]),
            (Some(Focus::Entry(k)), RoleKind::Module(m)) => self.start_tags(&[*k], m),
            (Some(Focus::Entry(k)), RoleKind::Source) => {
                self.entry(*k).and_then(|e| e.source.clone()).filter(|s| !self.is_whole_source(s)).into_iter().collect()
            }
            (Some(Focus::Written { entries, .. }), RoleKind::Result) => outputs(entries),
            (Some(Focus::Written { module, element, .. }), RoleKind::Module(m)) if *module == m => {
                let text = self.modules.get(m).map_or("", |r| &r.text);
                std::iter::once(element.start..start_tag_end(text, element.start).min(element.end)).collect()
            }
            (Some(Focus::Written { entries, .. }), RoleKind::Source) => {
                entries.iter().filter_map(|&k| self.entry(k)?.source.clone()).filter(|s| !self.is_whole_source(s)).collect()
            }
            (Some(Focus::From { entries, .. }), RoleKind::Result) => outputs(entries),
            (Some(Focus::From { entries, .. }), RoleKind::Module(m)) => self.start_tags(entries, m),
            (Some(Focus::From { node, .. }), RoleKind::Source) => std::iter::once(node.clone()).collect(),
            _ => Vec::new(),
        };
        outermost(found)
    }
}

/// One line of the card: what, where, and a button that goes there.
fn row(ui: &mut egui::Ui, what: &str, shown: &str, place: &str, button: Option<(&str, Ask)>, ask: &mut Option<Ask>) {
    let t = crate::theme::Tokens::get(ui.ctx());
    ui.add_space(6.0);
    ui.label(egui::RichText::new(what).font(crate::theme::medium(11.0)).color(t.text_muted));
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some((name, wanted)) = button {
                let r = ui.button(tl!("Show"));
                widgets::name_for_assistive_technology(ui, &r, name);
                if r.clicked() {
                    *ask = Some(wanted);
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(shown).font(crate::theme::mono(12.0)).color(t.text)).truncate()).on_hover_text(shown);
                    if !place.is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(place).font(crate::theme::regular(11.0)).color(t.text_faint)).truncate());
                    }
                });
            });
        });
    });
}

fn place(role: &Role, offset: usize) -> String {
    fmt(tl!("{name}, line {line}"), &[("name", &role.name), ("line", &role.line(offset).to_string())])
}

/// The card at the top of the XSLT tab. `stale`: the document shown is one of the mapping but its text changed.
pub(crate) fn card(ui: &mut egui::Ui, origins: &Origins, stale: bool) -> Option<Ask> {
    let mut ask = None;
    kit::card(ui, false, |ui| {
        let t = crate::theme::Tokens::get(ui.ctx());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(tl!("Where it came from")).font(crate::theme::semibold(12.5)).color(t.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui.button(tl!("Forget"));
                widgets::name_for_assistive_technology(ui, &r, tl!("Forget where the result came from"));
                if r.clicked() {
                    ask = Some(Ask::Forget);
                }
            });
        });
        if stale {
            kit::help(ui, tl!("This document was changed since the transformation: transform again to follow it."));
            return;
        }
        match &origins.focus {
            None => kit::help(
                ui,
                tl!(
                    "Click in the result to see the instruction and the source behind a place, or in the stylesheet or the source to see what was written from there."
                ),
            ),
            Some(Focus::Entry(k)) => entry_rows(ui, origins, *k, &mut ask),
            Some(Focus::Written { module, element, entries }) => {
                let Some(role) = origins.modules.get(*module) else { return };
                let count = entries.len().to_string();
                let first = entries.first().and_then(|&k| origins.entry(k)).map(|e| e.output.clone());
                let button = first.map(|o| (tl!("Show the first place in the result"), Ask::Output(o)));
                row(ui, tl!("In the stylesheet"), &excerpt(&role.text, element), &place(role, element.start), None, &mut ask);
                let said = if entries.is_empty() {
                    tl!("Nothing: it wrote no place of the result itself.").to_owned()
                } else {
                    fmt(tl!("Places written: {count}"), &[("count", &count)])
                };
                row(ui, tl!("In the result"), &said, "", button, &mut ask);
            }
            Some(Focus::From { node, entries }) => {
                let count = entries.len().to_string();
                let first = entries.first().and_then(|&k| origins.entry(k)).map(|e| e.output.clone());
                let button = first.map(|o| (tl!("Show the first place in the result"), Ask::Output(o)));
                let source = &origins.source;
                row(ui, tl!("Working on"), &excerpt(&source.text, node), &place(source, node.start), None, &mut ask);
                row(ui, tl!("In the result"), &fmt(tl!("Places written: {count}"), &[("count", &count)]), "", button, &mut ask);
            }
            Some(Focus::Nothing(kind)) => kit::help(
                ui,
                match kind {
                    RoleKind::Result => tl!("Nothing is known of this place: the serializer wrote it, or it is not mapped."),
                    RoleKind::Module(_) => tl!("Nothing is known of this part of the stylesheet."),
                    RoleKind::Source => tl!("Nothing was written from here."),
                },
            ),
        }
        for note in &origins.mapping.unmapped {
            kit::help(ui, note);
        }
        if origins.mapping.truncated {
            kit::help(ui, tl!("The result has more places than are mapped."));
        }
    });
    ask
}

fn entry_rows(ui: &mut egui::Ui, origins: &Origins, k: usize, ask: &mut Option<Ask>) {
    let Some(entry) = origins.entry(k) else { return };
    let result = &origins.result;
    row(ui, tl!("In the result"), &excerpt(&result.text, &entry.output), &place(result, entry.output.start), None, ask);
    match entry.instruction.and_then(|i| origins.mapping.instructions.get(i).map(|x| (i, x))) {
        Some((i, instruction)) => {
            let module = instruction.module.and_then(|m| origins.modules.get(m));
            let (where_, button) = match module {
                Some(m) => (place(m, instruction.start_tag.start), Some((tl!("Show the instruction"), Ask::Instruction(i)))),
                None => (tl!("what the engine does where no template matches").to_owned(), None),
            };
            row(ui, tl!("Written by"), &instruction.label, &where_, button, ask);
        }
        None => row(ui, tl!("Written by"), tl!("not known"), "", None, ask),
    }
    match &entry.source {
        Some(source) if origins.is_whole_source(source) => {
            row(ui, tl!("From"), tl!("the whole document"), &origins.source.name, None, ask);
        }
        Some(source) => {
            let role = &origins.source;
            let button = Some((tl!("Show the source node"), Ask::Source(source.clone())));
            row(ui, tl!("From"), &excerpt(&role.text, source), &place(role, source.start), button, ask);
        }
        None => row(ui, tl!("From"), tl!("not known"), "", None, ask),
    }
    if entry.indirect {
        kit::help(ui, tl!("Found through a node built earlier (a temporary tree)."));
    }
    if entry.from_values {
        kit::help(ui, tl!("Text made of values: the instruction put them there."));
    }
}

impl XmlCraftApp {
    /// Whether the document shown is one of the mapped transformation whose text was changed since.
    pub(crate) fn origins_stale(&mut self) -> bool {
        let Some(origins) = self.query.origins_mut() else { return false };
        let Some(doc) = self.session.active_document() else { return false };
        let (id, version) = (doc.id(), doc.editor().version());
        match origins.kind_of(id, doc.path()) {
            Some(kind) => !origins.is_current(kind, id, version, || doc.editor().text()),
            None => false,
        }
    }

    /// Whether the document shown is one of the mapped transformation.
    pub(crate) fn origins_include_shown(&self) -> bool {
        let Some(origins) = self.query.origins() else { return false };
        self.session.active_document().is_some_and(|d| origins.kind_of(d.id(), d.path()).is_some())
    }

    /// What a button of the card asked for.
    pub(crate) fn origins_act(&mut self, ask: Ask) {
        let Some(origins) = self.query.origins() else { return };
        let (kind, range) = match &ask {
            Ask::Forget => {
                self.query.forget_origins();
                return;
            }
            Ask::Instruction(i) => {
                let Some(instruction) = origins.mapping.instructions.get(*i) else { return };
                let Some(module) = instruction.module else { return };
                (RoleKind::Module(module), instruction.start_tag.clone())
            }
            Ask::Source(range) => {
                let text = &origins.source.text;
                // (An element is shown by its start tag, so that the view does not run to its end.)
                let shown = match text.get(range.clone()) {
                    Some(node) if node.starts_with('<') => range.start..range.start + start_tag_end(node, 0),
                    _ => range.clone(),
                };
                (RoleKind::Source, shown)
            }
            Ask::Output(range) => (RoleKind::Result, range.start..range.start),
        };
        let Some(role) = origins.role(kind) else { return };
        let (id, path) = (role.id, role.path.clone());
        let open = id.filter(|&id| self.session.position_of(id).is_some()).or_else(|| {
            let path = path?;
            if self.open_path(&path) { self.session.active_document().map(|d| d.id()) } else { None }
        });
        let Some(id) = open else {
            self.status = tl!("That document is gone.").to_owned();
            return;
        };
        if let Some(origins) = self.query.origins_mut() {
            if let Some(role) = origins.role_mut(kind) {
                role.id = Some(id);
            }
            origins.put(id, range.end);
        }
        self.jump_in(id, range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_the_mapped_one_when_only_blanked_bytes_differ() {
        assert!(same_text("<!DOCTYPE a><a/>", "            <a/>"));
        assert!(same_text("<a/>", "<a/>"));
        assert!(!same_text("<b/>", "<a/>"));
        assert!(!same_text("<a/> ", "<a/>"));
    }

    #[test]
    fn marks_are_the_outermost_of_the_places() {
        assert_eq!(outermost(vec![5..9, 0..4, 1..2, 3..6, 20..20, 12..13]), [0..9, 12..13]);
    }

    #[test]
    fn a_node_shows_as_one_line() {
        let text = "<a x=\">\"\n  y=\"2\">inner</a>";
        assert_eq!(excerpt(text, &(0..text.len())), "<a x=\">\" y=\"2\">");
        assert_eq!(excerpt("abc", &(0..3)), "abc");
        assert_eq!(excerpt(&"é".repeat(50), &(0..100)).chars().count(), EXCERPT + 1);
        let role = Role::new(None, None, "a".to_owned(), "a\nb\nc");
        assert_eq!([role.line(0), role.line(1), role.line(2), role.line(4), role.line(99)], [1, 1, 2, 3, 3]);
    }
}
