//! XSLT back-mapping: for the places of a result, which stylesheet instruction wrote them and which source node it was working
//! on, so that a person can click in the output and see both, and the other way round.
//!
//! The stylesheet is compiled with marks ([`xee_xslt_compiler::compile_stylesheet_mapped`]): each instruction, template body,
//! stylesheet function and attribute of an attribute set of every module is between two marks, and before each node it constructs
//! a context mark reads the context item. A hook ([`Recorder`]) follows the marks and notes, for each node the run makes, the
//! innermost instruction running and the source node it was working on; the engine tells it when a node is copied or text nodes
//! are merged, and the note follows the node into the result tree. The written result is then read with XmlCraft's own parsers
//! and walked beside that tree, which gives each node its place in the text.
//!
//! **An origin is never guessed.** A place nothing is known of has no entry, and what cannot be told apart is left out: results
//! written with character maps, the `xsl:result-document`s (only the principal result is mapped), the white space and
//! declarations the serializer adds.

use std::collections::HashMap;
use std::ops::Range;

use rowan::NodeOrToken;
use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::hook::{At, Hook};
use xee_interpreter::interpreter::instruction::Instruction;
use xee_interpreter::sequence::Item;
use xee_interpreter::stack;
use xee_xslt_compiler::markers::{Mark, decode};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode};
use xot::{SpanInfoKey, Xot};

use crate::source_map::SourceMap;
use crate::xslt::{
    Marks, Messages, Param, TransformError, Transformed, XSLT_NAMESPACE, compile_with_marks, execute_with, finish_with, load, parameters,
    read_document,
};
use crate::xslt_files::{Sources, run_files};
use crate::xslt_map::{element_label, start_tag_end};
use crate::xslt_output::Method;

/// The most entries of a mapping.
pub const MAX_MAPPED_ENTRIES: usize = 100_000;
/// The most nodes of a run an origin is noted for.
const MAX_RECORDS: usize = 2_000_000;
/// The most nodes of the source document that are placed.
const MAX_SOURCE_NODES: usize = 1_000_000;
/// The most items of one instruction's value that are looked at for source nodes.
const MAX_SELECTED_ITEMS: usize = 100_000;
/// The most pieces of one merged text node.
const MAX_PARTS: usize = 10_000;

/// What a place of the result is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappedKind {
    Element,
    Attribute,
    Text,
    Comment,
    ProcessingInstruction,
}

/// One place of the result and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedEntry {
    /// The bytes of the result's text.
    pub output: Range<usize>,
    pub kind: MappedKind,
    /// The instruction that wrote it (an index into [`BackMapping::instructions`]); none when it is not known.
    pub instruction: Option<usize>,
    /// The bytes of the source document's node the instruction was working on (its context node); none when it is not known.
    pub source: Option<Range<usize>>,
    /// The source node was found through a node built earlier (a temporary tree), not the context node itself.
    pub indirect: bool,
    /// Text made of atomic values: the instruction is the one that put the values into the tree.
    pub from_values: bool,
}

/// An instruction of the stylesheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedInstruction {
    /// The module it is in (an index into [`BackMapping::modules`]); none for a built-in rule.
    pub module: Option<usize>,
    /// `xsl:value-of select="name"`, `<td>`, or `built-in template rule`.
    pub label: String,
    /// Its start tag in the module (bytes).
    pub start_tag: Range<usize>,
    /// The whole element (bytes).
    pub element: Range<usize>,
    /// One of the engine's built-in template rules (XSLT 3.0 §6.7).
    pub builtin: bool,
}

/// A module of the stylesheet, as it was read (a DOCTYPE and `xsl:decimal-format`s blanked, so that places are unchanged).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedModule {
    /// Where it is (empty when the stylesheet given has no location).
    pub location: String,
    pub text: String,
}

/// A transformation and where the places of its result came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackMapping {
    pub result: Transformed,
    /// The modules, the stylesheet given first.
    pub modules: Vec<MappedModule>,
    pub instructions: Vec<MappedInstruction>,
    /// In the order of the result's text (an element before what it holds).
    pub entries: Vec<MappedEntry>,
    /// There are more places than the limit, or more nodes than are noted.
    pub truncated: bool,
    /// Why places are missing, when some or all are.
    pub unmapped: Vec<String>,
}

impl BackMapping {
    /// The innermost entry whose place holds `offset` of the result.
    pub fn entry_at(&self, offset: usize) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .take_while(|(_, e)| e.output.start <= offset)
            .filter(|(_, e)| offset < e.output.end)
            .min_by_key(|(_, e)| e.output.len())
            .map(|(i, _)| i)
    }

    /// The entries written by the instructions of the innermost element of module `module` that holds `offset`, and that
    /// element's place: what this part of the stylesheet itself wrote (not what templates it applies wrote).
    pub fn written_by(&self, module: usize, offset: usize) -> Option<(Range<usize>, Vec<usize>)> {
        let text = &self.modules.get(module)?.text;
        let element = element_range(&innermost_node(&xmlcraft_syntax::parse(text).syntax(), offset, false)?);
        let entries = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.instruction
                    .and_then(|i| self.instructions.get(i))
                    .is_some_and(|i| i.module == Some(module) && i.element.start >= element.start && i.element.end <= element.end)
            })
            .map(|(k, _)| k)
            .collect();
        Some((element, entries))
    }

    /// The entries written while working on the innermost node (element or attribute) of the source that holds `offset`, and on
    /// what is in it: when nothing was written from that node, its nearest ancestor something was. The place is the node used.
    /// `root`: the source document's syntax tree (of the text that was transformed).
    pub fn written_from(&self, root: &SyntaxNode, offset: usize) -> Option<(Range<usize>, Vec<usize>)> {
        let mut node = innermost_node(root, offset, true);
        while let Some(found) = node {
            if matches!(found.kind(), SyntaxKind::Element | SyntaxKind::Attribute) {
                let range = element_range(&found);
                let entries: Vec<usize> = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.source.as_ref().is_some_and(|s| s.start >= range.start && s.end <= range.end))
                    .map(|(k, _)| k)
                    .collect();
                if !entries.is_empty() {
                    return Some((range, entries));
                }
            }
            node = found.parent();
        }
        None
    }
}

fn element_range(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

/// The innermost element (or, with `attributes`, attribute) node of a tree that holds `offset`.
fn innermost_node(root: &SyntaxNode, offset: usize, attributes: bool) -> Option<SyntaxNode> {
    let mut at = root.clone();
    let mut found = None;
    loop {
        let next = at.children().find(|c| element_range(c).contains(&offset));
        let Some(next) = next else { return found };
        if next.kind() == SyntaxKind::Element || (attributes && next.kind() == SyntaxKind::Attribute) {
            found = Some(next.clone());
        }
        at = next;
    }
}

/// Apply the stylesheet `xslt` to `xml` as [`crate::transform_from`] does and say where the places of the result came from, at
/// most `max_entries` of them ([`MAX_MAPPED_ENTRIES`] at most).
pub fn transform_mapped(xml: &str, xslt: &str, params: &[Param], sources: &Sources, max_entries: usize) -> Result<BackMapping, TransformError> {
    if params.len() > crate::xslt::MAX_PARAMS {
        return Err(TransformError { message: format!("at most {} parameters are passed", crate::xslt::MAX_PARAMS) });
    }
    let max = max_entries.min(MAX_MAPPED_ENTRIES);
    // (The engine is early: it can panic on input it does not expect, so a panic is an error here, not a crash.)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_mapped(xml, xslt, params, sources, max))) {
        Ok(done) => done,
        Err(_) => Err(TransformError {
            message: "the XSLT engine stopped on this input (it does not implement everything of XSLT); nothing was produced".to_owned(),
        }),
    }
}

fn run_mapped(xml: &str, xslt: &str, params: &[Param], sources: &Sources, max: usize) -> Result<BackMapping, TransformError> {
    let compiled = compile_with_marks(load(xslt, sources)?, Marks::Mapped)?;
    let stylesheet = &compiled.stylesheet;
    let given = parameters(stylesheet.modules().into_iter().map(|(_, text, _)| text), params)?;
    let mut xot = Xot::new();
    let root = read_document(&mut xot, xml)?;
    let mut recorder = Recorder { source: source_places(&xot, root, &SourceMap::of(xml)), ..Recorder::default() };
    compiled.declared.strip(&mut xot, root);
    let mut messages = Messages::default();
    let files = run_files(sources, root, &compiled.declared);
    let sequence = execute_with(&mut xot, root, &compiled.program, files, &given.values, Some(&mut recorder), &mut messages)
        .map_err(|e| TransformError { message: messages.told_with(e.message) })?;
    // (What is copied from here on is copied to make the result's document, not by an instruction.)
    recorder.finishing();
    let (result, (document, mapped_characters)) = finish_with(&sequence, &mut xot, &compiled.declared, messages, Some(&mut recorder))?;
    let modules: Vec<MappedModule> =
        stylesheet.units().into_iter().map(|(location, text)| MappedModule { location: location.to_owned(), text: text.to_owned() }).collect();
    let mut out = Writer {
        xot: &xot,
        records: &recorder.records,
        resolver: Resolver::new(&modules, stylesheet.mark_bases(), stylesheet.built_in_base()),
        entries: Vec::new(),
        max,
        truncated: recorder.full || recorder.cut,
        unmapped: Vec::new(),
        broken: false,
    };
    if mapped_characters {
        out.unmapped.push("the stylesheet uses character maps: the result is not mapped".to_owned());
    } else if !result.text.is_empty() {
        match result.method {
            Method::Text => out.text_method(document, &result.text),
            Method::Html => out.html(document, &result.text),
            Method::Xml | Method::Xhtml => out.xml(document, &result.text),
        }
    }
    if !result.documents.is_empty() {
        out.unmapped.push("the documents of xsl:result-document are not mapped".to_owned());
    }
    let Writer { resolver, entries, truncated, unmapped, .. } = out;
    let instructions = resolver.instructions;
    Ok(BackMapping { result, modules, instructions, entries, truncated, unmapped })
}

/// The places of the nodes of the source document, by node: walked as [`SourceMap`] numbers them.
fn source_places(xot: &Xot, root: xot::Node, map: &SourceMap) -> HashMap<xot::Node, (usize, usize)> {
    let mut places = HashMap::new();
    let mut todo: Vec<(xot::Node, String, usize)> = vec![(root, String::new(), 0)];
    while let Some((node, key, depth)) = todo.pop() {
        if places.len() >= MAX_SOURCE_NODES {
            break;
        }
        if let Some(place) = map.place(&key) {
            places.insert(node, (place.start, place.end));
        }
        if depth > 256 {
            continue;
        }
        let step = |n: &str| if key.is_empty() { n.to_owned() } else { format!("{key}/{n}") };
        for (i, attribute) in xot.attribute_nodes(node).enumerate() {
            if let Some(place) = map.place(&step(&format!("@{i}"))) {
                places.insert(attribute, (place.start, place.end));
            }
        }
        for (i, child) in xot.children(node).enumerate() {
            todo.push((child, step(&i.to_string()), depth.saturating_add(1)));
        }
    }
    places
}

/// Where a node came from.
#[derive(Clone, Copy, Debug, Default)]
struct Origin {
    /// The mark offset of the instruction.
    code: Option<usize>,
    /// The place of the source node in the source document.
    source: Option<(usize, usize)>,
    indirect: bool,
    values: bool,
}

/// The note on a node: for a text node merged from several, its pieces.
#[derive(Clone, Debug, Default)]
struct Record {
    origin: Option<Origin>,
    /// The bytes of each piece of a merged text and where it came from.
    parts: Vec<(usize, Option<Origin>)>,
}

/// An instruction running: its frame, its function, the instructions of the function it covers and when it started.
#[derive(Clone, Copy, Debug)]
struct Running {
    depth: usize,
    function: usize,
    enter: usize,
    exit: usize,
    code: usize,
    started: u64,
}

/// The hook that notes where the nodes of a run come from.
#[derive(Default)]
struct Recorder {
    source: HashMap<xot::Node, (usize, usize)>,
    records: HashMap<xot::Node, Record>,
    /// The instruction whose value a source node was last part of (the innermost), and when: what wrote it when the node is
    /// copied into the result by the instruction around it.
    selected: HashMap<xot::Node, (usize, u64)>,
    running: Vec<Running>,
    /// For each function looked at, the exit mark of each enter mark, by their instruction.
    exits: HashMap<usize, HashMap<usize, usize>>,
    /// The context node read by a context mark, at this frame depth.
    context: Option<(usize, xot::Node)>,
    depth: usize,
    /// The instruction running copies nodes into a tree itself (appending, or the result's normalization), rather than being
    /// asked to copy.
    implicit: bool,
    clock: u64,
    /// As many nodes are noted as may be: the rest of the run is not followed.
    full: bool,
    /// A text merged from too many pieces to tell apart was left out.
    cut: bool,
}

/// The exit mark of each enter mark of a function, by instruction. (The marks nest, as the elements they are of do.)
fn exit_table(program: &Program, function: usize) -> HashMap<usize, usize> {
    let mut table = HashMap::new();
    let Some(f) = program.functions.get(function) else { return table };
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut previous = None;
    for (ip, span) in f.spans.iter().enumerate() {
        let range = span.range();
        if previous.as_ref() == Some(&range) {
            continue;
        }
        previous = Some(range.clone());
        match decode(range) {
            Some((Mark::Enter, code)) => open.push((ip, code)),
            Some((Mark::Exit, code)) => {
                while let Some((enter, entered)) = open.pop() {
                    if entered == code {
                        table.insert(enter, ip);
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    table
}

impl Recorder {
    fn finishing(&mut self) {
        self.running.clear();
        self.context = None;
        self.implicit = true;
    }

    fn current(&self) -> Option<usize> {
        self.running.last().map(|r| r.code)
    }

    /// The source node an instruction working on `node` is working on: the node itself when it is in the source document, else
    /// what a node built earlier was built from.
    fn source_of(&self, node: xot::Node) -> (Option<(usize, usize)>, bool) {
        if let Some(&place) = self.source.get(&node) {
            return (Some(place), false);
        }
        let earlier = self.records.get(&node).and_then(|r| r.origin).and_then(|o| o.source);
        (earlier, earlier.is_some())
    }

    fn note(&mut self, node: xot::Node, record: Record) {
        if self.records.len() >= MAX_RECORDS && !self.records.contains_key(&node) {
            self.full = true;
            return;
        }
        self.records.insert(node, record);
    }

    /// The note of the copy of one node.
    fn copy_one(&mut self, from: xot::Node, to: xot::Node, shallow: bool) {
        if let Some(record) = self.records.get(&from).cloned() {
            if shallow {
                // (`xsl:copy` writes it here: the instruction is the `xsl:copy`, the source what the original was built from.)
                let source = record.origin.and_then(|o| o.source).or_else(|| self.source.get(&from).copied());
                let origin = Origin { code: self.current(), source, indirect: source.is_some(), values: false };
                self.note(to, Record { origin: Some(origin), parts: Vec::new() });
            } else {
                self.note(to, record);
            }
        } else {
            // (A source node; or a node nothing is noted of, which the instruction copying it has still written.)
            let source = self.source.get(&from).copied();
            let code = match self.implicit {
                true => self.selected.get(&from).map(|(code, _)| *code).or_else(|| self.current()),
                false => self.current(),
            };
            if code.is_some() || source.is_some() {
                self.note(to, Record { origin: Some(Origin { code, source, indirect: false, values: false }), parts: Vec::new() });
            }
        }
    }

    fn see_context(&mut self, at: &At<'_, '_>) {
        let value = match at.instruction() {
            Some(Instruction::Var(i)) => at.base().checked_add(usize::from(i)).and_then(|k| at.stack().get(k).cloned()),
            Some(Instruction::ClosureVar(i)) => at.closure_value(usize::from(i)),
            _ => return,
        };
        self.context = match value {
            Some(stack::Value::Sequence(s)) => match s.get(0) {
                Some(Item::Node(node)) if s.len() == 1 => Some((at.depth(), node)),
                _ => None,
            },
            _ => None,
        };
    }

    /// An instruction is left: remember that the source nodes of its value were its, unless an instruction inside it has.
    fn leave(&mut self, at: &At<'_, '_>, code: usize) {
        let depth = at.depth();
        let Some(running) = self.running.iter().rev().find(|r| r.depth == depth && r.code == code) else { return };
        let started = running.started;
        let Some(stack::Value::Sequence(value)) = at.stack().last() else { return };
        for item in value.iter().take(MAX_SELECTED_ITEMS) {
            let Item::Node(node) = item else { continue };
            if !self.source.contains_key(&node) {
                continue;
            }
            match self.selected.get(&node) {
                Some(&(_, when)) if when >= started => {}
                _ => {
                    self.selected.insert(node, (code, self.clock));
                }
            }
        }
    }
}

impl Hook for Recorder {
    fn before(&mut self, at: &At<'_, '_>) -> xee_interpreter::error::Result<()> {
        self.clock = self.clock.saturating_add(1);
        let (depth, function, ip) = (at.depth(), at.function(), at.ip());
        self.depth = depth;
        // What returned, and what was jumped out of, is not running.
        while let Some(top) = self.running.last() {
            if top.depth > depth || (top.depth == depth && (top.function != function || ip < top.enter || ip > top.exit)) {
                self.running.pop();
            } else {
                break;
            }
        }
        self.implicit = false;
        let Some(span) = at.span() else { return Ok(()) };
        match decode(span.range()) {
            Some((Mark::Enter, code)) => {
                let program = at.program();
                let exit = self.exits.entry(function).or_insert_with(|| exit_table(program, function)).get(&ip).copied();
                self.running.push(Running { depth, function, enter: ip, exit: exit.unwrap_or(usize::MAX), code, started: self.clock });
            }
            Some((Mark::Exit, code)) => self.leave(at, code),
            Some((Mark::Context, _)) => self.see_context(at),
            None => self.implicit = matches!(at.instruction(), Some(Instruction::XmlAppend)),
        }
        Ok(())
    }

    fn made(&mut self, _xot: &Xot, node: xot::Node) {
        let (source, indirect) = match self.context.take() {
            Some((depth, context)) if depth == self.depth => self.source_of(context),
            _ => (None, false),
        };
        let origin = Origin { code: self.current(), source, indirect, values: false };
        if origin.code.is_some() || origin.source.is_some() {
            self.note(node, Record { origin: Some(origin), parts: Vec::new() });
        }
    }

    fn made_of_values(&mut self, _xot: &Xot, node: xot::Node) {
        if let Some(code) = self.current() {
            let origin = Origin { code: Some(code), source: None, indirect: false, values: true };
            self.note(node, Record { origin: Some(origin), parts: Vec::new() });
        }
    }

    fn copied(&mut self, xot: &Xot, from: xot::Node, to: xot::Node, deep: bool) {
        if from == to {
            return;
        }
        if !deep {
            self.copy_one(from, to, true);
            return;
        }
        let mut todo = vec![(from, to)];
        while let Some((from, to)) = todo.pop() {
            if self.full {
                return;
            }
            self.copy_one(from, to, false);
            let from_attributes: Vec<xot::Node> = xot.attribute_nodes(from).collect();
            for (a, b) in from_attributes.into_iter().zip(xot.attribute_nodes(to)) {
                self.copy_one(a, b, false);
            }
            todo.extend(xot.children(from).zip(xot.children(to)));
        }
    }

    fn merged(&mut self, xot: &Xot, into: xot::Node, from: xot::Node, added: usize) {
        let Some(length) = xot.text_str(into).map(str::len) else { return };
        let from = self.records.remove(&from);
        let mut record = self.records.remove(&into).unwrap_or_default();
        if record.parts.is_empty() {
            record.parts.push((length.saturating_sub(added), record.origin));
        }
        // (The record keeps the origin of its first piece: what a copy of it was built from.)
        match from {
            Some(from) if !from.parts.is_empty() => record.parts.extend(from.parts),
            Some(from) => record.parts.push((added, from.origin)),
            None => record.parts.push((added, None)),
        }
        if record.parts.len() > MAX_PARTS {
            // (Too many pieces to tell apart: the text is not mapped.)
            self.cut = true;
            return;
        }
        self.note(into, record);
    }
}

/// An element of a module: its start tag, the whole of it and what it is called.
struct Placed {
    start_tag: Range<usize>,
    element: Range<usize>,
    label: String,
}

/// Turns the mark offsets into instructions.
struct Resolver<'a> {
    modules: &'a [MappedModule],
    bases: Vec<usize>,
    built_in_base: usize,
    /// The elements of each module looked at, by the offset of their name.
    elements: Vec<Option<HashMap<usize, Placed>>>,
    by_code: HashMap<usize, Option<usize>>,
    instructions: Vec<MappedInstruction>,
}

/// The elements of a module by the offset of their name.
fn module_elements(text: &str) -> HashMap<usize, Placed> {
    let mut found = HashMap::new();
    let mut xot = Xot::new();
    let Ok((root, spans)) = xot.parse_with_span_info(text) else { return found };
    for node in xot.descendants(root) {
        let Some(element) = xot.element(node) else { continue };
        let Some(name) = spans.get(SpanInfoKey::ElementStart(node)) else { continue };
        let start = name.start.saturating_sub(1);
        let end = spans.get(SpanInfoKey::ElementEnd(node)).map_or(name.end, |s| s.end);
        let in_xslt = xot.name_ns_str(element.name()).1 == XSLT_NAMESPACE;
        let written = text.get(name.start..name.end).unwrap_or_default();
        let label = element_label(&xot, node, written, in_xslt);
        found.insert(name.start, Placed { start_tag: start..start_tag_end(text, name.end), element: start..end, label });
    }
    found
}

impl<'a> Resolver<'a> {
    fn new(modules: &'a [MappedModule], bases: Vec<usize>, built_in_base: usize) -> Self {
        let elements = modules.iter().map(|_| None).collect();
        Self { modules, bases, built_in_base, elements, by_code: HashMap::new(), instructions: Vec::new() }
    }

    fn instruction(&mut self, code: usize) -> Option<usize> {
        if let Some(&found) = self.by_code.get(&code) {
            return found;
        }
        let found = self.look_up(code).map(|instruction| {
            // (The built-in rules are one instruction to a reader: they have no place.)
            let same = self.instructions.iter().position(|i| *i == instruction);
            same.unwrap_or_else(|| {
                self.instructions.push(instruction);
                self.instructions.len().saturating_sub(1)
            })
        });
        self.by_code.insert(code, found);
        found
    }

    fn look_up(&mut self, code: usize) -> Option<MappedInstruction> {
        if code >= self.built_in_base {
            let label = "built-in template rule".to_owned();
            return Some(MappedInstruction { module: None, label, start_tag: 0..0, element: 0..0, builtin: true });
        }
        let module = self.bases.partition_point(|&base| base <= code).checked_sub(1)?;
        let local = code.checked_sub(*self.bases.get(module)?)?;
        let text = &self.modules.get(module)?.text;
        let elements = self.elements.get_mut(module)?.get_or_insert_with(|| module_elements(text));
        let placed = elements.get(&local)?;
        Some(MappedInstruction {
            module: Some(module),
            label: placed.label.clone(),
            start_tag: placed.start_tag.clone(),
            element: placed.element.clone(),
            builtin: false,
        })
    }
}

/// A node of the written result, as its parser read it.
enum Piece {
    Element(SyntaxNode),
    Comment(Range<usize>),
    Instruction(Range<usize>),
    /// Adjacent text, references and CDATA sections.
    Text(Range<usize>),
}

/// The length of the line break `text` begins with at `at`: what the writer puts after a declaration or a doctype.
fn line_break(text: &str, at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    if rest.starts_with("\r\n") { 2 } else { usize::from(rest.starts_with('\n')) }
}

/// The pieces in an element of the written result (or at its top).
fn pieces(parent: &SyntaxNode, written: &str) -> Vec<Piece> {
    let mut found: Vec<Piece> = Vec::new();
    let mut text: Option<Range<usize>> = None;
    // Where the last declaration or doctype ended.
    let mut declared = None;
    for child in parent.children_with_tokens() {
        let mut range = usize::from(child.text_range().start())..usize::from(child.text_range().end());
        if declared == Some(range.start) {
            range.start = range.start.saturating_add(line_break(written, range.start)).min(range.end);
            declared = None;
        }
        let node = match child {
            NodeOrToken::Token(token) => {
                use SyntaxKind as K;
                if matches!(token.kind(), K::Text | K::CharRef | K::EntityRef | K::Whitespace | K::BareAmp | K::BareLt | K::Gt) && !range.is_empty() {
                    match &mut text {
                        Some(open) => open.end = range.end,
                        None => text = Some(range),
                    }
                }
                continue;
            }
            NodeOrToken::Node(node) => node,
        };
        if node.kind() == SyntaxKind::CData {
            match &mut text {
                Some(open) => open.end = range.end,
                None => text = Some(range),
            }
            continue;
        }
        let piece = match node.kind() {
            SyntaxKind::Element => Piece::Element(node),
            SyntaxKind::Comment => Piece::Comment(range),
            SyntaxKind::ProcessingInstruction => Piece::Instruction(range),
            SyntaxKind::XmlDecl | SyntaxKind::Doctype => {
                declared = Some(range.end);
                continue;
            }
            _ => continue,
        };
        if let Some(open) = text.take() {
            found.push(Piece::Text(open));
        }
        found.push(piece);
    }
    if let Some(open) = text {
        found.push(Piece::Text(open));
    }
    found
}

/// Read the text of a run unit by unit (a character, a reference, a CR LF, a CDATA marker): `unit` is told the bytes of each in
/// the run and the text it stands for. `references`: whether references are decoded (not in `script` and `style`).
fn units(raw: &str, references: bool, mut unit: impl FnMut(usize, &str)) {
    let mut at = 0usize;
    let mut cdata = false;
    while let Some(rest) = raw.get(at..).filter(|r| !r.is_empty()) {
        if !cdata && rest.starts_with("<![CDATA[") {
            cdata = true;
            unit(at, "");
            at = at.saturating_add("<![CDATA[".len());
            continue;
        }
        if cdata && rest.starts_with("]]>") {
            cdata = false;
            unit(at, "");
            at = at.saturating_add("]]>".len());
            continue;
        }
        if references
            && !cdata
            && rest.starts_with('&')
            && let Some(semicolon) = rest.bytes().take(32).position(|b| b == b';')
            && let Some(reference) = rest.get(..=semicolon)
        {
            let decoded = match reference {
                "&nbsp;" => "\u{a0}".to_owned(),
                _ => xmlcraft_syntax::decode_references(reference),
            };
            unit(at, &decoded);
            at = at.saturating_add(reference.len());
            continue;
        }
        if rest.starts_with("\r\n") {
            unit(at, "\n");
            at = at.saturating_add(2);
            continue;
        }
        let length = rest.chars().next().map_or(1, char::len_utf8);
        unit(at, rest.get(..length).unwrap_or_default());
        at = at.saturating_add(length);
    }
}

/// Walks the result tree beside the written text and makes the entries.
struct Writer<'a> {
    xot: &'a Xot,
    records: &'a HashMap<xot::Node, Record>,
    resolver: Resolver<'a>,
    entries: Vec<MappedEntry>,
    max: usize,
    truncated: bool,
    unmapped: Vec<String>,
    /// The HTML reader did not read the structure that was written (it closed an element early, …): what is matched after that
    /// place could be matched with the wrong nodes, so it is left out.
    broken: bool,
}

/// What is left to walk, the next on top.
enum Task<T> {
    Element(xot::Node, T),
    Text(xot::Node, Range<usize>, bool),
    Other(xot::Node, MappedKind, Range<usize>),
}

impl Writer<'_> {
    fn full(&self) -> bool {
        self.entries.len() >= self.max
    }

    fn lost(&mut self, why: &str) {
        if !self.unmapped.iter().any(|u| u == why) {
            self.unmapped.push(why.to_owned());
        }
    }

    fn add(&mut self, origin: Option<Origin>, kind: MappedKind, output: Range<usize>) {
        let Some(origin) = origin else { return };
        if output.is_empty() {
            return;
        }
        let instruction = origin.code.and_then(|code| self.resolver.instruction(code));
        let source = origin.source.map(|(start, end)| start..end);
        if instruction.is_none() && source.is_none() {
            return;
        }
        if self.full() {
            self.truncated = true;
            return;
        }
        self.entries.push(MappedEntry { output, kind, instruction, source, indirect: origin.indirect, from_values: origin.values });
    }

    fn node(&mut self, node: xot::Node, kind: MappedKind, output: Range<usize>) {
        let origin = self.records.get(&node).and_then(|r| r.origin);
        self.add(origin, kind, output);
    }

    /// The entries of a text node written at `run` of `text` (decoded when `references`): one, or one for each piece it was
    /// merged from.
    fn text(&mut self, node: xot::Node, text: &str, run: Range<usize>, references: bool) {
        let Some(record) = self.records.get(&node) else { return };
        let (Some(raw), Some(value)) = (text.get(run.clone()), self.xot.text_str(node)) else { return };
        // Where each piece ends in the node's text.
        let mut cuts: Vec<usize> = Vec::new();
        let mut end = 0usize;
        for (length, _) in &record.parts {
            end = end.saturating_add(*length);
            cuts.push(end);
        }
        let mut decoded = String::with_capacity(value.len());
        let mut places: Vec<usize> = Vec::with_capacity(cuts.len());
        units(raw, references, |at, unit| {
            while cuts.get(places.len()).is_some_and(|&cut| decoded.len() >= cut) {
                places.push(at);
            }
            decoded.push_str(unit);
        });
        if decoded != value {
            self.lost("some text of the result was written differently and is not mapped");
            return;
        }
        if record.parts.is_empty() {
            let origin = record.origin;
            self.add(origin, MappedKind::Text, run);
            return;
        }
        let parts = record.parts.clone();
        let mut from = 0usize;
        for (k, (_, origin)) in parts.into_iter().enumerate() {
            let to = places.get(k).copied().unwrap_or(raw.len());
            self.add(origin, MappedKind::Text, run.start.saturating_add(from)..run.start.saturating_add(to));
            from = to;
        }
    }

    /// The text method writes the string value of the document: the text nodes one after the other.
    fn text_method(&mut self, document: xot::Node, text: &str) {
        let nodes: Vec<xot::Node> = self.xot.descendants(document).filter(|n| self.xot.is_text(*n)).collect();
        let length = nodes.iter().filter_map(|n| self.xot.text_str(*n)).fold(0usize, |sum, t| sum.saturating_add(t.len()));
        if length != text.len() {
            self.lost("the text was written differently from the result's text nodes (the encoding): it is not mapped");
            return;
        }
        let mut at = 0usize;
        for node in nodes {
            if self.full() {
                self.truncated = true;
                break;
            }
            let end = at.saturating_add(self.xot.text_str(node).map_or(0, str::len));
            // (Nothing is decoded: the text is written as it is.)
            self.text(node, text, at..end, false);
            at = end;
        }
    }

    fn xml(&mut self, document: xot::Node, text: &str) {
        let parsed = xmlcraft_syntax::parse(text);
        // (Past its limit the reader stops nesting: what follows would be matched with the wrong nodes.)
        if parsed.diagnostics().iter().any(|d| d.code == xmlcraft_syntax::Code::NestingTooDeep) {
            self.lost("the result is nested too deeply to be read back: it is not mapped");
            return;
        }
        let mut todo: Vec<Task<SyntaxNode>> = Vec::new();
        self.xml_children(document, &parsed.syntax(), text, &mut todo);
        while let Some(task) = todo.pop() {
            if self.full() {
                self.truncated = true;
                break;
            }
            match task {
                Task::Element(node, element) => {
                    self.node(node, MappedKind::Element, element_range(&element));
                    self.xml_attributes(node, &element);
                    self.xml_children(node, &element, text, &mut todo);
                }
                Task::Text(node, run, references) => self.text(node, text, run, references),
                Task::Other(node, kind, range) => self.node(node, kind, range),
            }
        }
    }

    fn xml_attributes(&mut self, node: xot::Node, element: &SyntaxNode) {
        let Some(tag) = element.children().find(|n| n.kind() == SyntaxKind::StartTag) else { return };
        let written: Vec<(String, Range<usize>)> = tag
            .children()
            .filter(|a| a.kind() == SyntaxKind::Attribute)
            .filter_map(|a| {
                let name = a.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
                let name = name.text().to_owned();
                (name != "xmlns" && !name.starts_with("xmlns:")).then(|| (name, element_range(&a)))
            })
            .collect();
        let attributes: Vec<xot::Node> = self.xot.attribute_nodes(node).collect();
        for (k, attribute) in attributes.into_iter().enumerate() {
            let Some(name) = self.xot.attribute_node(attribute).map(|a| a.name()) else { continue };
            let local = self.xot.local_name_str(name).to_owned();
            let is = |w: &str| w.rsplit(':').next() == Some(local.as_str());
            // (The writer keeps the order, so the k-th is usually it; else it is the only one of that name, or it is not told apart.)
            let found = written.get(k).filter(|(w, _)| is(w)).or_else(|| {
                let mut same = written.iter().filter(|(w, _)| is(w));
                same.next().filter(|_| same.next().is_none())
            });
            if let Some((_, range)) = found {
                self.node(attribute, MappedKind::Attribute, range.clone());
            }
        }
    }

    /// Match the children of `node` with the pieces written in `parent`, and put them on `todo` in the order of the text.
    fn xml_children(&mut self, node: xot::Node, parent: &SyntaxNode, text: &str, todo: &mut Vec<Task<SyntaxNode>>) {
        let written = pieces(parent, text);
        let mut next = 0usize;
        let mut found: Vec<Task<SyntaxNode>> = Vec::new();
        for child in self.xot.children(node) {
            let value = self.xot.value(child);
            if let xot::Value::Text(t) = value {
                if t.get().is_empty() {
                    continue;
                }
                match written.get(next) {
                    Some(Piece::Text(run)) => {
                        found.push(Task::Text(child, run.clone(), true));
                        next = next.saturating_add(1);
                    }
                    _ => self.lost("some text of the result was written differently and is not mapped"),
                }
                continue;
            }
            // (The white space of indentation is not a node of the result.)
            while let Some(Piece::Text(run)) = written.get(next)
                && text.get(run.clone()).is_some_and(|t| t.trim().is_empty())
            {
                next = next.saturating_add(1);
            }
            let task = match (value, written.get(next)) {
                (xot::Value::Element(element), Some(Piece::Element(piece))) => {
                    let name = piece
                        .children()
                        .find(|n| n.kind() == SyntaxKind::StartTag)
                        .and_then(|tag| tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name));
                    let local = self.xot.local_name_str(element.name());
                    name.filter(|n| n.text().rsplit(':').next() == Some(local)).map(|_| Task::Element(child, piece.clone()))
                }
                (xot::Value::Comment(_), Some(Piece::Comment(range))) => Some(Task::Other(child, MappedKind::Comment, range.clone())),
                (xot::Value::ProcessingInstruction(_), Some(Piece::Instruction(range))) => {
                    Some(Task::Other(child, MappedKind::ProcessingInstruction, range.clone()))
                }
                _ => None,
            };
            let Some(task) = task else {
                self.lost("part of the written result could not be matched with the result and is not mapped");
                break;
            };
            found.push(task);
            next = next.saturating_add(1);
        }
        todo.extend(found.into_iter().rev());
    }

    fn html(&mut self, document: xot::Node, text: &str) {
        let parsed = xmlcraft_html::parse(text);
        if parsed.truncated {
            self.lost("the result is too large or too deeply nested for the HTML reader: part of it is not mapped");
        }
        let children = HtmlChildren::of(&parsed);
        let mut todo: Vec<Task<usize>> = Vec::new();
        self.html_children(document, None, &parsed, &children, text, &mut todo);
        while let Some(task) = todo.pop() {
            if self.full() {
                self.truncated = true;
                break;
            }
            match task {
                Task::Element(node, k) => {
                    let Some(element) = parsed.elements.get(k) else { continue };
                    self.node(node, MappedKind::Element, element.span.clone());
                    let attributes: Vec<xot::Node> = self.xot.attribute_nodes(node).collect();
                    for attribute in attributes {
                        let Some(name) = self.xot.attribute_node(attribute).map(|a| a.name()) else { continue };
                        let local = self.xot.local_name_str(name).to_ascii_lowercase();
                        let written = element.attributes.iter().find(|a| a.name.rsplit(':').next().is_some_and(|n| n.eq_ignore_ascii_case(&local)));
                        if let Some(written) = written {
                            let end = written.value_span.as_ref().map_or(written.name_span.end, |v| v.end);
                            self.node(attribute, MappedKind::Attribute, written.name_span.start..end);
                        }
                    }
                    self.html_children(node, Some(k), &parsed, &children, text, &mut todo);
                }
                Task::Text(node, run, references) => self.text(node, text, run, references),
                Task::Other(node, kind, range) => self.node(node, kind, range),
            }
            // (The element just walked is before anything its early end could have displaced.)
            if self.broken {
                break;
            }
        }
    }

    fn html_children(
        &mut self,
        node: xot::Node,
        parent: Option<usize>,
        parsed: &xmlcraft_html::Document,
        children: &HtmlChildren,
        text: &str,
        todo: &mut Vec<Task<usize>>,
    ) {
        let written = children.pieces(parent, parsed, text);
        let raw = parent.and_then(|k| parsed.elements.get(k)).is_some_and(|e| !e.foreign && matches!(e.name.as_str(), "script" | "style"));
        let mut next = 0usize;
        let mut found: Vec<Task<usize>> = Vec::new();
        for child in self.xot.children(node) {
            let value = self.xot.value(child);
            if let xot::Value::Text(t) = value {
                if t.get().is_empty() {
                    continue;
                }
                match written.get(next) {
                    Some(HtmlPiece::Text(run)) => {
                        found.push(Task::Text(child, run.clone(), !raw));
                        next = next.saturating_add(1);
                    }
                    _ => self.lost("some text of the result was written differently and is not mapped"),
                }
                continue;
            }
            while let Some(HtmlPiece::Text(run)) = written.get(next)
                && text.get(run.clone()).is_some_and(|t| t.trim().is_empty())
            {
                next = next.saturating_add(1);
            }
            let task = match (value, written.get(next)) {
                (xot::Value::Element(element), Some(HtmlPiece::Element(k))) => {
                    let local = self.xot.local_name_str(element.name());
                    parsed.elements.get(*k).filter(|e| e.name.eq_ignore_ascii_case(local)).map(|_| Task::Element(child, *k))
                }
                (xot::Value::Comment(_), Some(HtmlPiece::Comment(range))) => Some(Task::Other(child, MappedKind::Comment, range.clone())),
                // (HTML has no processing instructions: the reader leaves `<?…>` in the text between the nodes.)
                (xot::Value::ProcessingInstruction(_), piece) => {
                    if let Some(HtmlPiece::Text(run)) = piece
                        && text.get(run.clone()).is_some_and(|t| is_declaration(t.trim()))
                    {
                        next = next.saturating_add(1);
                    }
                    continue;
                }
                _ => None,
            };
            let Some(task) = task else {
                self.lost("the written HTML is not read back with the structure of the result: from there on it is not mapped");
                self.broken = true;
                break;
            };
            found.push(task);
            next = next.saturating_add(1);
        }
        todo.extend(found.into_iter().rev());
    }
}

/// Whether `text` is one `<?…>` and nothing else.
fn is_declaration(text: &str) -> bool {
    text.strip_prefix("<?").and_then(|t| t.strip_suffix('>')).is_some_and(|inner| !inner.contains('>'))
}

/// A node of a result written as HTML.
enum HtmlPiece {
    Element(usize),
    Comment(Range<usize>),
    Text(Range<usize>),
}

/// The elements and comments directly in each element of an HTML document (at 0: at its top), in the order of the text.
struct HtmlChildren {
    /// For element `k` at `k + 1`: the elements (`Ok`) and comments (`Err`) in it.
    in_element: Vec<Vec<Result<usize, Range<usize>>>>,
}

impl HtmlChildren {
    fn of(parsed: &xmlcraft_html::Document) -> Self {
        let mut in_element: Vec<Vec<Result<usize, Range<usize>>>> = (0..=parsed.elements.len()).map(|_| Vec::new()).collect();
        // The elements are in the order of their start tags: walk them with the comments, keeping the open ones.
        let mut open: Vec<usize> = Vec::new();
        let mut comments = parsed.comments.iter().peekable();
        let slot = |open: &[usize]| open.last().map_or(0, |k| k.saturating_add(1));
        let close = |open: &mut Vec<usize>, at: usize| {
            while open.last().and_then(|&k| parsed.elements.get(k)).is_some_and(|e| e.span.end <= at) {
                open.pop();
            }
        };
        for (k, element) in parsed.elements.iter().enumerate() {
            while let Some(comment) = comments.next_if(|c| c.start < element.span.start) {
                close(&mut open, comment.start);
                if let Some(list) = in_element.get_mut(slot(&open)) {
                    list.push(Err(comment.clone()));
                }
            }
            close(&mut open, element.span.start);
            if let Some(list) = in_element.get_mut(element.parent.map_or(0, |p| p.saturating_add(1))) {
                list.push(Ok(k));
            }
            open.push(k);
        }
        for comment in comments {
            close(&mut open, comment.start);
            if let Some(list) = in_element.get_mut(slot(&open)) {
                list.push(Err(comment.clone()));
            }
        }
        Self { in_element }
    }

    /// The pieces in an element (or at the top), the text being what is between them.
    fn pieces(&self, parent: Option<usize>, parsed: &xmlcraft_html::Document, text: &str) -> Vec<HtmlPiece> {
        let (mut at, end) = match parent {
            None => (0, text.len()),
            Some(k) => match parsed.elements.get(k) {
                Some(e) if e.close == xmlcraft_html::Close::Void => return Vec::new(),
                Some(e) => (e.start_tag.end, e.end_tag.as_ref().map_or(e.span.end, |t| t.start)),
                None => return Vec::new(),
            },
        };
        let mut found = Vec::new();
        let gap = |found: &mut Vec<HtmlPiece>, from: usize, to: usize| {
            if from >= to {
                return;
            }
            // (The doctype is not a piece.)
            match parsed.doctype.as_ref().filter(|d| parent.is_none() && d.start >= from && d.end <= to) {
                Some(doctype) => {
                    let after = doctype.end.saturating_add(line_break(text, doctype.end)).min(to);
                    for part in [from..doctype.start, after..to] {
                        if part.start < part.end {
                            found.push(HtmlPiece::Text(part));
                        }
                    }
                }
                None => found.push(HtmlPiece::Text(from..to)),
            }
        };
        let none = Vec::new();
        for child in self.in_element.get(parent.map_or(0, |p| p.saturating_add(1))).unwrap_or(&none) {
            let (span, piece) = match child {
                Ok(k) => match parsed.elements.get(*k) {
                    Some(e) => (e.span.clone(), HtmlPiece::Element(*k)),
                    None => continue,
                },
                Err(range) => (range.clone(), HtmlPiece::Comment(range.clone())),
            };
            gap(&mut found, at, span.start);
            found.push(piece);
            at = at.max(span.end);
        }
        gap(&mut found, at, end);
        found
    }
}
