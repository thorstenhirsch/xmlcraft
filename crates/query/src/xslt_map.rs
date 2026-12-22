//! Where a running stylesheet is: the places of its templates and expressions in the stylesheet's text, for the XSLT profiler and
//! debugger.
//!
//! The engine compiles each XPath attribute (`select`, `test`, `match`, …) on its own, so the spans it gives the instructions are
//! offsets into that attribute's value, and the values of two attributes cannot be told apart by them. The copy of the stylesheet the
//! engine is given therefore has each of these values moved right by leading spaces (which XPath ignores) so that each one has a
//! **window** of offsets no other value has: the first starts at [`Sheet::base`] (past the longest value of the stylesheet, so that the
//! spans of what is not moved, value templates and the engine's built-in rules, fall below it), each next one after the end of the
//! one before. The windows laid side by side are the *virtual source* the expression machinery of the XPath profiler and debugger
//! works on ([`crate::probe`]), and a span in it is mapped back to the stylesheet's text: through the parameter values written into
//! the expression ([`crate::xslt`]) and the references and line ends the XML parser decoded in the value.
//!
//! The padding grows with the square of the number of expressions; past [`MAX_PADDING`] bytes the remaining expressions are not
//! moved, and their parts are not followed ([`Sheet::unmapped`] says how many).
//!
//! A template's body is one engine function, run in a frame of its own. The engine compiles the rules in the order of the declarations
//! (its six built-in rules first, then the stylesheet's templates), so the rule functions in ascending order are the templates in
//! that order; the spans of each function confirm it, and when they do not the templates are not named.

use std::collections::HashMap;
use std::ops::Range;

use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::hook::At;
use xee_interpreter::sequence::Item;
use xee_interpreter::stack;
use xee_xslt_compiler::markers::{Mark, decode};
use xot::{SpanInfoKey, Xot};

use crate::probe::excerpt;
use crate::xslt::{
    Compiled, Edit, Param, ParamValue, Parameters, TransformError, XSLT_NAMESPACE, attribute, compile_loaded, is_xpath_attribute, is_xslt, load,
    parameters,
};
use crate::xslt_files::Sources;

/// The most bytes of padding written into the engine's copy of the stylesheet.
pub const MAX_PADDING: usize = 16 * 1024 * 1024;
/// The most expressions followed.
const MAX_EXPRESSIONS: usize = 20_000;
/// The least offset the first window starts at.
const MIN_BASE: usize = 64;
/// The attributes of XSLT elements whose values are patterns (compiled like expressions, but not changed for parameters).
const PATTERN_ATTRIBUTES: &[&str] = &["match"];
/// The engine's built-in template rules, in the order it compiles them (`xee-xslt-compiler`'s text-only-copy declarations).
pub(crate) const BUILT_IN_RULES: &[&str] = &["document-node()", "element()", "text()", "@*", "processing-instruction()", "comment()"];
/// The XSLT elements in a template that the engine compiles between instruction marks (`xee_xslt_compiler::markers`; literal result
/// elements are too).
const INSTRUCTIONS: &[&str] = &[
    "apply-templates",
    "apply-imports",
    "next-match",
    "call-template",
    "message",
    "value-of",
    "if",
    "choose",
    "when",
    "otherwise",
    "for-each",
    "for-each-group",
    "number",
    "copy",
    "copy-of",
    "sequence",
    "element",
    "text",
    "attribute",
    "namespace",
    "comment",
    "processing-instruction",
    "variable",
    "analyze-string",
    "iterate",
    "next-iteration",
    "break",
    "try",
    "result-document",
    "perform-sort",
    "document",
];
/// The attribute an instruction's label shows, the first one it has.
const LABEL_ATTRIBUTES: &[&str] = &["select", "test", "name", "match"];
/// The most characters of the attribute value in an instruction's label.
const LABEL_CHARS: usize = 40;
/// The most instructions followed as running at once (the engine's own bound on recursion keeps a run far below it).
const MAX_RUNNING: usize = 100_000;

/// A template rule of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateInfo {
    /// `match="item"` (and the mode and name it has), or `built-in rule for text()`.
    pub label: String,
    /// The `match` pattern (for a built-in rule, what it matches).
    pub pattern: Option<String>,
    pub name: Option<String>,
    pub mode: Option<String>,
    /// The start tag of the template in the stylesheet (bytes); none for a built-in rule.
    pub span: Option<Range<usize>>,
    /// One of the engine's built-in rules (XSLT 3.0 §6.7, text-only copy).
    pub builtin: bool,
}

/// An XPath attribute of an XSLT element and where its value is.
#[derive(Clone, Debug)]
pub(crate) struct Expression {
    /// Its window in the virtual source (none when it was not moved).
    pub window: Option<Range<usize>>,
    /// The value in the stylesheet's text (bytes, between the quotes).
    pub raw: Range<usize>,
    /// `value-of/@select`.
    pub label: String,
    /// The template it is in (an index into [`Sheet::templates`]).
    pub template: Option<usize>,
    /// How deep its element is in its template (see `Element::level`).
    pub level: usize,
    /// It is the `match` of its template.
    pub is_match: bool,
    /// The parameter references replaced in it.
    pub edits: Vec<Edit>,
}

/// An element of the stylesheet.
#[derive(Clone, Debug)]
struct Element {
    /// From its `<` to the end of its end tag.
    span: Range<usize>,
    /// Its start tag.
    start_tag: Range<usize>,
    /// `xsl:for-each select="item"` (the value cut), or `<li>` for a literal result element.
    label: String,
    /// How deep it is in its template (1 for a child of the template; 0 for the template and what is outside every template).
    level: usize,
    /// The engine follows it as an instruction (see [`Instructions`]).
    instruction: bool,
    /// The name an `xsl:variable` binds (`$x`).
    variable: Option<String>,
    parent: Option<usize>,
    /// The template it is (an index into [`Sheet::templates`]), when it is a top-level `xsl:template`.
    template: Option<usize>,
    /// Its expressions (indexes into [`Sheet::expressions`]).
    expressions: Vec<usize>,
}

/// What a place in the stylesheet stops at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The start of a template (an index into [`Sheet::templates`]).
    Template(usize),
    /// A place in the virtual source (inside an expression).
    At(usize),
    /// A whole expression (an index into [`Sheet::expressions`]): its outermost part.
    Expression(usize),
    /// An instruction (an element the engine follows as one, see [`Instructions`]): its start.
    Instruction(usize),
}

/// A stylesheet prepared for a profiled or debugged run.
#[derive(Debug)]
pub(crate) struct Sheet {
    /// The stylesheet as the user wrote it.
    pub original: String,
    /// The copy the engine compiles.
    pub engine: String,
    /// The windows side by side (spaces between them).
    pub virtual_source: String,
    pub base: usize,
    pub expressions: Vec<Expression>,
    /// The top-level `xsl:template`s, in the order of the text.
    pub templates: Vec<TemplateInfo>,
    elements: Vec<Element>,
    /// The instruction elements by the offset of their name in [`Sheet::engine`] (see `xee_xslt_compiler::markers`).
    engine_names: HashMap<usize, usize>,
    /// The global parameters given and the literal defaults of the others (what a debugger shows).
    pub params: Vec<(String, ParamValue)>,
    /// The values given for global parameters (what the run is given).
    pub given: Vec<(String, ParamValue)>,
    /// Expressions that were not moved (over [`MAX_PADDING`] or [`MAX_EXPRESSIONS`]): their parts are not followed.
    pub unmapped: usize,
}

fn fail<T>(message: impl Into<String>) -> Result<T, TransformError> {
    Err(TransformError { message: message.into() })
}

/// What an element of a stylesheet is called: `xsl:for-each select="item"` (an XSLT element with the first of its attributes
/// that says what it does), `<li>` for a literal result element; `written` is its name as written.
pub(crate) fn element_label(xot: &Xot, node: xot::Node, written: &str, in_xslt: bool) -> String {
    if !in_xslt {
        return format!("<{written}>");
    }
    let local = xot.element(node).map_or("", |e| xot.local_name_str(e.name()));
    // (A variable by the name it binds; what constructs a named node by the name.)
    let order: &[&str] = match local {
        "variable" => &["name"],
        "attribute" | "element" | "processing-instruction" | "namespace" => &["name", "select"],
        _ => LABEL_ATTRIBUTES,
    };
    match order.iter().find_map(|a| attribute(xot, node, a).map(|v| (a, v))) {
        Some((a, v)) => format!("{written} {a}=\"{}\"", excerpt(&v, LABEL_CHARS)),
        None => written.to_owned(),
    }
}

/// The text from `at` up to the end of the start tag it is in (the `>` outside quotes).
pub(crate) fn start_tag_end(text: &str, at: usize) -> usize {
    let mut quote: Option<u8> = None;
    for (i, b) in text.as_bytes().iter().enumerate().skip(at) {
        match (quote, *b) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'>') => return i.saturating_add(1),
            _ => {}
        }
    }
    text.len()
}

fn span_of(span: Option<&xot::Span>) -> Option<Range<usize>> {
    span.map(|s| s.start..s.end)
}

/// The longest attribute value or text of a stylesheet module.
fn longest_value(xot: &Xot, top: xot::Node) -> usize {
    let mut longest = 0usize;
    for node in xot.descendants(top) {
        if let Some(text) = xot.text_str(node) {
            longest = longest.max(text.len());
        }
        if xot.element(node).is_some() {
            for (_, value) in xot.attributes(node).iter() {
                longest = longest.max(value.len());
            }
        }
    }
    longest
}

/// What the debugger and the profiler run: the stylesheet prepared, and compiled with the marks they follow (its main module's
/// instructions; those of the modules it includes and imports are not followed).
pub(crate) fn prepare(xslt: &str, params: &[Param], sources: &Sources) -> Result<(Sheet, Compiled), TransformError> {
    let written = load(xslt, sources)?;
    let modules = written.stylesheet.modules();
    let given = parameters(modules.iter().map(|(_, text, _)| *text), params)?;
    let floor = modules
        .iter()
        .map(|(_, text, _)| {
            let mut xot = Xot::new();
            xot.parse(text).ok().and_then(|root| xot.document_element(root).ok()).map_or(0, |top| longest_value(&xot, top))
        })
        .max()
        .unwrap_or(0);
    // (A blanked DOCTYPE leaves every place where it was.)
    let sheet = Sheet::new(&crate::without_doctype(xslt), given, floor)?;
    let compiled = compile_loaded(load(&sheet.engine, sources)?, true)?;
    Ok((sheet, compiled))
}

impl Sheet {
    /// Prepare `xslt`, with the values of its global parameters; `floor`: the longest value of the modules that are not moved.
    fn new(xslt: &str, parameters: Parameters, floor: usize) -> Result<Sheet, TransformError> {
        let mut xot = Xot::new();
        let (root, spans) = match xot.parse_with_span_info(xslt) {
            Ok(parsed) => parsed,
            Err(e) => return fail(format!("the stylesheet cannot be read: {e}")),
        };
        let top = xot.document_element(root).map_err(|_| TransformError { message: "the stylesheet has no element".to_owned() })?;
        let skipped: Vec<xot::Node> = Vec::new();
        // The elements, in the order of the text, with their XPath attributes as written (before the parameters are written in).
        let mut elements: Vec<Element> = Vec::new();
        let mut nodes: Vec<xot::Node> = Vec::new();
        let mut expressions: Vec<Expression> = Vec::new();
        let mut originals: Vec<(xot::Node, xot::NameId, String)> = Vec::new();
        let mut templates: Vec<TemplateInfo> = Vec::new();
        let mut index_of: HashMap<xot::Node, usize> = HashMap::new();
        for node in xot.descendants(top) {
            let Some(element) = xot.element(node) else { continue };
            if skipped.iter().any(|d| *d == node || xot.ancestors(node).any(|a| a == *d)) {
                continue;
            }
            let Some(name_span) = span_of(spans.get(SpanInfoKey::ElementStart(node))) else { continue };
            let start = name_span.start.saturating_sub(1);
            let end = span_of(spans.get(SpanInfoKey::ElementEnd(node))).map_or(name_span.end, |s| s.end);
            let parent = xot.parent(node).and_then(|p| index_of.get(&p).copied());
            let in_xslt = xot.name_ns_str(element.name()).1 == XSLT_NAMESPACE;
            let local = xot.local_name_str(element.name()).to_owned();
            let template = if xot.parent(node) == Some(top) && is_xslt(&xot, node, "template") {
                let pattern = attribute(&xot, node, "match");
                let name = attribute(&xot, node, "name");
                let mode = attribute(&xot, node, "mode");
                let mut label = match (&pattern, &name) {
                    (Some(p), _) => format!("match=\"{p}\""),
                    (None, Some(n)) => format!("name=\"{n}\""),
                    (None, None) => "template".to_owned(),
                };
                if let (Some(_), Some(n)) = (&pattern, &name) {
                    label.push_str(&format!(" name=\"{n}\""));
                }
                if let Some(m) = &mode {
                    label.push_str(&format!(" mode=\"{m}\""));
                }
                templates.push(TemplateInfo { label, pattern, name, mode, span: Some(start..start_tag_end(xslt, name_span.end)), builtin: false });
                Some(templates.len() - 1)
            } else {
                None
            };
            let in_template = template.or_else(|| parent.and_then(|p| Self::owner(&elements, p)));
            let level = match (template, in_template) {
                (None, Some(_)) => parent.and_then(|p| elements.get(p)).map_or(1, |p| p.level.saturating_add(1)),
                _ => 0,
            };
            let instruction = level > 0 && (!in_xslt || INSTRUCTIONS.contains(&local.as_str()));
            let written = xslt.get(name_span.clone()).unwrap_or_default();
            let start_tag = start..start_tag_end(xslt, name_span.end);
            let label = element_label(&xot, node, written, in_xslt);
            let variable = if in_xslt && local == "variable" { attribute(&xot, node, "name").map(|n| format!("${n}")) } else { None };
            let mut own = Vec::new();
            if in_xslt {
                for (name, value) in xot.attributes(node).iter() {
                    let (attr, namespace) = xot.name_ns_str(name);
                    if !namespace.is_empty() || !(is_xpath_attribute(true, attr) || PATTERN_ATTRIBUTES.contains(&attr)) {
                        continue;
                    }
                    let Some(raw) = span_of(spans.get(SpanInfoKey::AttributeValue(node, name))) else { continue };
                    if expressions.len() >= MAX_EXPRESSIONS {
                        break;
                    }
                    let edits = Vec::new();
                    own.push(expressions.len());
                    expressions.push(Expression {
                        window: None,
                        raw,
                        label: format!("{local}/@{attr}"),
                        template: in_template,
                        level,
                        is_match: template.is_some() && attr == "match",
                        edits,
                    });
                    originals.push((node, name, value.clone()));
                }
            }
            index_of.insert(node, elements.len());
            nodes.push(node);
            elements.push(Element { span: start..end, start_tag, label, level, instruction, variable, parent, template, expressions: own });
        }
        // The base: past every value and text the stylesheet has, so that what is not moved stays below it.
        let longest = longest_value(&xot, top).max(floor);
        let base = longest.saturating_add(1).max(MIN_BASE);
        let mut offset = base;
        let mut padding = 0usize;
        let mut virtual_source = " ".repeat(base);
        let mut unmapped = 0usize;
        for (expression, (node, name, _)) in expressions.iter_mut().zip(&originals) {
            let value = xot.get_attribute(*node, *name).map(str::to_owned).unwrap_or_default();
            let Some(after) = padding.checked_add(offset).filter(|p| *p <= MAX_PADDING) else {
                unmapped += 1;
                continue;
            };
            padding = after;
            let start = offset;
            expression.window = Some(start..start.saturating_add(value.len()));
            virtual_source.push_str(&value);
            virtual_source.push(' ');
            offset = start.saturating_add(value.len()).saturating_add(1);
            let mut moved = " ".repeat(start);
            moved.push_str(&value);
            xot.set_attribute(*node, *name, moved);
        }
        unmapped = unmapped.saturating_add(Self::count_over_cap(&xot, &skipped, top, expressions.len()));
        let engine = xot.to_string(root).map_err(|_| TransformError { message: "the stylesheet cannot be written".to_owned() })?;
        // (As `xot` writes them, a line break or a tab in an attribute would be read as a space: `separator="&#xA;"`.)
        let engine = xee_interpreter::xml::keep_white_space(engine);
        let (params, given) = (parameters.shown, parameters.values);
        let engine_names = Self::map_engine_names(&engine, &elements);
        Ok(Sheet { original: xslt.to_owned(), engine, virtual_source, base, expressions, templates, elements, engine_names, params, given, unmapped })
    }

    /// The instruction elements by the offset of their name in the engine's copy: its elements are the stylesheet's in the same order
    /// (the declarations of the parameters with values were taken out, as they are from `elements`). When the counts differ, none.
    fn map_engine_names(engine: &str, elements: &[Element]) -> HashMap<usize, usize> {
        let mut xot = Xot::new();
        let Ok((root, spans)) = xot.parse_with_span_info(engine) else { return HashMap::new() };
        let Ok(top) = xot.document_element(root) else { return HashMap::new() };
        let names: Vec<usize> = xot
            .descendants(top)
            .filter(|&n| xot.element(n).is_some())
            .filter_map(|n| spans.get(SpanInfoKey::ElementStart(n)).map(|s| s.start))
            .collect();
        if names.len() != elements.len() {
            return HashMap::new();
        }
        names.into_iter().zip(elements).enumerate().filter(|(_, (_, e))| e.instruction).map(|(i, (offset, _))| (offset, i)).collect()
    }

    /// The instruction element whose name is at `offset` in the engine's copy.
    #[cfg(test)]
    pub(crate) fn instruction_at(&self, offset: usize) -> Option<usize> {
        self.engine_names.get(&offset).copied()
    }

    /// The instruction elements by the offset of their name in the engine's copy.
    pub(crate) fn engine_names(&self) -> HashMap<usize, usize> {
        self.engine_names.clone()
    }

    /// How many elements the stylesheet has (the instruction indexes are below it).
    pub(crate) fn element_count(&self) -> usize {
        self.elements.len()
    }

    /// An instruction element's label (`xsl:for-each select="item"`), start tag, level in its template and template.
    pub(crate) fn instruction(&self, element: usize) -> Option<(&str, Range<usize>, usize, Option<usize>)> {
        let e = self.elements.get(element)?;
        let template = Self::owner(&self.elements, element);
        Some((e.label.as_str(), e.start_tag.clone(), e.level, template))
    }

    /// The name an `xsl:variable` element binds.
    pub(crate) fn variable_name(&self, element: usize) -> Option<&str> {
        self.elements.get(element)?.variable.as_deref()
    }

    /// Whether the run, in the instruction `at` (none: in its template, between instructions), is in the scope of the variable a
    /// bound `xsl:variable` binds: its parent, or an element inside its parent after it. (It is asked once the variable is bound.)
    pub(crate) fn in_scope(&self, variable: usize, at: Option<usize>) -> bool {
        let Some(v) = self.elements.get(variable) else { return false };
        let Some(parent_index) = v.parent else { return false };
        let Some(parent) = self.elements.get(parent_index) else { return false };
        let Some(at) = at else { return parent.template.is_some() };
        if at == parent_index {
            return true;
        }
        let Some(e) = self.elements.get(at) else { return false };
        e.span.start >= v.span.end && e.span.end <= parent.span.end
    }

    /// The template an element is in, from its ancestors.
    fn owner(elements: &[Element], mut at: usize) -> Option<usize> {
        // (The parents come before their children, so each step goes to a smaller index and the walk ends.)
        loop {
            let e = elements.get(at)?;
            if e.template.is_some() {
                return e.template;
            }
            at = e.parent.filter(|p| *p < at)?;
        }
    }

    /// The XPath attributes past [`MAX_EXPRESSIONS`] (not followed).
    fn count_over_cap(xot: &Xot, skipped: &[xot::Node], top: xot::Node, followed: usize) -> usize {
        if followed < MAX_EXPRESSIONS {
            return 0;
        }
        let mut all = 0usize;
        for node in xot.descendants(top) {
            let Some(element) = xot.element(node) else { continue };
            if skipped.contains(&node) || xot.name_ns_str(element.name()).1 != XSLT_NAMESPACE {
                continue;
            }
            all += xot
                .attributes(node)
                .iter()
                .filter(|(name, _)| {
                    let (attr, ns) = xot.name_ns_str(*name);
                    ns.is_empty() && (is_xpath_attribute(true, attr) || PATTERN_ATTRIBUTES.contains(&attr))
                })
                .count();
        }
        all.saturating_sub(followed)
    }

    /// Whether a span of the engine is inside a window (a part of an expression the stylesheet has).
    pub(crate) fn is_mapped(&self, span: &Range<usize>) -> bool {
        span.start >= self.base && self.expression_at(span.start).is_some()
    }

    /// The expression whose window holds a virtual offset.
    pub(crate) fn expression_at(&self, at: usize) -> Option<usize> {
        // (The windows are in ascending order, and the expressions without one come after the last that has one.)
        let i = self.expressions.partition_point(|e| e.window.as_ref().is_some_and(|w| w.start <= at));
        // The last one that starts at or before `at`, among those with a window.
        self.expressions
            .get(..i)?
            .iter()
            .enumerate()
            .rev()
            .find(|(_, e)| e.window.is_some())
            .filter(|(_, e)| e.window.as_ref().is_some_and(|w| at <= w.end))
            .map(|(k, _)| k)
    }

    /// The place in the stylesheet's text of a span in the virtual source.
    pub(crate) fn place(&self, span: &Range<usize>) -> Option<Range<usize>> {
        let k = self.expression_at(span.start)?;
        let e = self.expressions.get(k)?;
        let window = e.window.as_ref()?;
        let raw = self.original.get(e.raw.clone())?;
        let to_raw = |v: usize, end: bool| {
            let engine = v.saturating_sub(window.start).min(window.end.saturating_sub(window.start));
            let normalized = original_offset(engine, &e.edits, end);
            e.raw.start.saturating_add(raw_offset(raw, normalized))
        };
        let start = to_raw(span.start, false);
        let end = to_raw(span.end.max(span.start), true).max(start);
        Some(start..end.min(e.raw.end))
    }

    /// The text of a span of the virtual source, as the stylesheet has it.
    pub(crate) fn text(&self, span: &Range<usize>) -> &str {
        self.place(span).and_then(|p| self.original.get(p)).unwrap_or_default()
    }

    /// What a place in the stylesheet's text stops at: inside an expression its innermost part there; else the first expression that
    /// starts on the rest of its line (a template's `match`: the template); else the instruction the place is in (its first
    /// expression), else the template it is in.
    pub(crate) fn resolve(&self, offset: usize) -> Option<Target> {
        let inside = self.expressions.iter().position(|e| e.window.is_some() && e.raw.start <= offset && offset <= e.raw.end);
        if let Some(k) = inside {
            let e = self.expressions.get(k)?;
            let window = e.window.as_ref()?;
            let raw = self.original.get(e.raw.clone())?;
            let normalized = normalized_offset(raw, offset.saturating_sub(e.raw.start));
            let engine = engine_offset(normalized, &e.edits);
            return Some(Target::At(window.start.saturating_add(engine).min(window.end.saturating_sub(1).max(window.start))));
        }
        let line_end = self.original.get(offset..).and_then(|rest| rest.find('\n')).map_or(self.original.len(), |n| offset.saturating_add(n));
        let followed = !self.engine_names.is_empty();
        let on_line = |start: usize| start >= offset && start < line_end;
        let instruction = self.elements.iter().position(|e| followed && e.instruction && on_line(e.start_tag.start));
        let expression = self.expressions.iter().enumerate().find(|(_, e)| e.window.is_some() && on_line(e.raw.start));
        if let Some(i) = instruction
            && expression.is_none_or(|(_, x)| self.elements.get(i).is_some_and(|e| e.start_tag.start <= x.raw.start))
        {
            return Some(Target::Instruction(i));
        }
        if let Some((k, e)) = expression {
            return Some(match (e.is_match, e.template) {
                (true, Some(t)) => Target::Template(t),
                _ => Target::Expression(k),
            });
        }
        // The innermost element the place is in (the last one in the order of the text that holds it).
        let mut at = self.elements.iter().rposition(|e| e.span.start <= offset && offset < e.span.end)?;
        loop {
            let e = self.elements.get(at)?;
            if let Some(t) = e.template {
                return Some(Target::Template(t));
            }
            if followed && e.instruction {
                return Some(Target::Instruction(at));
            }
            if let Some(&k) = e.expressions.iter().find(|&&k| self.expressions.get(k).is_some_and(|x| x.window.is_some())) {
                return Some(Target::Expression(k));
            }
            at = e.parent.filter(|p| *p < at)?;
        }
    }

    /// The function `xsl:call-template` calls for template `t`: the last compiled of those whose places are all in it (the
    /// functions inside it are compiled before it, and the last function of all is the whole stylesheet's).
    fn named_function(&self, program: &Program, t: usize, taken: &HashMap<usize, usize>) -> Option<usize> {
        let template_of = |at: usize| {
            if at < self.base {
                self.engine_names.get(&at).map(|&element| Self::owner(&self.elements, element))
            } else {
                self.expression_at(at).and_then(|k| self.expressions.get(k)).map(|e| e.template)
            }
        };
        let last = program.functions.len().saturating_sub(1);
        (0..last).rev().filter(|f| !taken.contains_key(f)).find(|&f| {
            let Some(function) = program.functions.get(f) else { return false };
            let mut found = false;
            let only = function.spans.iter().map(|s| s.range()).filter(|s| !s.is_empty()).all(|s| match template_of(s.start) {
                Some(owner) => {
                    found = true;
                    owner == Some(t)
                }
                None => true,
            });
            found && only
        })
    }

    /// The templates of a compiled stylesheet: for each function that is a template its entry, and the entries (the built-in
    /// rules, then the stylesheet's templates in the order of its text). When the rule functions do not line up with the templates
    /// that have a `match` (another engine version), the rules are numbered and not placed.
    pub(crate) fn rules(&self, program: &Program) -> (HashMap<usize, usize>, Vec<TemplateInfo>) {
        let functions = program.declarations.mode_lookup.rule_functions();
        let mut infos: Vec<TemplateInfo> = BUILT_IN_RULES
            .iter()
            .map(|p| TemplateInfo {
                label: format!("built-in rule for {p}"),
                pattern: Some((*p).to_owned()),
                name: None,
                mode: None,
                span: None,
                builtin: true,
            })
            .collect();
        infos.extend(self.templates.iter().cloned());
        // The templates that are rules, in order: the engine makes one rule function for each.
        let matched: Vec<usize> = self.templates.iter().enumerate().filter(|(_, t)| t.pattern.is_some()).map(|(t, _)| t).collect();
        let lined_up = functions.len() == BUILT_IN_RULES.len().saturating_add(matched.len())
            && functions.iter().enumerate().all(|(i, &f)| {
                let template = i.checked_sub(BUILT_IN_RULES.len()).and_then(|k| matched.get(k).copied());
                program.functions.get(f).is_some_and(|function| {
                    function.spans.iter().map(|s| s.range()).filter(|s| !s.is_empty()).all(|s| {
                        if s.start < self.base {
                            return true;
                        }
                        self.expression_at(s.start)
                            .and_then(|k| self.expressions.get(k))
                            .is_some_and(|e| e.template == template && template.is_some())
                    })
                })
            });
        if lined_up {
            let mut entries: HashMap<usize, usize> = functions
                .iter()
                .enumerate()
                .map(|(i, &f)| {
                    let entry = match i.checked_sub(BUILT_IN_RULES.len()).and_then(|k| matched.get(k)) {
                        Some(&t) => BUILT_IN_RULES.len().saturating_add(t),
                        None => i,
                    };
                    (f, entry)
                })
                .collect();
            for (t, template) in self.templates.iter().enumerate() {
                if template.name.is_some()
                    && let Some(f) = self.named_function(program, t, &entries)
                {
                    entries.insert(f, BUILT_IN_RULES.len().saturating_add(t));
                }
            }
            return (entries, infos);
        }
        let infos = functions
            .iter()
            .enumerate()
            .map(|(i, _)| TemplateInfo {
                label: format!("template rule {}", i + 1),
                pattern: None,
                name: None,
                mode: None,
                span: None,
                builtin: false,
            })
            .collect();
        (functions.into_iter().enumerate().map(|(i, f)| (f, i)).collect(), infos)
    }
}

/// The offset in the value as written (before the parameters were written in) of an offset in the value the engine has. An offset
/// inside a parameter's literal is the start of its reference (`end`: its end).
fn original_offset(engine: usize, edits: &[Edit], end: bool) -> usize {
    let mut delta_in = 0usize; // bytes the engine's value is ahead
    let mut delta_out = 0usize; // bytes it is behind
    for e in edits {
        let engine_at = e.at.saturating_add(delta_in).saturating_sub(delta_out);
        if engine < engine_at {
            break;
        }
        if engine < engine_at.saturating_add(e.new) {
            return if end { e.at.saturating_add(e.old) } else { e.at };
        }
        if e.new >= e.old {
            delta_in = delta_in.saturating_add(e.new - e.old);
        } else {
            delta_out = delta_out.saturating_add(e.old - e.new);
        }
    }
    engine.saturating_sub(delta_in).saturating_add(delta_out)
}

/// The offset in the engine's value of an offset in the value as written.
fn engine_offset(original: usize, edits: &[Edit]) -> usize {
    let mut out = original;
    for e in edits {
        if original < e.at.saturating_add(e.old) {
            if original > e.at {
                // (Inside a reference: its start.)
                out = out.saturating_sub(original - e.at);
            }
            break;
        }
        out = out.saturating_add(e.new).saturating_sub(e.old);
    }
    out
}

/// One unit of an attribute value as written: how many bytes it takes in the text and in the value the parser made of it (a reference
/// is one character, a CR LF one space).
fn unit(raw: &str, at: usize) -> (usize, usize) {
    let Some(rest) = raw.get(at..) else { return (1, 1) };
    if rest.starts_with('&')
        && let Some(semi) = rest.get(..rest.len().min(16)).and_then(|r| r.find(';'))
    {
        let name = rest.get(1..semi).unwrap_or_default();
        let decoded = match name {
            "lt" | "gt" | "amp" | "apos" | "quot" => Some(1),
            _ => name
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()))
                .and_then(char::from_u32)
                .map(char::len_utf8),
        };
        if let Some(n) = decoded {
            return (semi.saturating_add(1), n);
        }
    }
    if rest.starts_with("\r\n") {
        return (2, 1);
    }
    let n = rest.chars().next().map_or(1, char::len_utf8);
    (n, n)
}

/// The offset in the text of a value (bytes from its start) of an offset in the value the parser made.
fn raw_offset(raw: &str, normalized: usize) -> usize {
    let (mut r, mut n) = (0usize, 0usize);
    while r < raw.len() && n < normalized {
        let (bytes, made) = unit(raw, r);
        r = r.saturating_add(bytes);
        n = n.saturating_add(made);
    }
    r.min(raw.len())
}

/// The offset in the value the parser made of an offset in the text of the value.
fn normalized_offset(raw: &str, offset: usize) -> usize {
    let (mut r, mut n) = (0usize, 0usize);
    while r < raw.len() && r < offset {
        let (bytes, made) = unit(raw, r);
        if r.saturating_add(bytes) > offset {
            break;
        }
        r = r.saturating_add(bytes);
        n = n.saturating_add(made);
    }
    n
}

/// A template rule being run: its frame and what it was applied to.
#[derive(Clone, Debug)]
pub(crate) struct Activation {
    /// The rule (an index into the rules of [`Sheet::rules`]).
    pub rule: usize,
    /// Its frame (the depth of the interpreter's frames).
    pub frame: usize,
    /// The item the rule matched, its position and the size of the sequence it is in.
    pub item: Option<Item>,
    pub position: Option<u64>,
    pub last: Option<u64>,
    /// The instructions run and the time when it started.
    pub instructions: u64,
    pub nanos: u64,
}

/// Follows the template rules a run is in.
#[derive(Debug, Default)]
pub(crate) struct Activations {
    /// The rule of each rule function.
    pub rules: HashMap<usize, usize>,
    /// The rules running, the outermost first.
    pub stack: Vec<Activation>,
}

fn number(value: Option<&stack::Value>) -> Option<u64> {
    match value {
        Some(stack::Value::Sequence(s)) => match s.get(0) {
            Some(Item::Atomic(a)) => a.xpath_representation().parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

impl Activations {
    pub(crate) fn new(rules: HashMap<usize, usize>) -> Self {
        Self { rules, stack: Vec::new() }
    }

    /// See the instruction about to run: the rules whose frames returned are taken off, the innermost first, and `on_end` is told about
    /// each with the rules still running. (A frame starts at its first instruction, and the engine's code never jumps back to it, so
    /// a frame at the first instruction is a new one: one that was at its depth returned.)
    pub(crate) fn end(&mut self, at: &At<'_, '_>, mut on_end: impl FnMut(&Activation, &[Activation])) {
        let depth = at.depth();
        let starts = at.ip() == 0;
        while let Some(top) = self.stack.last() {
            if !(top.frame > depth || (starts && top.frame >= depth)) {
                break;
            }
            if let Some(done) = self.stack.pop() {
                on_end(&done, &self.stack);
            }
        }
    }

    /// The rule whose body starts at the instruction about to run, put on and returned.
    pub(crate) fn start(&mut self, at: &At<'_, '_>, instructions: u64, nanos: u64) -> Option<usize> {
        if at.ip() != 0 {
            return None;
        }
        let rule = *self.rules.get(&at.function())?;
        let stack = at.stack();
        let base = at.base();
        let item = match stack.get(base) {
            Some(stack::Value::Sequence(s)) => s.get(0),
            _ => None,
        };
        let position = number(stack.get(base.saturating_add(1)));
        let last = number(stack.get(base.saturating_add(2)));
        self.stack.push(Activation { rule, frame: at.depth(), item, position, last, instructions, nanos });
        Some(rule)
    }

    /// The run ended: every rule still running is taken off, the innermost first.
    pub(crate) fn end_all(&mut self, mut on_end: impl FnMut(&Activation, &[Activation])) {
        while let Some(done) = self.stack.pop() {
            on_end(&done, &self.stack);
        }
    }
}

/// An instruction being run.
#[derive(Clone, Debug)]
pub(crate) struct Running {
    /// The instruction (an index into the stylesheet's elements).
    pub element: usize,
    /// Its frame (the depth of the interpreter's frames).
    pub frame: usize,
    /// The instructions run and the time when it started.
    pub instructions: u64,
    pub nanos: u64,
}

/// What an instruction mark said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    Entered(usize),
    Left(usize),
}

/// Follows the instructions a run of a stylesheet compiled with marks is in (`xee_xslt_compiler::markers`): each enter mark puts its
/// instruction on, each exit mark takes it off (with any still above it). An instruction's code is all in one engine function, so a
/// frame that returned has left its instructions (only an error leaves them, and it ends the run). At most [`MAX_RUNNING`] are
/// followed at once.
#[derive(Debug, Default)]
pub(crate) struct Instructions {
    /// The instruction elements by the offset of their name in the engine's copy ([`Sheet::engine_names`]).
    names: HashMap<usize, usize>,
    /// The instructions running, the outermost first.
    pub stack: Vec<Running>,
}

impl Instructions {
    pub(crate) fn new(names: HashMap<usize, usize>) -> Self {
        Self { names, stack: Vec::new() }
    }

    /// See the instruction about to run: the instructions of frames that returned are taken off, then a mark puts its instruction on or
    /// takes it off. `on_end` is told about each one taken off with those still running.
    pub(crate) fn see(&mut self, at: &At<'_, '_>, instructions: u64, nanos: u64, mut on_end: impl FnMut(&Running, &[Running])) -> Option<Seen> {
        let depth = at.depth();
        while self.stack.last().is_some_and(|top| top.frame > depth) {
            if let Some(done) = self.stack.pop() {
                on_end(&done, &self.stack);
            }
        }
        let (mark, offset) = decode(at.span()?.range())?;
        let element = *self.names.get(&offset)?;
        match mark {
            Mark::Enter => {
                if self.stack.len() < MAX_RUNNING {
                    self.stack.push(Running { element, frame: depth, instructions, nanos });
                }
                Some(Seen::Entered(element))
            }
            Mark::Exit => {
                if let Some(at) = self.stack.iter().rposition(|r| r.element == element && r.frame == depth) {
                    while self.stack.len() > at {
                        if let Some(done) = self.stack.pop() {
                            on_end(&done, &self.stack);
                        }
                    }
                }
                Some(Seen::Left(element))
            }
            // (Only a compilation for back-mapping has these.)
            Mark::Context => None,
        }
    }

    /// The innermost instruction running in a frame.
    pub(crate) fn innermost(&self, frame: usize) -> Option<usize> {
        self.stack.iter().rev().find(|r| r.frame == frame).map(|r| r.element)
    }

    /// The run ended: every instruction still running is taken off, the innermost first.
    pub(crate) fn end_all(&mut self, mut on_end: impl FnMut(&Running, &[Running])) {
        while let Some(done) = self.stack.pop() {
            on_end(&done, &self.stack);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stylesheets over most of what the engine compiles, each with a document; some fail (at compile or at run time).
    const SHEETS: &[(&str, &str)] = &[
        (
            "<a><b n='1'>x</b><b n='2'>y</b><b n='3'>z</b></a>",
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
<xsl:template match="/"><out><xsl:apply-templates select="a/b"/><xsl:for-each select="a/b"><xsl:sort select="@n" order="descending"/><i><xsl:value-of select="."/></i></xsl:for-each></out></xsl:template>
<xsl:template match="b">
  <xsl:variable name="v" select="@n * 2"/>
  <xsl:choose>
    <xsl:when test="$v &gt; 4"><big n="{$v}"><xsl:copy-of select="."/></big></xsl:when>
    <xsl:when test="$v = 4"><xsl:copy><xsl:attribute name="m" select="$v"/><xsl:text>four</xsl:text></xsl:copy></xsl:when>
    <xsl:otherwise><xsl:if test="true()"><s><xsl:comment>small</xsl:comment><xsl:processing-instruction name="p">q</xsl:processing-instruction></s></xsl:if></xsl:otherwise>
  </xsl:choose>
  <xsl:sequence select="(1, 'two', $v)"/>
  <xsl:element name="e{@n}"><xsl:value-of select="1 to 3" separator="-"/></xsl:element>
</xsl:template>
</xsl:stylesheet>"#,
        ),
        (
            "<n><n><n><n/></n></n></n>",
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
<xsl:template match="/"><xsl:apply-templates select="n"/></xsl:template>
<xsl:template match="n"><xsl:variable name="d" select="count(ancestor::*)"/><xsl:if test="$d &lt; 3"><d><xsl:value-of select="$d"/></d><xsl:apply-templates select="n"/></xsl:if></xsl:template>
</xsl:stylesheet>"#,
        ),
        (
            "<a/>",
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
<xsl:template match="/"><r><xsl:value-of select="1 idiv 0"/></r></xsl:template>
</xsl:stylesheet>"#,
        ),
        (
            "<a/>",
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
<xsl:template match="/"><xsl:call-template name="t"/></xsl:template>
<xsl:template name="t"><x/></xsl:template>
</xsl:stylesheet>"#,
        ),
        ("<a>t</a>", r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0"/>"#),
        (
            "<a><b n='2'>x</b><b n='1'>y</b></a>",
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
<xsl:output method="xml" indent="yes"/>
<xsl:variable name="g" select="count(//b) + $p"/>
<xsl:param name="p" select="10"/>
<xsl:template match="/"><r g="{$g}"><xsl:apply-templates select="//b"><xsl:sort select="@n"/><xsl:with-param name="t" select="'t'" tunnel="yes"/></xsl:apply-templates>
<xsl:call-template name="n"><xsl:with-param name="v" select="3"/></xsl:call-template><xsl:message>m</xsl:message></r></xsl:template>
<xsl:template match="b"><xsl:param name="t" tunnel="yes"/><c t="{$t}" cur="{current()/@n}"><xsl:value-of select="."/></c></xsl:template>
<xsl:template name="n"><xsl:param name="v"/><xsl:param name="w" select="$v * 2"/><n><xsl:value-of select="$w"/></n></xsl:template>
</xsl:stylesheet>"#,
        ),
    ];

    /// A stylesheet of one module prepared without parameters.
    fn sheet_of(xslt: &str) -> Sheet {
        Sheet::new(xslt, parameters(std::iter::once(xslt), &[]).expect("no parameters"), 0).expect("prepared")
    }

    /// What a run of a compiled stylesheet gives: the written result, or the error.
    fn outcome(xml: &str, xslt: &str, marked: bool) -> Result<(String, usize), String> {
        std::panic::catch_unwind(|| outcome_of(xml, xslt, marked)).unwrap_or_else(|_| Err("the engine panicked".to_owned()))
    }

    fn outcome_of(xml: &str, xslt: &str, marked: bool) -> Result<(String, usize), String> {
        let sources = Sources::default();
        let compiled = load(xslt, &sources).and_then(|l| compile_loaded(l, marked)).map_err(|e| format!("compile: {}", e.message))?;
        let Compiled { program, declared, .. } = compiled;
        let mut xot = Xot::new();
        let root = crate::xslt::read_source(&mut xot, xml, &declared).map_err(|e| e.message)?;
        let files = crate::xslt_files::run_files(&sources, root, &declared);
        let sequence = crate::xslt::execute(&mut xot, root, &program, files, &[], None).map_err(|e| format!("run: {}", e.message))?;
        crate::xslt::written(&sequence, &mut xot, &declared).map(|w| (w.text, w.items)).map_err(|e| e.message)
    }

    #[test]
    fn a_stylesheet_compiled_with_marks_gives_the_same_results_and_errors() {
        let mut ran = 0;
        for (xml, xslt) in SHEETS {
            let plain = outcome(xml, xslt, false);
            assert_eq!(outcome(xml, xslt, true), plain, "{xslt}");
            ran += usize::from(plain.is_ok());
        }
        assert_eq!(ran, 5, "five of them run to the end");
    }

    #[test]
    fn the_instruction_marks_name_the_elements_of_the_stylesheet() {
        let (_, xslt) = SHEETS[0];
        let sheet = sheet_of(xslt);
        let program = load(&sheet.engine, &Sources::default()).and_then(|l| compile_loaded(l, true));
        let program = program.expect("compiles").program;
        let mut marked: Vec<(Mark, usize)> = Vec::new();
        for function in &program.functions {
            for span in &function.spans {
                if let Some(mark) = decode(span.range()) {
                    marked.push(mark);
                }
            }
        }
        assert!(!marked.is_empty());
        let mut labels: Vec<&str> = Vec::new();
        for (_, offset) in &marked {
            let element = sheet.instruction_at(*offset).unwrap_or_else(|| panic!("the mark at {offset} is an instruction"));
            let (label, span, _, template) = sheet.instruction(element).expect("an element");
            assert!(template.is_some());
            assert!(xslt.get(span).is_some_and(|t| t.starts_with('<') && t.ends_with('>')));
            labels.push(label);
        }
        for want in [
            "xsl:apply-templates select=\"a/b\"",
            "xsl:for-each select=\"a/b\"",
            "<i>",
            "xsl:variable name=\"v\"",
            "xsl:when test=\"$v > 4\"",
            "xsl:otherwise",
            "xsl:element name=\"e{@n}\"",
            "<big>",
        ] {
            assert!(labels.contains(&want), "{want} in {labels:?}");
        }
        assert!(!labels.iter().any(|l| l.starts_with("xsl:sort")), "a sort is part of its for-each");
    }

    #[test]
    fn an_offset_in_a_value_maps_through_references_and_line_ends() {
        let raw = "a &lt; b&#x20AC;\r\nc";
        // The value the parser made: "a < b€ c" (€ is three bytes, the CR LF one space).
        assert_eq!(raw_offset(raw, 2), 2, "before the reference");
        assert_eq!(raw_offset(raw, 3), 6, "after it");
        assert_eq!(raw_offset(raw, 4), 7, "the b");
        assert_eq!(raw_offset(raw, 8), 16, "after the euro sign");
        assert_eq!(raw_offset(raw, 9), 18, "after the line end");
        assert_eq!(raw_offset(raw, 99), raw.len(), "past the end: the end");
        assert_eq!(normalized_offset(raw, 6), 3);
        assert_eq!(normalized_offset(raw, 4), 2, "inside a reference: its start");
        assert_eq!(normalized_offset(raw, 18), 9);
    }

    #[test]
    fn an_offset_maps_through_the_parameter_literals() {
        // `$n + $who` with $n → (12) (2 → 4 bytes) and $who → ('Rex') (4 → 7 bytes): "(12) + ('Rex')".
        let edits = [Edit { at: 0, old: 2, new: 4 }, Edit { at: 5, old: 4, new: 7 }];
        assert_eq!(original_offset(0, &edits, false), 0, "the literal is its reference");
        assert_eq!(original_offset(2, &edits, true), 2, "the end of the literal is the end of the reference");
        assert_eq!(original_offset(5, &edits, false), 3, "the + moved back by two");
        assert_eq!(original_offset(7, &edits, false), 5);
        assert_eq!(original_offset(14, &edits, false), 9, "the end");
        assert_eq!(engine_offset(3, &edits), 5);
        assert_eq!(engine_offset(6, &edits), 7, "inside a reference: the start of its literal");
        assert_eq!(engine_offset(9, &edits), 14);
        assert_eq!(engine_offset(1, &[]), 1);
    }

    const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:param name="min" select="1"/>
  <xsl:template match="/"><out><xsl:apply-templates select="r/i[@n &gt; $min]"/></out></xsl:template>
  <xsl:template match="i"><x><xsl:value-of select="@n"/></x></xsl:template>
</xsl:stylesheet>"#;

    #[test]
    fn each_expression_gets_a_window_and_its_parts_map_back_to_the_text() {
        let sheet = sheet_of(SHEET);
        assert_eq!(sheet.templates.len(), 2);
        assert_eq!(sheet.templates[0].label, "match=\"/\"");
        let labels: Vec<&str> = sheet.expressions.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["param/@select", "template/@match", "apply-templates/@select", "template/@match", "value-of/@select"]);
        let select = &sheet.expressions[2];
        let window = select.window.clone().expect("moved");
        assert!(window.start >= sheet.base);
        // The engine's value is `r/i[@n > $min]`: the `>` maps back to `&gt;`.
        assert_eq!(sheet.virtual_source.get(window.clone()), Some("r/i[@n > $min]"));
        let gt = window.start + 7;
        assert_eq!(sheet.text(&(gt..gt + 1)), "&gt;");
        assert_eq!(sheet.text(&(gt + 2..gt + 6)), "$min");
        assert_eq!(sheet.text(&window), "r/i[@n &gt; $min]");
        // A place in the text resolves to the part there; one in a template outside its expressions to the template.
        let min = SHEET.find("$min").expect("there");
        assert_eq!(sheet.resolve(min), Some(Target::At(gt + 2)));
        let template = SHEET.find("<xsl:template match=\"i\"").expect("there");
        assert_eq!(sheet.resolve(template), Some(Target::Template(1)), "a template's start (its match is on the line)");
        let x = SHEET.find("<x>").expect("there");
        assert_eq!(sheet.resolve(x), Some(Target::Instruction(6)), "the first instruction on the rest of the line");
        let value_of = SHEET.find("<xsl:value-of").expect("there");
        assert_eq!(sheet.resolve(value_of), Some(Target::Instruction(7)), "an instruction before its expression on the line");
        assert_eq!(sheet.instruction(6).map(|i| i.0), Some("<x>"));
        let after = SHEET.find("</xsl:template>\n</xsl").expect("there");
        assert_eq!(sheet.resolve(after), Some(Target::Template(1)), "nothing more on the line: the template it is in");
        assert_eq!(sheet.resolve(0), None, "the stylesheet element is not in a template");
        // The engine's copy keeps the param (the engine implements it) and compiles.
        assert!(sheet.engine.contains("xsl:param"));
        assert!(crate::xslt::compile(&sheet.engine, &Sources::default()).is_ok());
    }
}
