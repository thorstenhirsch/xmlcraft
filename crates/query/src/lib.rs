#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! XPath 3.1 over XML documents for XmlCraft, on the `xee` engine.
//!
//! - **Layer:** L4, no UI and no I/O, so it compiles for the web.
//! - [`evaluate`] runs an expression with the document as the context and returns the items of the result: for a node its kind, name,
//!   path (as `fn:path` writes it) and its place in the text; for a value its type and its XPath representation.
//! - [`profile`] runs an expression with the engine's hook and says, for each part of the expression, how often it was evaluated, what
//!   it produced and what it cost; [`debug`] runs one on a worker thread that stops at steps and breakpoints and shows its state.
//!   [`profile_program`] and [`debug::Debugger::start_program`] do the same for a program another language compiled to the engine
//!   (XQuery), with what it says about its program ([`ProgramInfo`]).
//! - The engine is XPath 3.1's. XPath 1.0, 2.0 and 3.0 are subsets of it; an expression of an older version runs under 3.1's rules
//!   (1.0's compatibility mode, where the results differ, is not implemented).
//! - Errors carry their W3C code (`XPST0003`, `FOAR0001`), say whether they came from compiling or running, and the place in the
//!   expression.

mod calls;
pub mod debug;
mod prefixes;
mod probe;
mod profile;
mod program;
mod schema_xpath;
mod source_map;
mod stack;
mod syntax_message;
mod trace;
mod transform_fn;
mod xslt;
mod xslt_backmap;
mod xslt_files;
mod xslt_map;
mod xslt_output;
mod xslt_profile;

use std::ops::Range;

use xee_interpreter::interpreter::Program;
use xee_interpreter::interpreter::hook::Hook;
use xee_xpath::context::{DynamicContext, StaticContextBuilder};
use xee_xpath::{Documents, Item, Itemable, Queries, Query};
use xot::{Value as XotValue, Xot};

pub use prefixes::declare_missing_prefixes;
pub use profile::{Limits, Profile, ProfileNode, profile};
pub use program::{FunctionCost, FunctionInfo, LetInfo, LoopInfo, ProfileHook, ProgramInfo, ProgramProfile, failed_profile, profile_program};
pub use schema_xpath::{SchemaXPath, SchemaXPathLimits};
pub use source_map::SourceMap;
pub use trace::{Step, Trace, trace};
pub use transform_fn::register_transform;
pub use xslt::{
    DeclaredParam, MAX_OUTPUT_BYTES, MAX_PARAMS, MAX_STYLESHEET_DEPTH, Param, ParamValue, TransformError, Transformed, declared_params,
    declared_params_from, literal_default, transform, transform_for_conformance, transform_from, transform_with,
};
pub use xslt_backmap::{BackMapping, MAX_MAPPED_ENTRIES, MappedEntry, MappedInstruction, MappedKind, MappedModule, transform_mapped};
pub use xslt_files::{Sources, XsltFile, XsltFiles};
pub use xslt_map::TemplateInfo;
pub use xslt_output::Method as OutputMethod;
pub use xslt_profile::{InstructionProfile, TemplateProfile, XsltProfile, xslt_profile, xslt_profile_from};

/// What to evaluate with.
#[derive(Clone, Debug)]
pub struct Options {
    /// Prefixes the expression may use besides the standard ones (`xs`, `fn`, `map`, `array`, `math`, `xml`): `(prefix, namespace)`.
    pub namespaces: Vec<(String, String)>,
    /// The most items returned (the rest are counted).
    pub max_items: usize,
    /// The most characters of the text of one item.
    pub max_text: usize,
    /// The most characters of text in all the items listed. It is a soft stop: once it is passed no more items are listed (they are still
    /// counted), but the item that passed it is listed in full, so the total can be over by up to `max_text`.
    pub max_total_text: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { namespaces: Vec::new(), max_items: 10_000, max_text: 100_000, max_total_text: 4_000_000 }
    }
}

/// Where an error came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The document was not read.
    Document,
    /// The expression did not compile (syntax, unknown function or prefix, type error found early).
    Compile,
    /// The expression failed while running.
    Run,
}

/// Why an evaluation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryError {
    pub phase: Phase,
    /// The W3C error code, such as `XPST0003`; empty for a document that cannot be read.
    pub code: String,
    pub message: String,
    /// Where in the expression (a byte range), when the engine says.
    pub span: Option<Range<usize>>,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code.is_empty() { f.write_str(&self.message) } else { write!(f, "{}: {}", self.code, self.message) }
    }
}

impl std::error::Error for QueryError {}

/// One item of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultItem {
    /// `element`, `attribute`, `text`, `comment`, `processing-instruction`, `document`, `namespace`; for a value its type (`xs:string`,
    /// `xs:integer`, …); `map`, `array` or `function`.
    pub kind: String,
    /// For a node its name (`item`, `Q{urn:x}item` when it has a namespace); empty for the others.
    pub name: String,
    /// For a node its path as `fn:path` writes it (`/r[1]/i[2]/@n`, `/Q{urn:x}r[1]`).
    pub path: Option<String>,
    /// For a node, where it is in the text (when the text is well-formed enough to know).
    pub span: Option<Range<usize>>,
    /// The value: for a node its XML (an attribute `n="1"`, text its characters), for a value its XPath representation.
    pub text: String,
    /// A node whose place in the text is not known (its elements are nested deeper than the map goes, or the text is not
    /// well-formed enough).
    pub unmapped: bool,
    /// `text` was cut at `Options::max_text` characters.
    pub cut: bool,
}

/// The result of an evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluated {
    pub items: Vec<ResultItem>,
    /// How many items the result has (more than `items.len()` when it was cut at `Options::max_items`).
    pub count: usize,
}

fn error_of(phase: Phase, e: &xee_xpath::error::Error) -> QueryError {
    let code = e.error.code();
    let message = e.error.message();
    QueryError { phase, message: if message.is_empty() { code.clone() } else { message.to_owned() }, code, span: span_of(e.span) }
}

fn span_of(span: Option<xee_xpath::error::SourceSpan>) -> Option<Range<usize>> {
    span.map(|s| s.range())
}

/// A document read once, to evaluate many expressions on (Schematron runs hundreds of them on one document).
pub struct Prepared {
    documents: Documents,
    document: xee_xpath::DocumentHandle,
    map: SourceMap,
    source: String,
}

impl Prepared {
    /// Read `xml`. The engine does not read a DOCTYPE: it is blanked, byte for byte, so that nothing else moves.
    pub fn new(xml: &str) -> Result<Prepared, QueryError> {
        let mut documents = Documents::new();
        let readable = without_doctype(xml);
        let document = documents.add_string_without_uri(&readable).map_err(|e| QueryError {
            phase: Phase::Document,
            code: String::new(),
            message: format!("the document cannot be read: {e}"),
            span: None,
        })?;
        Ok(Prepared { documents, document, map: SourceMap::of(xml), source: xml.to_owned() })
    }

    /// Evaluate `expression` with the document as the context item.
    pub fn evaluate(&mut self, expression: &str, options: &Options) -> Result<Evaluated, QueryError> {
        let query = compile_query(expression, options)?;
        let sequence = query.execute(&mut self.documents, self.document).map_err(|e| error_of(Phase::Run, &e))?;
        Ok(collect(&sequence, query.program(), self.documents.xot(), &self.map, options, &self.source, self.root()))
    }

    /// The document's node in the engine's tree. A node of a result has a place in the text only when it is under it: `parse-xml`,
    /// `json-to-xml` and the like make others.
    fn root(&self) -> Option<xot::Node> {
        self.documents.document_node(self.document)
    }

    /// [`Prepared::evaluate`], with the compiled expression taken from `cache` when it is there (and put there when it is not): for
    /// expressions that are run again on other documents, such as the rules of a Schematron schema.
    pub fn evaluate_cached(&mut self, expression: &str, options: &Options, cache: &mut QueryCache) -> Result<Evaluated, QueryError> {
        let query = cache.get(expression, options)?;
        let sequence = query.execute(&mut self.documents, self.document).map_err(|e| error_of(Phase::Run, &e))?;
        Ok(collect(&sequence, query.program(), self.documents.xot(), &self.map, options, &self.source, self.root()))
    }

    /// [`Prepared::evaluate`] stopped after `max_steps` engine instructions: for an expression from somewhere it may not be trusted
    /// to come to an end.
    pub fn evaluate_bounded(&mut self, expression: &str, options: &Options, max_steps: u64) -> Result<Evaluated, QueryError> {
        let (result, hook) = self.run_hooked(expression, options, |_, _, _, _| Steps { left: max_steps })?;
        match result {
            Err(e) if hook.left == 0 => Err(QueryError { message: format!("stopped after {max_steps} steps"), ..e }),
            done => done,
        }
    }

    /// Compile `expression`, then run it with the document as the context item and the hook `make` builds from the compiled program
    /// (it may read the map of the document and its text while the run goes on). The outer error is a compile error; the result of
    /// the run comes back with the hook.
    pub(crate) fn run_hooked<'p, H: Hook>(
        &'p mut self,
        expression: &str,
        options: &Options,
        make: impl FnOnce(&Program, &'p SourceMap, &'p str, Option<xot::Node>) -> H,
    ) -> Result<(Result<Evaluated, QueryError>, H), QueryError> {
        let root = self.root();
        let Prepared { documents, document, map, source } = self;
        let query = compile_query(expression, options)?;
        let program = query.program();
        let mut hook = make(program, map, source, root);
        let item = document.to_item(documents).map_err(|e| error_of(Phase::Run, &e))?;
        let mut builder = query.dynamic_context_builder(documents);
        builder.context_item(item);
        let context = builder.build();
        let runnable = program.runnable(&context);
        let outcome = runnable.many_with_hook(documents.xot_mut(), &mut hook);
        let result = match outcome {
            Ok(sequence) => Ok(collect(&sequence, program, documents.xot(), map, options, source, root)),
            Err(e) => Err(error_of(Phase::Run, &e)),
        };
        Ok((result, hook))
    }
}

/// Counts the instructions of a run and stops it after a number of them.
pub(crate) struct Steps {
    pub(crate) left: u64,
}

impl xee_interpreter::interpreter::hook::Hook for Steps {
    fn before(&mut self, _at: &xee_interpreter::interpreter::hook::At<'_, '_>) -> xee_interpreter::error::Result<()> {
        match self.left.checked_sub(1) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => Err(xee_interpreter::error::Error::XPDY0130),
        }
    }
}

/// An expression and the namespaces it was compiled with.
type CacheKey = (String, Vec<(String, String)>);
type CachedQuery = std::rc::Rc<xee_xpath::query::SequenceQuery>;

/// Compiled expressions kept for [`Prepared::evaluate_cached`], by the expression's text and the namespaces it was compiled with (all
/// that compiling depends on), so a changed expression is a new entry and never meets an old program. A compile error is kept too.
///
/// It is bounded: at most `max_entries` expressions of at most `max_bytes` of text in all (an expression longer than that is compiled
/// and not kept); when one more would not fit, everything is dropped and the cache fills again. The engine's programs cannot be shared
/// between threads, so a cache belongs to one thread (it is neither `Send` nor `Sync`).
pub struct QueryCache {
    entries: std::collections::HashMap<CacheKey, Result<CachedQuery, QueryError>>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    hits: u64,
    misses: u64,
}

impl QueryCache {
    /// An empty cache with room for `max_entries` expressions of `max_bytes` of text in all.
    pub fn new(max_entries: usize, max_bytes: usize) -> QueryCache {
        QueryCache { entries: std::collections::HashMap::new(), bytes: 0, max_entries, max_bytes, hits: 0, misses: 0 }
    }

    /// How many expressions it holds, and their text's bytes.
    pub fn size(&self) -> (usize, usize) {
        (self.entries.len(), self.bytes)
    }

    /// How many lookups found their expression, and how many did not.
    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    /// Drop everything it holds.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn get(&mut self, expression: &str, options: &Options) -> Result<CachedQuery, QueryError> {
        let key = (expression.to_owned(), options.namespaces.clone());
        if let Some(found) = self.entries.get(&key) {
            self.hits = self.hits.saturating_add(1);
            return found.clone();
        }
        self.misses = self.misses.saturating_add(1);
        let compiled = compile_query(expression, options).map(std::rc::Rc::new);
        let cost = key.0.len().saturating_add(key.1.iter().map(|(p, u)| p.len().saturating_add(u.len())).sum::<usize>());
        if cost <= self.max_bytes && self.max_entries > 0 {
            if self.entries.len() >= self.max_entries || self.bytes.saturating_add(cost) > self.max_bytes {
                self.clear();
            }
            self.bytes = self.bytes.saturating_add(cost);
            self.entries.insert(key, compiled.clone());
        }
        compiled
    }
}

fn static_context(options: &Options) -> StaticContextBuilder<'_> {
    let mut builder = StaticContextBuilder::default();
    for (prefix, uri) in &options.namespaces {
        builder.add_namespace(prefix, uri);
    }
    builder
}

/// The items of a result, described and cut as `options` says.
fn collect(
    sequence: &xee_xpath::Sequence,
    program: &Program,
    xot: &Xot,
    map: &SourceMap,
    options: &Options,
    source: &str,
    root: Option<xot::Node>,
) -> Evaluated {
    collect_in(sequence, program, xot, map, options, source, root.map_or(Owner::None, Owner::Tree))
}

/// Describe the items of a result for XmlCraft's other query languages (XQuery). Nodes of the tree under `document` get their path and
/// their place in `source` (through `map`); other nodes (built by the query) have neither and are shown serialized.
///
/// `program` is the program the result came from: a function item is an index into its functions.
pub fn describe_items(
    sequence: &xee_xpath::Sequence,
    program: &Program,
    xot: &Xot,
    document: Option<(&SourceMap, &str, xot::Node)>,
    options: &Options,
) -> Evaluated {
    match document {
        Some((map, source, root)) => collect_in(sequence, program, xot, map, options, source, Owner::Tree(root)),
        None => collect_in(sequence, program, xot, &SourceMap::of(""), options, "", Owner::None),
    }
}

/// Which nodes of a result are from the document (have a path and a place in its text).
#[derive(Clone, Copy)]
enum Owner {
    /// Those of the tree with this root.
    Tree(xot::Node),
    /// None (there is no document).
    None,
}

/// `xml` as the engine reads it: its DOCTYPE declaration blanked (see [`Prepared::new`]).
pub fn readable_document(xml: &str) -> String {
    without_doctype(xml)
}

fn collect_in(
    sequence: &xee_xpath::Sequence,
    program: &Program,
    xot: &Xot,
    map: &SourceMap,
    options: &Options,
    source: &str,
    root: Owner,
) -> Evaluated {
    // A context to write maps, arrays and functions with: the engine's writer wants one, of the program that made them.
    let builder = program.dynamic_context_builder();
    let display = builder.build();
    let mut items = Vec::new();
    let mut count = 0;
    let mut total = 0usize;
    for item in sequence.iter() {
        count += 1;
        if items.len() < options.max_items && total < options.max_total_text {
            let described = describe(&item, xot, map, options, source, Some(&display), root);
            total = total.saturating_add(described.text.chars().count());
            items.push(described);
        }
    }
    Evaluated { items, count }
}

/// Compile `expression` without running it: whether the engine reads it (its syntax, its functions and their arities, the prefixes it
/// uses, the variables it names).
pub fn compile(expression: &str, options: &Options) -> Result<(), QueryError> {
    compile_query(expression, options).map(|_| ())
}

/// The engine's compiled `expression`, compiled on a stack sized for it (`stack`, #220).
fn compile_query(expression: &str, options: &Options) -> Result<xee_xpath::query::SequenceQuery, QueryError> {
    register_transform();
    stack::for_expression(expression, || Queries::new(static_context(options)).sequence(expression)).map_err(|e| {
        let mut error = error_of(Phase::Compile, &e);
        // The parser says only that it is no expression (the limits it has say what they are themselves).
        if e.error == xee_xpath::error::ErrorValue::XPST0003 {
            error.message = syntax_message::describe(expression, error.span.clone());
        }
        error
    })
}

/// Evaluate `expression` with the document `xml` as the context item.
pub fn evaluate(xml: &str, expression: &str, options: &Options) -> Result<Evaluated, QueryError> {
    Prepared::new(xml)?.evaluate(expression, options)
}

fn describe(item: &Item, xot: &Xot, map: &SourceMap, options: &Options, source: &str, display: Option<&DynamicContext>, root: Owner) -> ResultItem {
    let (kind, name, path, span, text) = match item {
        Item::Node(node) if !belongs(xot, *node, root) => {
            // A node the query built: no path, no place; shown serialized.
            let kind = match xot.value(*node) {
                XotValue::Document => "document",
                XotValue::Element(_) => "element",
                XotValue::Attribute(_) => "attribute",
                XotValue::Text(_) => "text",
                XotValue::Comment(_) => "comment",
                XotValue::ProcessingInstruction(_) => "processing-instruction",
                XotValue::Namespace(_) => "namespace",
            };
            let name = match xot.value(*node) {
                XotValue::Element(e) => qualified(xot, e.name()),
                XotValue::Attribute(a) => qualified(xot, a.name()),
                XotValue::ProcessingInstruction(p) => xot.local_name_str(p.target()).to_owned(),
                _ => String::new(),
            };
            let text = match xot.value(*node) {
                XotValue::Attribute(a) => format!("{}=\"{}\"", qualified(xot, a.name()), a.value()),
                XotValue::Text(_) | XotValue::Namespace(_) => xot.string_value(*node),
                _ => xot.to_string(*node).map_or_else(|_| xot.string_value(*node), xee_interpreter::xml::keep_white_space),
            };
            (kind.to_owned(), name, None, None, text)
        }
        Item::Node(node) => {
            let (kind, name) = match xot.value(*node) {
                XotValue::Document => ("document", String::new()),
                XotValue::Element(e) => ("element", qualified(xot, e.name())),
                XotValue::Attribute(a) => ("attribute", qualified(xot, a.name())),
                XotValue::Text(_) => ("text", String::new()),
                XotValue::Comment(_) => ("comment", String::new()),
                XotValue::ProcessingInstruction(p) => ("processing-instruction", xot.local_name_str(p.target()).to_owned()),
                XotValue::Namespace(_) => ("namespace", String::new()),
            };
            let span = map.place(&way_of(xot, *node));
            // A node is shown as it is written in the text when its place is known (a serialization would add the namespace
            // declarations in scope, resolve references, and change the quotes).
            let written =
                span.as_ref().filter(|_| !matches!(xot.value(*node), XotValue::Text(_))).and_then(|s| source.get(s.clone())).map(str::to_owned);
            let text = written.unwrap_or_else(|| match xot.value(*node) {
                XotValue::Attribute(a) => format!("{}=\"{}\"", qualified(xot, a.name()), a.value()),
                XotValue::Text(_) | XotValue::Namespace(_) => xot.string_value(*node),
                _ => xot.to_string(*node).map_or_else(|_| xot.string_value(*node), xee_interpreter::xml::keep_white_space),
            });
            (kind.to_owned(), name, Some(path_of(xot, *node)), span, text)
        }
        Item::Atomic(a) => (atomic_type(a).to_owned(), String::new(), None, None, a.xpath_representation()),
        Item::Function(f) => {
            let kind = match f {
                xee_xpath::function::Function::Map(_) => "map",
                xee_xpath::function::Function::Array(_) => "array",
                _ => "function",
            };
            let text = match display {
                Some(context) => item.display_representation(xot, context).unwrap_or_else(|_| kind.to_owned()),
                None => kind.to_owned(),
            };
            (kind.to_owned(), String::new(), None, None, text)
        }
    };
    let (text, cut) = cut(text, options.max_text);
    let unmapped = path.is_some() && span.is_none();
    ResultItem { kind, name, path, span, unmapped, text, cut }
}

/// `xml` with its DOCTYPE declaration (and the internal subset) replaced by spaces of the same length.
fn without_doctype(xml: &str) -> String {
    let parsed = xmlcraft_syntax::parse(xml);
    let root = parsed.syntax();
    let Some(doctype) = root.children().find(|n| n.kind() == xmlcraft_syntax::SyntaxKind::Doctype) else { return xml.to_owned() };
    let (start, end) = (usize::from(doctype.text_range().start()), usize::from(doctype.text_range().end()));
    match (xml.get(..start), xml.get(start..end), xml.get(end..)) {
        (Some(before), Some(declaration), Some(after)) => {
            // (Line breaks stay, so lines are where they were.)
            // (A space for each byte, so that the places of the rest of the text do not move.)
            let blank: String =
                declaration.chars().map(|c| if matches!(c, '\n' | '\r') { c.to_string() } else { " ".repeat(c.len_utf8()) }).collect();
            format!("{before}{blank}{after}")
        }
        _ => xml.to_owned(),
    }
}

fn cut(text: String, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text, false);
    }
    (text.chars().take(max).collect(), true)
}

fn qualified(xot: &Xot, name: xot::NameId) -> String {
    let (local, namespace) = xot.name_ns_str(name);
    if namespace.is_empty() { local.to_owned() } else { format!("Q{{{namespace}}}{local}") }
}

/// What kind of step a node is among its siblings: its kind and its name (the target of a processing instruction).
fn sort_of(xot: &Xot, node: xot::Node) -> (u8, String) {
    match xot.value(node) {
        XotValue::Element(e) => (1, qualified(xot, e.name())),
        XotValue::Text(_) => (2, String::new()),
        XotValue::Comment(_) => (3, String::new()),
        XotValue::ProcessingInstruction(p) => (4, xot.local_name_str(p.target()).to_owned()),
        _ => (0, String::new()),
    }
}

/// The path of a node as `fn:path` writes it.
fn path_of(xot: &Xot, node: xot::Node) -> String {
    let mut steps: Vec<String> = Vec::new();
    let mut current = Some(node);
    while let Some(n) = current {
        let parent = xot.parent(n);
        let step = match xot.value(n) {
            XotValue::Document => break,
            XotValue::Attribute(a) => format!("@{}", qualified(xot, a.name())),
            // (The engine has no namespace axis, so a namespace node does not occur in a result.)
            XotValue::Namespace(_) => "namespace::*".to_owned(),
            _ => {
                let sort = sort_of(xot, n);
                let position = parent.map_or(1, |p| xot.children(p).take_while(|c| *c != n).filter(|c| sort_of(xot, *c) == sort).count() + 1);
                let label = match sort.0 {
                    1 => sort.1,
                    2 => "text()".to_owned(),
                    3 => "comment()".to_owned(),
                    _ => format!("processing-instruction({})", sort.1),
                };
                format!("{label}[{position}]")
            }
        };
        steps.push(step);
        current = parent;
    }
    steps.reverse();
    format!("/{}", steps.join("/"))
}

/// The way down to a node as [`SourceMap`] names it.
fn way_of(xot: &Xot, node: xot::Node) -> String {
    let mut steps: Vec<String> = Vec::new();
    let mut current = Some(node);
    while let Some(n) = current {
        let Some(parent) = xot.parent(n) else { break };
        let step = if let XotValue::Attribute(_) = xot.value(n) {
            format!("@{}", xot.attribute_nodes(parent).position(|a| a == n).unwrap_or(0))
        } else {
            xot.children(parent).take_while(|c| *c != n).count().to_string()
        };
        steps.push(step);
        current = Some(parent);
    }
    steps.reverse();
    steps.join("/")
}

fn atomic_type(a: &xee_xpath::Atomic) -> &'static str {
    use xee_xpath::Atomic as A;
    match a {
        A::Untyped(_) => "xs:untypedAtomic",
        A::String(..) => "xs:string",
        A::Float(_) => "xs:float",
        A::Double(_) => "xs:double",
        A::Decimal(_) => "xs:decimal",
        A::Integer(..) => "xs:integer",
        A::Duration(_) => "xs:duration",
        A::YearMonthDuration(_) => "xs:yearMonthDuration",
        A::DayTimeDuration(_) => "xs:dayTimeDuration",
        A::DateTime(_) => "xs:dateTime",
        A::DateTimeStamp(_) => "xs:dateTimeStamp",
        A::Time(_) => "xs:time",
        A::Date(_) => "xs:date",
        A::GYearMonth(_) => "xs:gYearMonth",
        A::GYear(_) => "xs:gYear",
        A::GMonthDay(_) => "xs:gMonthDay",
        A::GMonth(_) => "xs:gMonth",
        A::GDay(_) => "xs:gDay",
        A::Boolean(_) => "xs:boolean",
        A::Binary(..) => "xs:base64Binary",
        A::QName(_) => "xs:QName",
    }
}

fn belongs(xot: &Xot, node: xot::Node, owner: Owner) -> bool {
    match owner {
        Owner::Tree(root) => xot.root(node) == root,
        Owner::None => false,
    }
}
