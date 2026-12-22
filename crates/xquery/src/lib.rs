#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! XQuery 3.1 for XmlCraft, on the `xee` engine.
//!
//! - **Layer:** L4, no UI and no I/O, so it compiles for the web.
//! - `xee` implements XPath 3.1 (its data model, its function library, its bytecode interpreter) but has no XQuery. This crate
//!   reads XQuery itself ([`parse`]: a hand-written parser for the whole XQuery 3.1 grammar except Full-Text and Update) and
//!   compiles the tree to `xee`'s intermediate representation ([`compile`]), so XQuery runs on the same machinery as XmlCraft's
//!   XPath: the same functions, the same results, the same profiler and debugger hooks. `docs/architecture.md` ("Query engines")
//!   records the decision and what the vendored interpreter carries for it.
//! - [`evaluate`] runs a query with an optional context document and returns the items (as [`xmlcraft_query::ResultItem`]s:
//!   nodes of the document with their path and place, nodes the query built shown serialized) and, when asked, the result
//!   serialized as XML, text, JSON or the adaptive method.
//! - [`profile`] runs a query with the profiler: each part of the query, each FLWOR clause and each declared function with its hits
//!   and what it cost, with places in the query's text. [`debug`] runs one in the debugger (`xmlcraft_query::debug`): it stops at the
//!   parts of the query and at breakpoints, and shows the call stack of the declared functions with their arguments, the variables
//!   in scope, the context item and the result so far.
//! - Errors carry their W3C code (`XPST0003`, `XPTY0004`, `XQDY0025`, …), say whether they came from compiling or running, and
//!   the place in the query.
//! - Library modules (`import module`, [`modules`]) are read through the caller's [`ModuleResolver`]; an import it cannot
//!   resolve is XQST0059.
//! - The XQuery Update Facility 3.0 is read and its static rules are checked ([`update`]: the categories of expressions,
//!   XUST0001, XUST0003, XUST0026, XUST0032, XUST0033, XUST0034).
//! - Not supported (refused with their codes, never silently ignored): schema import and `validate` (XQST0009, XQST0075: the
//!   engine is not schema-aware), external functions, collations other than the codepoint
//!   collation (XQST0038), Full-Text (not parsed).

pub mod ast;
mod compile;
mod debug;
mod edits;
pub mod highlight;
mod inspect;
pub mod modules;
pub mod parse;
mod prelude;
mod profile;
mod pul;
mod update;
mod update_prelude;

use std::sync::OnceLock;

use xee_interpreter::context::StaticContextBuilder;
use xee_interpreter::interpreter::hook::{At, Hook};
use xee_interpreter::sequence::{QNameOrString, SerializationParameters};
use xee_xpath::Documents;
pub use xmlcraft_query::{Evaluated, ParamValue, Phase, QueryError, ResultItem};

pub use ast::Module;
pub use compile::CompileError;
pub use debug::debug;
pub use edits::TextEdit;
pub use inspect::{ClauseInfo, ClauseKind};
pub use modules::{MemoryModules, ModuleResolver, ModuleSource, Modules};
pub use parse::ParseError;
pub use profile::{ClauseProfile, FunctionProfile, XqueryProfile, profile};
pub use pul::Kind as UpdateKind;
pub use xmlcraft_query::{FunctionCost, Limits};

/// The namespace of the errors XmlCraft's limits raise (`try`/`catch` does not catch them).
pub const LIMIT_NAMESPACE: &str = "http://xmlcraft.org/ns/limit";

/// How a result is serialized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Serialization {
    /// The XML output method (nodes as markup, atomic values as text, separated by spaces).
    Xml,
    /// The string values of the items, separated by spaces.
    Text,
    /// The JSON output method (maps, arrays, numbers, strings, booleans; nodes as XML strings).
    Json,
    /// The adaptive method: each item as XPath writes it, one per line.
    Adaptive,
}

impl Serialization {
    pub fn parse(s: &str) -> Option<Serialization> {
        match s {
            "xml" => Some(Serialization::Xml),
            "text" => Some(Serialization::Text),
            "json" => Some(Serialization::Json),
            "adaptive" => Some(Serialization::Adaptive),
            _ => None,
        }
    }
}

/// A value for an external variable (`declare variable $name external;`).
#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    /// The variable's name as the query writes it, without `$` (`limit`, or `Q{urn:x}limit`).
    pub name: String,
    pub value: ParamValue,
}

/// What to evaluate with.
#[derive(Clone, Debug)]
pub struct Options {
    /// Prefixes the query may use besides the predeclared ones: `(prefix, namespace)`.
    pub namespaces: Vec<(String, String)>,
    /// Values for external variables.
    pub variables: Vec<Variable>,
    /// Documents `fn:doc` can open, by URI: `(uri, xml)`. Nothing else is read (no files, no network).
    pub documents: Vec<(String, String)>,
    /// How the result is serialized, if at all.
    pub serialize: Option<Serialization>,
    /// The most interpreter steps a run may take before it is stopped (`XMLC0001`).
    pub max_steps: u64,
    /// The most items listed, characters of one item, characters in all (as [`xmlcraft_query::Options`]).
    pub max_items: usize,
    pub max_text: usize,
    pub max_total_text: usize,
    /// The most bytes of serialized output.
    pub max_output: usize,
    /// Where library modules are found for `import module` (none: an import is XQST0059).
    pub modules: Option<Modules>,
    /// The location of the query (a path or a URI; empty when it has none): what the location hints of its imports are relative to.
    pub location: String,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            namespaces: Vec::new(),
            variables: Vec::new(),
            documents: Vec::new(),
            serialize: None,
            max_steps: 50_000_000,
            max_items: 10_000,
            max_text: 100_000,
            max_total_text: 4_000_000,
            max_output: 16 * 1024 * 1024,
            modules: None,
            location: String::new(),
        }
    }
}

/// The result of a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub result: Evaluated,
    /// The result serialized as [`Options::serialize`] asked (cut at [`Options::max_output`] bytes).
    pub serialized: Option<String>,
}

fn compile_error(code: &str, message: String, span: Option<std::ops::Range<usize>>) -> QueryError {
    QueryError { phase: Phase::Compile, code: code.to_owned(), message, span }
}

fn from_parse(e: ParseError) -> QueryError {
    compile_error(e.code, e.message, Some(e.span))
}

fn from_compile(e: CompileError) -> QueryError {
    compile_error(&e.code, e.message, e.span)
}

fn run_error(e: &xee_interpreter::error::SpannedError) -> QueryError {
    let code = e.error.code();
    let message = e.error.message();
    let span = e.span.map(|s| s.range()).filter(|r| r.end > 0);
    QueryError { phase: Phase::Run, message: if message.is_empty() { code.clone() } else { message.to_owned() }, code, span }
}

/// Read a query: its syntax tree, or the first static error the parser finds.
pub fn parse(query: &str, options: &Options) -> Result<Module, QueryError> {
    parse::parse(query, &options.namespaces).map_err(from_parse)
}

/// Read a query and check the static rules of the XQuery Update Facility: whether its body is an updating expression (it returns
/// changes to make), or the first static error (XUST0001 and the others of [`update`]).
pub fn is_updating(query: &str, options: &Options) -> Result<bool, QueryError> {
    let module = parse(query, options)?;
    if !update::may_use(query) {
        return Ok(false);
    }
    update::analyse(&module).map(|a| a.updating).map_err(from_compile)
}

fn prelude() -> Result<&'static Module, QueryError> {
    static PRELUDE: OnceLock<Result<Module, ParseError>> = OnceLock::new();
    PRELUDE
        .get_or_init(|| parse::parse(prelude::PRELUDE, &[]))
        .as_ref()
        .map_err(|e| compile_error("XMLC0002", format!("the XQuery prelude does not parse: {}", e.message), None))
}

/// The prelude with the functions of the Update Facility (compiled only for queries that use it).
fn update_prelude() -> Result<&'static Module, QueryError> {
    static PRELUDE: OnceLock<Result<Module, ParseError>> = OnceLock::new();
    PRELUDE
        .get_or_init(|| parse::parse(&format!("{}{}", prelude::PRELUDE, update_prelude::UPDATE_FUNCTIONS), &[]))
        .as_ref()
        .map_err(|e| compile_error("XMLC0002", format!("the XQuery update prelude does not parse: {}", e.message), None))
}

fn variable_name(v: &Variable, namespaces: &[(String, String)]) -> Result<ast::Name, QueryError> {
    let n = v.name.trim().trim_start_matches('$');
    if let Some(rest) = n.strip_prefix("Q{")
        && let Some((uri, local)) = rest.split_once('}')
    {
        return Ok(ast::Name::new(local.to_owned(), uri.to_owned(), String::new()));
    }
    if let Some((prefix, local)) = n.split_once(':') {
        let uri = namespaces
            .iter()
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.clone())
            .or_else(|| parse::PREDECLARED.iter().find(|(p, _)| *p == prefix).map(|(_, u)| (*u).to_owned()))
            .ok_or_else(|| compile_error("XPST0081", format!("the prefix '{prefix}' of ${n} is not declared"), None))?;
        return Ok(ast::Name::new(local.to_owned(), uri, prefix.to_owned()));
    }
    Ok(ast::Name::new(n.to_owned(), String::new(), String::new()))
}

/// The prefixes the module declares in its prolog, with the caller's.
fn module_namespaces(module: &Module, options: &Options) -> Vec<(String, String)> {
    let mut out = options.namespaces.clone();
    for decl in &module.prolog {
        match &decl.value {
            ast::Decl::Namespace { prefix, uri } | ast::Decl::ModuleImport { prefix: Some(prefix), uri, .. } => {
                out.push((prefix.clone(), uri.clone()));
            }
            _ => {}
        }
    }
    if let Some((p, u)) = &module.library {
        out.push((p.clone(), u.clone()));
    }
    out
}

/// A compiled query.
struct Compiled {
    program: xee_interpreter::interpreter::Program,
    supplied: Vec<(ast::Name, ParamValue)>,
    /// Its syntax tree (what the profiler and the debugger name the program's parts by), after the Update Facility's expressions
    /// were rewritten ([`update`]).
    module: Module,
    /// Its body is an updating expression: the program returns a pair `[value, pending update list]`.
    updating: bool,
    /// Where `fn:unparsed-text` and `fn:json-doc` read (the module resolver, and the query's location).
    text: Option<(Modules, String)>,
}

/// Text resources read through the query's [`Modules`] (the same resolver, root confinement and budget as module imports).
struct QueryText {
    modules: Modules,
    base: String,
}

impl xee_interpreter::context::TextResources for QueryText {
    fn read(&self, href: &str) -> Result<Vec<u8>, String> {
        self.modules.0.text(href, &self.base)
    }
}

impl Compiled {
    /// Give a run's dynamic context the query's text resources.
    fn text_resources(&self, builder: &mut xee_interpreter::context::DynamicContextBuilder<'_>) {
        if let Some((modules, base)) = &self.text {
            builder.text_resources(std::rc::Rc::new(QueryText { modules: modules.clone(), base: base.clone() }));
        }
    }
}

impl Compiled {
    /// The compiled query, unless it is updating (whose changes [`update`] previews or applies).
    fn simple(self) -> Result<Compiled, QueryError> {
        if self.updating {
            return Err(compile_error(
                "XMLC0007",
                "the query is updating (it changes the document): preview or apply its changes instead of running it".into(),
                self.module.body.as_ref().map(|b| b.span.clone()),
            ));
        }
        Ok(self)
    }
}

/// The error of running a library module as if it were a query.
fn library_alone(module: &Module) -> QueryError {
    let (prefix, uri) = module.library.clone().unwrap_or_default();
    compile_error(
        "XPST0003",
        format!(
            "this is a library module (module namespace {prefix} = \"{uri}\"): it has no query body to run; import it from a main module (import module namespace {prefix} = \"{uri}\" at \"…\";)"
        ),
        Some(0..0),
    )
}

fn compile_query(query: &str, has_context: bool, options: &Options) -> Result<Compiled, QueryError> {
    compile_module(query, has_context, options, false)
}

/// Compile `query`; a library module only when `library_ok` (as if it were a main module with an empty body: its own static errors).
fn compile_module(query: &str, has_context: bool, options: &Options, library_ok: bool) -> Result<Compiled, QueryError> {
    let module = parse(query, options)?;
    if module.library.is_some() && !library_ok {
        return Err(library_alone(&module));
    }
    let loaded = modules::load(&module, options)?;
    // (Updating expressions are rewritten in the main module only: a library module that has one is refused.)
    for l in &loaded.libraries {
        if update::may_use(&l.text) {
            let uses = update::analyse(&l.module)
                .map_err(|e| modules::in_library(&e.code, &e.message, &l.location, &l.text, e.span.as_ref(), &l.origin))?
                .uses_update;
            if uses {
                return Err(modules::in_library(
                    "XMLC0005",
                    "updating expressions in library modules are not supported (only in the main module)",
                    &l.location,
                    &l.text,
                    None,
                    &l.origin,
                ));
            }
        }
    }
    let mut module = module;
    let analysis = if update::may_use(query) { update::analyse(&module).map_err(from_compile)? } else { update::Analysis::default() };
    let prelude = if analysis.uses_update {
        update::rewrite(&mut module, &analysis).map_err(from_compile)?;
        // (`copy … modify` copies and changes nodes through the interpreter's host function.)
        xee_interpreter::library::hidden_xquery::set_xquery_host(pul::host);
        update_prelude()?
    } else {
        prelude()?
    };
    xmlcraft_query::register_transform();
    let namespaces = module_namespaces(&module, options);
    // external variables declared by the query and given by the caller
    let mut supplied: Vec<(ast::Name, ParamValue)> = Vec::new();
    for v in &options.variables {
        let name = variable_name(v, &namespaces)?;
        let declared = std::iter::once(&module)
            .chain(loaded.libraries.iter().map(|l| &l.module))
            .flat_map(|m| m.prolog.iter())
            .any(|d| matches!(&d.value, ast::Decl::Variable { name: n, external: true, .. } if *n == name));
        if declared && !supplied.iter().any(|(n, _)| *n == name) {
            supplied.push((name, v.value.clone()));
        }
    }
    let names: Vec<ast::Name> = supplied.iter().map(|(n, _)| n.clone()).collect();
    let mut builder = StaticContextBuilder::default();
    for (p, u) in &namespaces {
        builder.add_namespace(p, u);
    }
    for decl in &module.prolog {
        if let ast::Decl::DefaultElementNamespace(uri) = &decl.value {
            builder.default_element_namespace(uri);
        }
    }
    builder.variable_names(names.clone());
    let mut sc = builder.build();
    decimal_formats(&module, &mut sc)?;
    // The engine passes the variables in the order of its set of names: the compiler takes them in that order too.
    let ordered: Vec<ast::Name> = sc.variable_names().iter().cloned().collect();
    let setup = compile::Setup { supplied: &ordered, has_context, namespaces: &namespaces, libraries: &loaded.libraries };
    let ir = compile::Compiler::new(&sc).module(&module, prelude, &setup).map_err(from_compile)?;
    // `xee`'s code generator panics on a loop whose body is too long to jump over (a very large query): that is an error of the
    // query here, not a crash (where panics unwind; on the web they abort).
    let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| xee_ir::compile_xpath(ir, sc))).map_err(|_| {
        compile_error("XMLC0004", "the query is too large to compile (a loop of it makes more code than the engine can jump over)".into(), None)
    })?;
    let program = compiled.map_err(|e| {
        let mut q = run_error(&e);
        q.phase = Phase::Compile;
        q
    })?;
    Ok(Compiled { program, supplied, module, updating: analysis.updating, text: options.modules.clone().map(|m| (m, options.location.clone())) })
}

/// The decimal formats the prolog declares (XQuery 3.1 §4.10), checked, into the static context for `fn:format-number`.
fn decimal_formats(module: &Module, sc: &mut xee_interpreter::context::StaticContext) -> Result<(), QueryError> {
    use xee_interpreter::context::{DecimalFormat, DecimalFormatError};
    use xot::xmlname::NameStrInfo;
    let mut seen: Vec<Option<ast::Name>> = Vec::new();
    for decl in &module.prolog {
        let ast::Decl::DecimalFormat { name, properties } = &decl.value else { continue };
        let span = Some(decl.span.clone());
        if seen.contains(name) {
            let what = name.as_ref().map_or_else(|| "the default decimal format".to_owned(), |n| format!("the decimal format {}", n.local_name()));
            return Err(compile_error("XQST0111", format!("{what} is declared twice"), span));
        }
        seen.push(name.clone());
        let format = DecimalFormat::from_properties(properties).map_err(|e| match e {
            DecimalFormatError::Unknown(p) | DecimalFormatError::Invalid(p) => {
                compile_error("XQST0097", format!("the value of the decimal format property '{p}' is not allowed"), span.clone())
            }
            DecimalFormatError::Conflict(p) => {
                compile_error("XQST0098", format!("the decimal format property '{p}' has the same character as another one"), span.clone())
            }
        })?;
        sc.add_decimal_format(name.clone(), format);
    }
    Ok(())
}

/// Compile `query` without running it: whether it reads and compiles (its syntax, its prolog, its functions and variables).
///
/// A library module is checked too (its declarations, compiled as they would be when a main module imports it); it cannot be run.
pub fn check(query: &str, options: &Options) -> Result<(), QueryError> {
    compile_module(query, true, options, true).map(|_| ())
}

/// Stops a run after a number of interpreter steps.
struct Budget {
    left: u64,
}

impl Hook for Budget {
    fn before(&mut self, _at: &At<'_, '_>) -> xee_interpreter::error::Result<()> {
        if self.left == 0 {
            let name = xot::xmlname::OwnedName::new("XMLC0001".to_owned(), LIMIT_NAMESPACE.to_owned(), String::new());
            return Err(xee_interpreter::error::Error::Application(Box::new(xee_interpreter::error::ApplicationError::new(
                name,
                "the query took too many steps and was stopped".to_owned(),
            ))));
        }
        self.left -= 1;
        Ok(())
    }
}

fn param_sequence(value: &ParamValue) -> xee_interpreter::sequence::Sequence {
    use xee_interpreter::atomic::Atomic;
    let atomic: Atomic = match value {
        ParamValue::String(s) => s.clone().into(),
        ParamValue::Boolean(b) => (*b).into(),
        ParamValue::Number(t) => {
            let t = t.trim();
            if let Ok(i) = t.parse::<ibig::IBig>() { i.into() } else { t.parse::<f64>().unwrap_or(f64::NAN).into() }
        }
    };
    atomic.into()
}

/// Evaluate `query`, with the document `context` (XML text) as the context item when there is one.
pub fn evaluate(query: &str, context: Option<&str>, options: &Options) -> Result<Outcome, QueryError> {
    let compiled = compile_query(query, context.is_some(), options)?.simple()?;
    evaluate_compiled(&compiled, context, options)
}

/// What [`run`] did with a query.
#[derive(Clone, Debug)]
pub enum Ran {
    /// A simple query: its result, as [`evaluate`] gives it.
    Evaluated(Outcome),
    /// An updating query: its changes, as [`update`] gives them (the options' serialization is not used).
    Updated(Box<Update>),
}

/// Read and compile `query` once, and run it as it is: [`update`] when it is updating, else [`evaluate`].
pub fn run(query: &str, context: Option<&str>, options: &Options) -> Result<Ran, QueryError> {
    let compiled = compile_query(query, context.is_some(), options)?;
    if compiled.updating {
        update_compiled(&compiled, context, options).map(|u| Ran::Updated(Box::new(u)))
    } else {
        evaluate_compiled(&compiled, context, options).map(Ran::Evaluated)
    }
}

fn evaluate_compiled(compiled: &Compiled, context: Option<&str>, options: &Options) -> Result<Outcome, QueryError> {
    let (mut documents, context_root) = documents_of(context, options)?;
    let builder = dynamic_context(compiled, &documents, context_root);
    let dynamic = builder.build();
    let runnable = compiled.program.runnable(&dynamic);
    let mut budget = Budget { left: options.max_steps };
    let sequence = runnable.many_with_hook(documents.xot_mut(), &mut budget).map_err(|e| run_error(&e))?;
    fix_result_prefixes(&sequence, &mut documents, context_root);
    let serialized = match options.serialize {
        None => None,
        Some(method) => Some(serialize(&sequence, method, documents.xot_mut(), &dynamic, options.max_output).map_err(|e| QueryError {
            phase: Phase::Run,
            code: e.code(),
            message: e.message().to_owned(),
            span: None,
        })?),
    };
    let result = describe_result(&sequence, &compiled.program, &documents, context, context_root, options);
    Ok(Outcome { result, serialized })
}

/// The dynamic context of a run of a compiled query (to build): its documents, the context item and the values of the external
/// variables.
fn dynamic_context<'p>(
    compiled: &'p Compiled,
    documents: &Documents,
    root: Option<xot::Node>,
) -> xee_interpreter::context::DynamicContextBuilder<'p> {
    let mut builder = compiled.program.dynamic_context_builder();
    compiled.text_resources(&mut builder);
    builder.documents(documents.documents().clone());
    if let Some(root) = root {
        builder.context_node(root);
    }
    let mut variables = xee_interpreter::context::Variables::default();
    for (name, value) in &compiled.supplied {
        variables.insert(name.clone(), param_sequence(value));
    }
    builder.variables(variables);
    builder
}

/// Constructed elements of a result get prefixes for namespaces nothing declared, so that they serialize.
fn fix_result_prefixes(sequence: &xee_interpreter::sequence::Sequence, documents: &mut Documents, context_root: Option<xot::Node>) {
    let xot = documents.xot_mut();
    for item in sequence.iter() {
        if let xee_interpreter::sequence::Item::Node(node) = item
            && Some(xot.root(node)) != context_root
        {
            fix_prefixes(xot, node);
        }
    }
}

/// The items of a result as XPath's are described: nodes of the context document with their path and place in `context`.
fn describe_result(
    sequence: &xee_interpreter::sequence::Sequence,
    program: &xee_interpreter::interpreter::Program,
    documents: &Documents,
    context: Option<&str>,
    context_root: Option<xot::Node>,
    options: &Options,
) -> Evaluated {
    let query_options = xmlcraft_query::Options {
        namespaces: options.namespaces.clone(),
        max_items: options.max_items,
        max_text: options.max_text,
        max_total_text: options.max_total_text,
    };
    let source_map;
    let document = match (context, context_root) {
        (Some(xml), Some(root)) => {
            source_map = xmlcraft_query::SourceMap::of(xml);
            Some((&source_map, xml, root))
        }
        _ => None,
    };
    xmlcraft_query::describe_items(sequence, program, documents.xot(), document, &query_options)
}

fn fix_prefixes(xot: &mut xot::Xot, node: xot::Node) {
    let element = if xot.is_document(node) {
        let elements: Vec<xot::Node> = xot.children(node).filter(|c| xot.is_element(*c)).collect();
        match elements.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    } else if xot.is_element(node) {
        Some(node)
    } else {
        None
    };
    if let Some(e) = element {
        // (Fails only for a node that is not an element, which `element` is not.)
        let _ = xot.create_missing_prefixes(e);
        // A namespace declared again below where it is already in scope (each constructor declares the prefix of its name).
        xot.deduplicate_namespaces(e);
    }
    // (After the prefixes: an element in no namespace inside a default namespace needs `xmlns=""`.)
    xee_interpreter::xml::undeclare_default_namespaces(xot, node);
}

fn serialize(
    sequence: &xee_interpreter::sequence::Sequence,
    method: Serialization,
    xot: &mut xot::Xot,
    dynamic: &xee_interpreter::context::DynamicContext,
    max: usize,
) -> Result<String, xee_interpreter::error::Error> {
    let text = match method {
        Serialization::Xml | Serialization::Json => {
            let mut params = SerializationParameters::new();
            params.omit_xml_declaration = true;
            if method == Serialization::Json {
                params.method = QNameOrString::String("json".to_owned());
            }
            sequence.serialize(params, xot)?
        }
        Serialization::Text => {
            let mut parts = Vec::new();
            for item in sequence.iter() {
                if let xee_interpreter::sequence::Item::Function(_) = item {
                    return Err(xee_interpreter::error::Error::SENR0001);
                }
                parts.push(item.string_value(xot)?);
            }
            parts.join(" ")
        }
        Serialization::Adaptive => {
            let mut lines = Vec::new();
            for item in sequence.iter() {
                let line = match &item {
                    xee_interpreter::sequence::Item::Node(n) => {
                        xot.to_string(*n).map_or_else(|_| xot.string_value(*n), xee_interpreter::xml::keep_white_space)
                    }
                    _ => item.display_representation(xot, dynamic).unwrap_or_default(),
                };
                lines.push(line);
            }
            lines.join("\n")
        }
    };
    Ok(cut_bytes(text, max))
}

fn cut_bytes(mut s: String, max: usize) -> String {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s
}

/// The documents of a run: the context document (and its document node) and the documents `fn:doc` may open.
fn documents_of(context: Option<&str>, options: &Options) -> Result<(Documents, Option<xot::Node>), QueryError> {
    let mut documents = Documents::new();
    let mut context_root = None;
    if let Some(xml) = context {
        let readable = xmlcraft_query::readable_document(xml);
        let handle = documents.add_string_without_uri(&readable).map_err(|e| QueryError {
            phase: Phase::Document,
            code: String::new(),
            message: format!("the document cannot be read: {e}"),
            span: None,
        })?;
        context_root = documents.document_node(handle);
    }
    for (uri, xml) in &options.documents {
        let Ok(iri) = <&iri_string::types::IriStr>::try_from(uri.as_str()) else {
            return Err(QueryError { phase: Phase::Document, code: "FODC0005".into(), message: format!("'{uri}' is not a URI"), span: None });
        };
        documents.add_string(iri, &xmlcraft_query::readable_document(xml)).map_err(|e| QueryError {
            phase: Phase::Document,
            code: "FODC0002".into(),
            message: format!("the document {uri} cannot be read: {e}"),
            span: None,
        })?;
    }
    Ok((documents, context_root))
}

/// Run a compiled query over `documents`; `result` gives the value of one of its external variables as a sequence (a check of
/// another query's result).
fn run_compiled(
    compiled: &Compiled,
    documents: &mut Documents,
    root: Option<xot::Node>,
    result: Option<(&ast::Name, &xee_interpreter::sequence::Sequence)>,
    max_steps: u64,
) -> Result<xee_interpreter::sequence::Sequence, QueryError> {
    let mut builder = compiled.program.dynamic_context_builder();
    compiled.text_resources(&mut builder);
    builder.documents(documents.documents().clone());
    if let Some(root) = root {
        builder.context_node(root);
    }
    let mut variables = xee_interpreter::context::Variables::default();
    for (name, value) in &compiled.supplied {
        let value = match result {
            Some((n, s)) if n == name => s.clone(),
            _ => param_sequence(value),
        };
        variables.insert(name.clone(), value);
    }
    builder.variables(variables);
    let dynamic = builder.build();
    let runnable = compiled.program.runnable(&dynamic);
    let mut budget = Budget { left: max_steps };
    runnable.many_with_hook(documents.xot_mut(), &mut budget).map_err(|e| run_error(&e))
}

/// How a result is checked (for test suites such as the W3C's QT3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// An expression over `$result` (the result of the query), true when it holds.
    Holds(String),
    /// The result serialized as XML is this XML (both read and written again, so that quoting and empty-element tags agree).
    SerializesAs(String),
}

/// XML read and written again by the same writer, for comparing (`None` when it does not read).
fn canonical_xml(xot: &mut xot::Xot, xml: &str) -> Option<String> {
    let wrapped = format!("<xmlcraft-check>{xml}</xmlcraft-check>");
    let doc = xot.parse(&wrapped).ok()?;
    let text = xot.to_string(doc).ok();
    let _ = xot.remove(doc);
    text
}

/// Run `query`, then judge its result by each of `checks`. The outer error is the query's own; each check answers whether it
/// holds, or the error checking it raised.
pub fn evaluate_and_check(
    query: &str,
    context: Option<&str>,
    options: &Options,
    checks: &[Check],
) -> Result<Vec<Result<bool, QueryError>>, QueryError> {
    let compiled = compile_query(query, context.is_some(), options)?.simple()?;
    let (mut documents, root) = documents_of(context, options)?;
    let sequence = run_compiled(&compiled, &mut documents, root, None, options.max_steps)?;
    {
        let xot = documents.xot_mut();
        for item in sequence.iter() {
            if let xee_interpreter::sequence::Item::Node(node) = item
                && Some(xot.root(node)) != root
            {
                fix_prefixes(xot, node);
            }
        }
    }
    let result_name = ast::Name::new("result".to_owned(), String::new(), String::new());
    let check_options = Options {
        variables: vec![Variable { name: "result".to_owned(), value: ParamValue::String(String::new()) }],
        documents: Vec::new(),
        ..options.clone()
    };
    let mut answers = Vec::new();
    for check in checks {
        let answer = match check {
            Check::Holds(expression) => {
                let q = format!("declare variable $result external;\nboolean(({expression}\n))");
                compile_query(&q, false, &check_options).and_then(|c| {
                    let s = run_compiled(&c, &mut documents, None, Some((&result_name, &sequence)), options.max_steps)?;
                    let xot = documents.xot();
                    Ok(s.iter().next().is_some_and(|i| i.string_value(xot).is_ok_and(|v| v == "true")))
                })
            }
            Check::SerializesAs(expected) => {
                let mut params = SerializationParameters::new();
                params.omit_xml_declaration = true;
                let xot = documents.xot_mut();
                match sequence.serialize(params, xot) {
                    Ok(text) => Ok(canonical_xml(xot, &text).is_some_and(|a| Some(a) == canonical_xml(xot, expected))),
                    Err(e) => Err(QueryError { phase: Phase::Run, code: e.code(), message: e.message().to_owned(), span: None }),
                }
            }
        };
        answers.push(answer);
    }
    Ok(answers)
}

/// One update primitive of an updating query's pending update list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub kind: UpdateKind,
    /// The target node, described as a result item (its path and place when it is a node of the document).
    pub target: ResultItem,
    /// The target is a node of the context document (the others are nodes the query built: changing them changes nothing).
    pub in_document: bool,
}

/// What an updating query does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updated {
    /// The value the query returns besides its updates (XQuery Update Facility 3.0 allows both).
    pub result: Evaluated,
    /// The update primitives, in the order the query made them.
    pub updates: Vec<UpdateInfo>,
}

/// A run of an updating query: its documents, the context document's root, its value and its pending update list.
struct UpdateRun {
    documents: Documents,
    root: Option<xot::Node>,
    /// The query's value and updates, described while its program (which its function items belong to) is at hand.
    described: Updated,
    list: Vec<pul::Primitive>,
}

fn update_run(query: &str, context: Option<&str>, options: &Options) -> Result<UpdateRun, QueryError> {
    let compiled = compile_query(query, context.is_some(), options)?;
    if !compiled.updating {
        return Err(compile_error(
            "XMLC0008",
            "the query is not updating (it changes nothing): run it instead".into(),
            compiled.module.body.as_ref().map(|b| b.span.clone()),
        ));
    }
    update_run_compiled(&compiled, context, options)
}

/// An updating query (`compiled.updating`) run: its value and its checked pending update list.
fn update_run_compiled(compiled: &Compiled, context: Option<&str>, options: &Options) -> Result<UpdateRun, QueryError> {
    let (mut documents, root) = documents_of(context, options)?;
    let sequence = run_compiled(compiled, &mut documents, root, None, options.max_steps)?;
    let run_err = |e: xee_interpreter::error::Error| QueryError { phase: Phase::Run, code: e.code(), message: e.message().to_owned(), span: None };
    let pair = match sequence.iter().next() {
        Some(xee_interpreter::sequence::Item::Function(xee_interpreter::function::Function::Array(a))) if sequence.len() == 1 => a,
        _ => return Err(compile_error("XMLC0002", "an updating query did not return its updates (a bug)".into(), None)),
    };
    let value = pair.index(0).cloned().unwrap_or_default();
    let list = pair.index(1).cloned().unwrap_or_default();
    let list = pul::decode(documents.xot(), &list).map_err(run_err)?;
    // §2.5: the query's list is applied (here: checked, then previewed or applied) at the end of the query.
    pul::check(documents.xot(), &list).map_err(run_err)?;
    fix_result_prefixes(&value, &mut documents, root);
    let described = describe_update(&value, &list, &compiled.program, &documents, context, root, options);
    Ok(UpdateRun { documents, root, described, list })
}

fn describe_update(
    value: &xee_interpreter::sequence::Sequence,
    list: &[pul::Primitive],
    program: &xee_interpreter::interpreter::Program,
    documents: &Documents,
    context: Option<&str>,
    root: Option<xot::Node>,
    options: &Options,
) -> Updated {
    let result = describe_result(value, program, documents, context, root, options);
    let xot = documents.xot();
    let updates = list
        .iter()
        .map(|p| {
            let one = xee_interpreter::sequence::Sequence::from(vec![xee_interpreter::sequence::Item::Node(p.target)]);
            let described = describe_result(&one, program, documents, context, root, options);
            let fallback =
                ResultItem { kind: String::new(), name: String::new(), path: None, span: None, text: String::new(), unmapped: true, cut: false };
            UpdateInfo {
                kind: p.kind,
                target: described.items.into_iter().next().unwrap_or(fallback),
                in_document: root.is_some_and(|r| xot.root(p.target) == r),
            }
        })
        .collect();
    Updated { result, updates }
}

/// Run an updating query with the document `context` (XML text) as the context item, and apply its pending update list to the
/// document's tree in memory (XQuery Update Facility 3.0 §8.2.3): what it returns, its updates, and the document afterwards
/// serialized by the engine (not byte-faithful: [`update`] gives the minimal edits of the text instead).
pub fn update_tree(query: &str, context: Option<&str>, options: &Options) -> Result<(Updated, Option<String>), QueryError> {
    let mut run = update_run(query, context, options)?;
    let updated = run.described.clone();
    let run_err = |e: xee_interpreter::error::Error| QueryError { phase: Phase::Run, code: e.code(), message: e.message().to_owned(), span: None };
    pul::apply(run.documents.xot_mut(), &run.list).map_err(run_err)?;
    let text = match run.root {
        Some(root) => {
            let xot = run.documents.xot_mut();
            fix_prefixes(xot, root);
            Some(xot.to_string(root).map_err(|e| QueryError { phase: Phase::Run, code: "XMLC0006".into(), message: e.to_string(), span: None })?)
        }
        None => None,
    };
    Ok((updated, text))
}

/// What one update primitive of an updating query does to the document's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: UpdateKind,
    /// The target node, described as a result item (its path and place when it is a node of the document).
    pub target: ResultItem,
    /// The bytes of the document its edits cover (`None`: it makes no edit of its own, see `note`).
    pub range: Option<std::ops::Range<usize>>,
    /// Excerpts of those bytes before and after the edits.
    pub before: String,
    pub after: String,
    /// Why it makes no edit (its node is inside one another change deletes, or is not in the document).
    pub note: Option<String>,
}

/// An updating query's changes to the context document, as minimal edits of its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// The value the query returns besides its updates.
    pub result: Evaluated,
    /// One change per update primitive, in the order the query made them.
    pub changes: Vec<Change>,
    /// The edits of the text, sorted and not overlapping (byte ranges of the context text): what applying the changes does.
    pub edits: Vec<TextEdit>,
    /// The text with the edits applied (`None` without a context document).
    pub text: Option<String>,
}

/// Run an updating query (XQuery Update Facility 3.0) with the document `context` (XML text) as the context item, and give its
/// pending update list as minimal edits of that text (see the `edits` module): each update primitive edits only its target's
/// bytes, and the edited text, read again, gives the tree that applying the list to the document's tree gives (checked: when it
/// does not, nothing is given, error `XMLC0009`). Nothing is written anywhere: the caller previews or applies the edits.
pub fn update(query: &str, context: Option<&str>, options: &Options) -> Result<Update, QueryError> {
    let run = update_run(query, context, options)?;
    update_from(run, context)
}

fn update_compiled(compiled: &Compiled, context: Option<&str>, options: &Options) -> Result<Update, QueryError> {
    let run = update_run_compiled(compiled, context, options)?;
    update_from(run, context)
}

fn update_from(mut run: UpdateRun, context: Option<&str>) -> Result<Update, QueryError> {
    let described = run.described.clone();
    let edit_error = |message: String| QueryError { phase: Phase::Run, code: "XMLC0009".into(), message, span: None };
    let (Some(xml), Some(root)) = (context, run.root) else {
        let changes = described
            .updates
            .into_iter()
            .map(|u| Change {
                kind: u.kind,
                target: u.target,
                range: None,
                before: String::new(),
                after: String::new(),
                note: Some(edits::NOT_IN_DOCUMENT.to_owned()),
            })
            .collect();
        return Ok(Update { result: described.result, changes, edits: Vec::new(), text: None });
    };
    // the check: the edited text gives the tree the updates give (planned with layout, else without)
    let with_layout = edits::plan(xml, run.documents.xot(), root, &run.list, true).map_err(|e| edit_error(e.0))?;
    let without_layout = edits::plan(xml, run.documents.xot(), root, &run.list, false).map_err(|e| edit_error(e.0))?;
    let run_err = |e: xee_interpreter::error::Error| QueryError { phase: Phase::Run, code: e.code(), message: e.message().to_owned(), span: None };
    pul::apply(run.documents.xot_mut(), &run.list).map_err(run_err)?;
    let expected = edits::canonical(run.documents.xot(), root);
    let mut last_error = String::new();
    let mut chosen = None;
    for plan in [with_layout, without_layout] {
        let Some(text) = edits::apply(xml, &plan.edits) else {
            last_error = "the edits do not fit the text (a bug): nothing was changed".into();
            continue;
        };
        let mut fresh = xot::Xot::new();
        match fresh.parse(&xmlcraft_query::readable_document(&text)) {
            Ok(reread) if edits::canonical(&fresh, reread) == expected => {
                chosen = Some((plan, text));
                break;
            }
            Ok(_) => last_error = "the edits of the text would not give the tree the updates give (a bug): nothing was changed".into(),
            Err(e) => last_error = format!("the edited text would not be well-formed ({e}), a bug: nothing was changed"),
        }
    }
    let Some((plan, text)) = chosen else { return Err(edit_error(last_error)) };
    let changes = described
        .updates
        .into_iter()
        .zip(plan.planned)
        .map(|(u, p)| Change { kind: u.kind, target: u.target, range: p.range, before: p.before, after: p.after, note: p.note.map(str::to_owned) })
        .collect();
    Ok(Update { result: described.result, changes, edits: plan.edits, text: Some(text) })
}
