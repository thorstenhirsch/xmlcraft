//! XSLT: a stylesheet applied to a document, on the `xee` engine and its XSLT compiler (vendored and largely rewritten by XmlCraft).
//!
//! The engine implements much of XSLT 3.0 (template rules and modes, named templates and functions, parameters and global
//! variables, keys, sorting, grouping, numbering, attribute sets, …) and reports what it does not implement as an error that names
//! the instruction and its line, so a stylesheet that uses more than it has fails with that said and nothing is half-run. The result
//! is serialized as the stylesheet's `xsl:output` asks ([`crate::xslt_output`]); a stylesheet's messages are kept for the caller.

use xee_interpreter::context::{DecimalFormat, DecimalFormatError, StaticContext, TextResourcesRef};
use xee_name::{FN_NAMESPACE, Namespaces};
use xee_xpath_ast::MAX_EXPRESSION_TOKENS;
use xot::Xot;
use xot::xmlname::OwnedName;

use crate::xslt_files::{Sources, run_files};
use crate::xslt_output::{Declared, Method as OutputMethod};

pub(crate) const XSLT_NAMESPACE: &str = "http://www.w3.org/1999/XSL/Transform";

/// The most parameters that are passed.
pub const MAX_PARAMS: usize = 256;

/// How deeply the elements of a stylesheet may nest. The engine reads and compiles a stylesheet recursively, element by element, and
/// on a 2 MiB thread stack (a debug build) it overflowed at about 125 nested `xsl:if`, `xsl:for-each` or `xsl:sequence` (100
/// `xsl:choose`/`xsl:when` pairs, 300 literal result elements), aborting the app; a deeper stylesheet is refused before it is given
/// to the engine (#217). Its expressions have their own limit (`xee_xpath_ast::MAX_NESTING_DEPTH`).
pub const MAX_STYLESHEET_DEPTH: usize = 64;

/// The value of a global parameter, with the type it has in the stylesheet.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    /// `xs:string`.
    String(String),
    /// A number: `xs:integer` when the text is a whole number, else `xs:double`.
    Number(String),
    /// `xs:boolean`.
    Boolean(bool),
}

/// A value for the global `xsl:param` called `name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub value: ParamValue,
}

/// A top-level `xsl:param` of a stylesheet and its `select` default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredParam {
    pub name: String,
    pub select: Option<String>,
}

pub(crate) fn is_xslt(xot: &Xot, node: xot::Node, local: &str) -> bool {
    xot.element(node).is_some_and(|e| xot.name_ns_str(e.name()) == (local, XSLT_NAMESPACE))
}

pub(crate) fn attribute(xot: &Xot, node: xot::Node, name: &str) -> Option<String> {
    let id = xot.name(name)?;
    xot.attributes(node).get(id).cloned()
}

/// The top-level `xsl:param`s of `xslt`, in order (none when it cannot be read).
pub fn declared_params(xslt: &str) -> Vec<DeclaredParam> {
    let mut xot = Xot::new();
    let Ok(root) = xot.parse(&crate::without_doctype(xslt)) else { return Vec::new() };
    let Ok(top) = xot.document_element(root) else { return Vec::new() };
    xot.children(top)
        .filter(|c| is_xslt(&xot, *c, "param"))
        .filter_map(|c| Some(DeclaredParam { name: attribute(&xot, c, "name")?, select: attribute(&xot, c, "select") }))
        .take(MAX_PARAMS)
        .collect()
}

/// [`declared_params`] of the stylesheet and the modules it includes and imports, a name declared twice by its declaration of
/// the highest precedence.
pub fn declared_params_from(xslt: &str, sources: &Sources) -> Vec<DeclaredParam> {
    let Ok(loaded) = load(xslt, sources) else { return declared_params(xslt) };
    let mut found: Vec<DeclaredParam> = Vec::new();
    for (_, text, _) in loaded.stylesheet.modules() {
        for param in declared_params(text) {
            found.retain(|p| p.name != param.name);
            found.push(param);
        }
    }
    found.truncate(MAX_PARAMS);
    found
}

/// A literal the default of a parameter is written as (`'text'`, `12`, `true()`), as a value; none for an expression.
pub fn literal_default(select: &str) -> Option<ParamValue> {
    let t = select.trim();
    match t {
        "true()" => return Some(ParamValue::Boolean(true)),
        "false()" => return Some(ParamValue::Boolean(false)),
        _ => {}
    }
    for quote in ['\'', '"'] {
        if let Some(inner) = t.strip_prefix(quote).and_then(|r| r.strip_suffix(quote))
            && !inner.contains(quote)
        {
            return Some(ParamValue::String(inner.to_owned()));
        }
    }
    (t.parse::<f64>().is_ok() && t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'e' | b'E')))
        .then(|| ParamValue::Number(t.to_owned()))
}

/// What a transformation made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transformed {
    /// The result, written out.
    pub text: String,
    /// The output method it was written with: the one `xsl:output` names, else `html` for a result whose root is `html`, else `xml`.
    pub method: OutputMethod,
    /// How many items the result sequence had.
    pub items: usize,
    /// What `xsl:message` said, in order (at most `xee_interpreter::context::MAX_MESSAGES`).
    pub messages: Vec<String>,
    /// How many more messages there were.
    pub messages_dropped: usize,
    /// What `xsl:result-document` made besides the principal result, in order. Nothing was written: that is for whoever asked.
    pub documents: Vec<SecondaryResult>,
}

/// One document an `xsl:result-document` made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecondaryResult {
    /// Where the stylesheet wants it, as written (relative to the principal result).
    pub href: String,
    pub text: String,
    pub method: OutputMethod,
}

/// Why a transformation did not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformError {
    pub message: String,
}

impl std::fmt::Display for TransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TransformError {}

fn fail<T>(message: impl Into<String>) -> Result<T, TransformError> {
    Err(TransformError { message: message.into() })
}

/// The most text a transformation returns.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Apply the stylesheet `xslt` to the document `xml`.
pub fn transform(xml: &str, xslt: &str) -> Result<Transformed, TransformError> {
    transform_with(xml, xslt, &[])
}

/// [`transform`] with values for the global parameters of the stylesheet (a parameter without a value has its default).
pub fn transform_with(xml: &str, xslt: &str, params: &[Param]) -> Result<Transformed, TransformError> {
    transform_from(xml, xslt, params, &Sources::default())
}

/// [`transform_with`] for a stylesheet and a document that have locations, reading the files they name through `sources`.
pub fn transform_from(xml: &str, xslt: &str, params: &[Param], sources: &Sources) -> Result<Transformed, TransformError> {
    if params.len() > MAX_PARAMS {
        return fail(format!("at most {MAX_PARAMS} parameters are passed"));
    }
    // (The engine is early: it can panic on input it does not expect, so a panic is an error here, not a crash.)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(xml, xslt, params, sources))) {
        Ok(done) => done,
        Err(_) => fail("the XSLT engine stopped on this input (it does not implement everything of XSLT); nothing was produced"),
    }
}

/// The XPath attributes of XSLT elements (every other attribute is a value template).
pub(crate) const XPATH_ATTRIBUTES: &[&str] = &["select", "test", "use", "group-by", "group-adjacent", "count", "from", "value"];

/// A change of an expression's text between the stylesheet and the engine's copy: at `at` (bytes), `old` bytes became `new` bytes.
/// (The engine is given the expressions as written, so there are none; the profiler's mapping keeps the machinery.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub at: usize,
    pub old: usize,
    pub new: usize,
}

/// The global parameters of a stylesheet and the values given for them.
#[derive(Debug)]
pub(crate) struct Parameters {
    /// The values given, by name.
    pub values: Vec<(String, ParamValue)>,
    /// The values given and the literal defaults of the others (what a debugger shows).
    pub shown: Vec<(String, ParamValue)>,
}

/// The values given for the top-level `xsl:param`s of the stylesheet's `modules` (in ascending import precedence): a value for a
/// parameter the stylesheet does not declare is an error. The engine evaluates the defaults of the others.
pub(crate) fn parameters<'a>(modules: impl IntoIterator<Item = &'a str>, params: &[Param]) -> Result<Parameters, TransformError> {
    if params.len() > MAX_PARAMS {
        return fail(format!("at most {MAX_PARAMS} parameters are passed"));
    }
    // Each name by its declaration of the highest precedence: (name, required, literal default).
    let mut declared: Vec<(String, bool, Option<ParamValue>)> = Vec::new();
    for text in modules {
        let mut xot = Xot::new();
        let Ok(root) = xot.parse(text) else { continue };
        let Ok(top) = xot.document_element(root) else { continue };
        for node in xot.children(top).filter(|c| is_xslt(&xot, *c, "param")) {
            let Some(name) = attribute(&xot, node, "name") else { continue };
            let yes = |a: &str| attribute(&xot, node, a).is_some_and(|v| matches!(v.trim(), "yes" | "true" | "1"));
            let required = yes("required") && !yes("static");
            let default = attribute(&xot, node, "select").and_then(|s| literal_default(&s));
            declared.retain(|(n, _, _)| *n != name);
            declared.push((name, required, default));
        }
    }
    if let Some(unknown) = params.iter().find(|p| !declared.iter().any(|(n, _, _)| *n == p.name)) {
        return fail(format!("the stylesheet declares no top-level xsl:param {}", unknown.name));
    }
    // A required parameter needs a value before the run starts, whether or not the run uses it (XTDE0050).
    if let Some((name, _, _)) = declared.iter().find(|(name, required, _)| *required && !params.iter().any(|p| p.name == *name)) {
        return fail(format!("XTDE0050: the required stylesheet parameter ${name} has no value"));
    }
    let values: Vec<(String, ParamValue)> = params.iter().map(|p| (p.name.clone(), p.value.clone())).collect();
    let mut shown = values.clone();
    for (name, _, default) in declared {
        if let Some(value) = default
            && !shown.iter().any(|(n, _)| *n == name)
        {
            shown.push((name, value));
        }
    }
    Ok(Parameters { values, shown })
}

/// Whether an attribute of an XSLT element is an XPath expression (`select`, `test`, …); every other attribute is a value template.
pub(crate) fn is_xpath_attribute(in_xslt: bool, local: &str) -> bool {
    in_xslt && XPATH_ATTRIBUTES.contains(&local)
}

/// The value of a parameter as the engine is given it.
fn param_sequence(value: &ParamValue) -> Result<xee_interpreter::sequence::Sequence, TransformError> {
    use xee_interpreter::atomic::Atomic;
    let atomic: Atomic = match value {
        ParamValue::String(s) => s.clone().into(),
        ParamValue::Boolean(b) => (*b).into(),
        ParamValue::Number(text) => {
            let t = text.trim();
            if let Ok(i) = t.parse::<i64>() {
                i.into()
            } else if let Some(d) = t.parse::<f64>().ok().filter(|d| d.is_finite()) {
                d.into()
            } else {
                return fail(format!("{t:?} is not a number"));
            }
        }
    };
    Ok(atomic.into())
}

/// What a run of a stylesheet said with `xsl:message` (XSLT 3.0 §23.1): the messages kept, and how many more there were.
#[derive(Clone, Debug, Default)]
pub struct Messages {
    pub kept: Vec<String>,
    pub dropped: usize,
    /// What `xsl:result-document` recorded, not yet serialized.
    pub results: Vec<xee_interpreter::context::ResultDocument>,
}

impl Messages {
    /// The messages appended to an error's message, so that a failed run still says them.
    pub(crate) fn told_with(&self, message: String) -> String {
        if self.kept.is_empty() {
            return message;
        }
        let mut out = message;
        out.push_str("\nxsl:message said before:");
        for m in &self.kept {
            out.push_str("\n  ");
            out.push_str(m);
        }
        if self.dropped > 0 {
            out.push_str(&format!("\n  (and {} more messages)", self.dropped));
        }
        out
    }
}

/// A run for a conformance suite: [`transform`] stopped after `max_steps` engine instructions, with the result also written as XML
/// (no declaration, no indentation, whatever the stylesheet's `xsl:output`), which is what a test's assertions about the result tree
/// read. Not for the application: a run there is bounded by its own limits.
#[doc(hidden)]
pub fn transform_for_conformance(xml: &str, xslt: &str, max_steps: u64, sources: &Sources) -> Result<(Transformed, String), TransformError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_counted(xml, xslt, max_steps, sources))) {
        Ok(done) => done,
        Err(_) => fail("the XSLT engine stopped on this input; nothing was produced"),
    }
}

/// Counts the instructions of a run and stops it after a number of them.
struct Steps {
    left: u64,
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

fn run_counted(xml: &str, xslt: &str, max_steps: u64, sources: &Sources) -> Result<(Transformed, String), TransformError> {
    let Compiled { program, declared, .. } = compile(xslt, sources)?;
    let mut xot = Xot::new();
    let root = read_document(&mut xot, xml)?;
    declared.strip(&mut xot, root);
    let mut messages = Messages::default();
    let mut steps = Steps { left: max_steps };
    let files = run_files(sources, root, &declared);
    let sequence = execute_with(&mut xot, root, &program, files, &[], Some(&mut steps), &mut messages)
        .map_err(|e| TransformError { message: messages.told_with(e.message) })?;
    let items = sequence.len();
    let as_xml = crate::xslt_output::Output { method: Some(crate::xslt_output::Method::Xml), omit_xml_declaration: Some(true), ..Default::default() };
    let (tree, _) = crate::xslt_output::serialize(&sequence, &mut xot, &as_xml, MAX_OUTPUT_BYTES)?;
    let done = finish(&sequence, &mut xot, &declared, messages)?;
    debug_assert_eq!(done.items, items);
    Ok((done, tree))
}

/// The results of a run written out: the principal one and each `xsl:result-document`, within one size limit together.
pub(crate) fn finish(
    sequence: &xee_interpreter::sequence::Sequence,
    xot: &mut Xot,
    declared: &Declared,
    said: Messages,
) -> Result<Transformed, TransformError> {
    finish_with(sequence, xot, declared, said, None).map(|(done, _)| done)
}

/// [`finish`], telling `hook` what is copied and merged while the principal result is made into a document, which is returned
/// with whether a character map replaced characters in it.
pub(crate) fn finish_with(
    sequence: &xee_interpreter::sequence::Sequence,
    xot: &mut Xot,
    declared: &Declared,
    said: Messages,
    hook: Option<&mut dyn xee_interpreter::interpreter::hook::Hook>,
) -> Result<(Transformed, (xot::Node, bool)), TransformError> {
    let told = |e: TransformError| TransformError { message: said.told_with(e.message) };
    // (An `xsl:result-document` without `href` says how the principal result is written.)
    let principal = match said.results.iter().rev().find(|r| r.href.is_empty()) {
        Some(result) => declared.result_output(result).map_err(told)?,
        None => declared.output.clone(),
    };
    let written = crate::xslt_output::serialize_with(sequence, xot, &principal, MAX_OUTPUT_BYTES, hook).map_err(told)?;
    let (mut text, method, tree) = (written.text, written.method, (written.document, written.mapped_characters));
    let mut left = MAX_OUTPUT_BYTES.saturating_sub(text.len());
    let mut documents = Vec::new();
    for result in said.results.iter().filter(|r| !r.href.is_empty()) {
        let output = declared.result_output(result).map_err(told)?;
        let (text, method) = crate::xslt_output::serialize(&result.items, xot, &output, left).map_err(told)?;
        left = left.saturating_sub(text.len());
        documents.push(SecondaryResult { href: result.href.clone(), text, method });
    }
    // (A principal result nothing was written to is no document: XSLT 3.0 §2.3.6.)
    if sequence.is_empty() && !documents.is_empty() {
        text.clear();
    }
    Ok((Transformed { text, method, items: sequence.len(), messages: said.kept, messages_dropped: said.dropped, documents }, tree))
}

fn run(xml: &str, xslt: &str, params: &[Param], sources: &Sources) -> Result<Transformed, TransformError> {
    let Compiled { program, declared, stylesheet } = compile(xslt, sources)?;
    let given = parameters(stylesheet.modules().into_iter().map(|(_, text, _)| text), params)?;
    let mut xot = Xot::new();
    let root = read_document(&mut xot, xml)?;
    declared.strip(&mut xot, root);
    let mut messages = Messages::default();
    let files = run_files(sources, root, &declared);
    let sequence = execute_with(&mut xot, root, &program, files, &given.values, None, &mut messages)
        .map_err(|e| TransformError { message: messages.told_with(e.message) })?;
    finish(&sequence, &mut xot, &declared, messages)
}

/// A stylesheet read with the modules it includes and imports, ready to be compiled.
pub(crate) struct Loaded {
    pub stylesheet: xee_xslt_compiler::Stylesheet,
    /// The `xsl:decimal-format` declarations of each module that has some, by its location.
    formats: Vec<(String, DecimalFormats)>,
    /// What to size the stack for: the largest declaration, or the global declarations of all modules together.
    units: usize,
}

/// A compiled stylesheet and what its declarations ask of the run.
pub(crate) struct Compiled {
    pub program: xee_interpreter::interpreter::Program,
    /// `xsl:output` and `xsl:strip-space` of all modules.
    pub declared: Declared,
    pub stylesheet: xee_xslt_compiler::Stylesheet,
}

/// Whether the stylesheet includes or imports another module.
fn has_modules(xslt: &str) -> bool {
    let mut xot = Xot::new();
    let Ok(root) = xot.parse(xslt) else { return false };
    let Ok(top) = xot.document_element(root) else { return false };
    xot.children(top).any(|c| is_xslt(&xot, c, "include") || is_xslt(&xot, c, "import"))
}

/// Read the stylesheet `xslt` and its modules, each measured before the engine reads it.
pub(crate) fn load(xslt: &str, sources: &Sources) -> Result<Loaded, TransformError> {
    load_with(xslt, &sources.stylesheet, sources.files.is_some(), &mut |href, base| sources.xml(href, base))
}

/// Reads the module `href` names from `base`: its location and text.
pub(crate) type ReadModule<'a> = dyn FnMut(&str, &str) -> Result<(String, String), String> + 'a;

/// [`load`], the modules read by `xml` (which is not asked when `reads` is false to size the stack); `location`: the main
/// module's (empty: it has none).
pub(crate) fn load_with(xslt: &str, location: &str, reads: bool, xml: &mut ReadModule<'_>) -> Result<Loaded, TransformError> {
    // (A DOCTYPE is blanked, as the source document's is: an entity it declares is then not known.)
    let xslt = &crate::without_doctype(xslt);
    let mut size = measure(xslt)?;
    let mut formats = Vec::new();
    let (own, main) = decimal_formats(xslt)?;
    if !own.is_empty() {
        formats.push((location.to_owned(), own));
    }
    // (`use-when` and static variables are evaluated while a module is read, and its size is not known before.)
    let stack = if has_modules(xslt) && reads { MAX_EXPRESSION_TOKENS } else { size.units() };
    let mut read = |href: &str, base: &str| -> Result<xee_xslt_compiler::ModuleText, String> {
        let (location, text) = xml(href, base)?;
        let text = crate::without_doctype(&text);
        let module = measure(&text).map_err(|e| e.message)?;
        size.add(module).map_err(|e| e.message)?;
        let (own, text) = decimal_formats(&text).map_err(|e| e.message)?;
        if !own.is_empty() {
            formats.push((location.clone(), own));
        }
        Ok(xee_xslt_compiler::ModuleText { location, text })
    };
    let _limits = value_limits();
    let stylesheet =
        crate::stack::with_stack_for(stack, || xee_xslt_compiler::Stylesheet::load(&main, location, &mut read)).map_err(|e| cannot_be_used(&e))?;
    let units = size.units();
    Ok(Loaded { stylesheet, formats, units })
}

fn cannot_be_used(e: &xee_interpreter::error::SpannedError) -> TransformError {
    TransformError { message: format!("the stylesheet cannot be used: {}", describe(e)) }
}

/// Compile a stylesheet as the engine is given it.
pub(crate) fn compile(xslt: &str, sources: &Sources) -> Result<Compiled, TransformError> {
    compile_loaded(load(xslt, sources)?, false)
}

/// Compile a stylesheet that was read; `marked`: with each instruction of its main module between the marks the XSLT debugger and
/// profiler follow (`xee_xslt_compiler::markers`): the same results and errors, a few more engine instructions.
pub(crate) fn compile_loaded(loaded: Loaded, marked: bool) -> Result<Compiled, TransformError> {
    compile_with_marks(loaded, if marked { Marks::Main } else { Marks::None })
}

/// Which instructions a compilation marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Marks {
    None,
    /// The main module's instructions (the debugger and the profiler).
    Main,
    /// Every module's, and what XSLT back-mapping follows (`xee_xslt_compiler::compile_stylesheet_mapped`).
    Mapped,
}

/// [`compile_loaded`] with these marks.
pub(crate) fn compile_with_marks(loaded: Loaded, marks: Marks) -> Result<Compiled, TransformError> {
    crate::transform_fn::register_transform();
    let Loaded { stylesheet, formats, units } = loaded;
    let declared = crate::xslt_output::declared(stylesheet.modules().into_iter().map(|(_, text, p)| (text, p)))?;
    let formats = merge_formats(&stylesheet, &formats)?;
    let namespaces = Namespaces::new(Namespaces::default_namespaces(), String::new(), FN_NAMESPACE.to_string());
    let mut static_context = StaticContext::from_namespaces(namespaces);
    for (name, format) in formats {
        static_context.add_decimal_format(name, format);
    }
    let _limits = value_limits();
    // On a stack sized for the largest declaration (`stack`, #220): the engine compiles each template, function and the global
    // variables together into one chain of code as long as their instructions and expressions, and recurses through it.
    let program = match marks {
        Marks::Mapped => {
            crate::stack::with_stack_for(units.saturating_mul(3), || xee_xslt_compiler::compile_stylesheet_mapped(static_context, &stylesheet))
        }
        _ => crate::stack::with_stack_for(units, || xee_xslt_compiler::compile_stylesheet(static_context, &stylesheet, marks == Marks::Main)),
    }
    .map_err(|e| cannot_be_used(&e))?;
    Ok(Compiled { program, declared, stylesheet })
}

/// The limits of what one operation of a stylesheet may build, for as long as the guard lives.
fn value_limits() -> impl Sized {
    xee_interpreter::limits::install(xee_interpreter::limits::Limits {
        max_string_bytes: MAX_OUTPUT_BYTES,
        max_items: 10_000_000,
        max_integer_bits: 1 << 20,
    })
}

/// The `xsl:decimal-format` declarations of one module: (name, its properties and values).
type DecimalFormats = Vec<(Option<OwnedName>, Vec<(String, String)>)>;

/// The `xsl:decimal-format` declarations of a module (XSLT 3.0 §21.2.2), merged later with those of the other modules
/// ([`merge_formats`]). (A module that is not well-formed has none; the engine says what is wrong with it.)
///
/// Also the module as the engine is given it: the engine does not know the declaration, so each is blanked out with spaces (its
/// line breaks kept), which keeps every other offset and line where it was.
fn decimal_formats(xslt: &str) -> Result<(DecimalFormats, String), TransformError> {
    const PROPERTIES: &[&str] = &[
        "decimal-separator",
        "grouping-separator",
        "exponent-separator",
        "infinity",
        "minus-sign",
        "NaN",
        "percent",
        "per-mille",
        "zero-digit",
        "digit",
        "pattern-separator",
    ];
    let mut xot = Xot::new();
    let Ok((doc, spans)) = xot.parse_with_span_info(xslt) else { return Ok((Vec::new(), xslt.to_owned())) };
    let Ok(top) = xot.document_element(doc) else { return Ok((Vec::new(), xslt.to_owned())) };
    let mut engine_text = xslt.to_owned();
    let mut declared: DecimalFormats = Vec::new();
    for node in xot.children(top).filter(|n| is_xslt(&xot, *n, "decimal-format")).collect::<Vec<_>>() {
        let name = match attribute(&xot, node, "name") {
            None => None,
            Some(n) => {
                let n = n.trim();
                let (prefix, local) = n.split_once(':').unwrap_or(("", n));
                let namespace = if prefix.is_empty() {
                    Some(String::new())
                } else {
                    xot.prefix(prefix).and_then(|p| xot.namespace_for_prefix(node, p)).map(|ns| xot.namespace_str(ns).to_owned())
                };
                let Some(namespace) = namespace else {
                    return Err(TransformError { message: format!("the decimal format name '{n}' has an undeclared prefix (XTSE0280)") });
                };
                Some(OwnedName::new(local.to_owned(), namespace, prefix.to_owned()))
            }
        };
        let start = spans.get(xot::SpanInfoKey::ElementStart(node)).map(|s| s.start.saturating_sub(1));
        let end = spans.get(xot::SpanInfoKey::ElementEnd(node)).map(|s| s.end);
        if let (Some(start), Some(end)) = (start, end) {
            blank(&mut engine_text, start, end);
        }
        let properties: Vec<(String, String)> = PROPERTIES.iter().filter_map(|p| attribute(&xot, node, p).map(|v| ((*p).to_owned(), v))).collect();
        declared.push((name, properties));
    }
    Ok((declared, engine_text))
}

/// The decimal formats of all modules for `format-number`: declarations of one name are merged, a property of a higher import
/// precedence overrides, and two values of one precedence that nothing overrides are an error (XTSE1290), as is a value that is not
/// allowed (XTSE0020) or two properties with one character (XTSE1300).
fn merge_formats(
    stylesheet: &xee_xslt_compiler::Stylesheet,
    formats: &[(String, DecimalFormats)],
) -> Result<Vec<(Option<OwnedName>, DecimalFormat)>, TransformError> {
    /// A property: its value, the precedence that gave it, and whether that precedence gave another one too.
    struct Property {
        name: String,
        value: String,
        precedence: u32,
        twice: bool,
    }
    let mut merged: Vec<(Option<OwnedName>, Vec<Property>)> = Vec::new();
    // (In ascending precedence, a module that is there twice declaring the same again.)
    for (location, _, precedence) in stylesheet.modules() {
        let Some((_, declared)) = formats.iter().find(|(l, _)| l == location) else { continue };
        for (name, properties) in declared {
            let at = match merged.iter().position(|(n, _)| n == name) {
                Some(at) => at,
                None => {
                    merged.push((name.clone(), Vec::new()));
                    merged.len().saturating_sub(1)
                }
            };
            let Some((_, existing)) = merged.get_mut(at) else { continue };
            for (p, v) in properties {
                let given = Property { name: p.clone(), value: v.clone(), precedence, twice: false };
                match existing.iter_mut().find(|q| q.name == *p) {
                    Some(old) if old.precedence == precedence => old.twice |= old.value != *v,
                    Some(old) => *old = given,
                    None => existing.push(given),
                }
            }
        }
    }
    if let Some(property) = merged.iter().flat_map(|(_, properties)| properties).find(|p| p.twice) {
        return Err(TransformError { message: format!("two xsl:decimal-format declarations give '{}' different values (XTSE1290)", property.name) });
    }
    merged
        .into_iter()
        .map(|(name, properties)| {
            let properties: Vec<(String, String)> = properties.into_iter().map(|p| (p.name, p.value)).collect();
            DecimalFormat::from_properties(&properties).map(|f| (name, f)).map_err(|e| TransformError {
                message: match e {
                    DecimalFormatError::Unknown(p) | DecimalFormatError::Invalid(p) => {
                        format!("the xsl:decimal-format property '{p}' has a value that is not allowed (XTSE0020)")
                    }
                    DecimalFormatError::Conflict(p) => {
                        format!("the xsl:decimal-format property '{p}' has the same character as another one (XTSE1300)")
                    }
                },
            })
        })
        .collect()
}

/// Replace the element at `start..end` of `text` with spaces (line breaks kept), when that range is one element.
fn blank(text: &mut String, start: usize, end: usize) {
    let Some(element) = text.get(start..end) else { return };
    if !element.starts_with('<') || !element.ends_with('>') {
        return;
    }
    // (As many bytes as before: a character of several bytes becomes as many spaces.)
    let spaces: String = element
        .chars()
        .flat_map(|c| if c == '\n' || c == '\r' { std::iter::repeat_n(c, 1) } else { std::iter::repeat_n(' ', c.len_utf8()) })
        .collect();
    text.replace_range(start..end, &spaces);
}

/// Measure a stylesheet before the engine reads it, without recursion: refuse one whose elements nest deeper than
/// [`MAX_STYLESHEET_DEPTH`] or one with a declaration larger than [`MAX_EXPRESSION_TOKENS`] units, and return the units of the largest
/// declaration. Every element, attribute and text node that is not only white space (XSLT strips that from a stylesheet) is a unit, and
/// so is every token of an attribute value that is code: any attribute of an XSLT element, and an attribute of a literal element that
/// has a value template (`{`). A top-level element is a declaration; the global variables and parameters count together (the engine
/// binds them in one chain), with the root element. A stylesheet that is not well-formed is left to the engine, which says so (and
/// builds no tree to recurse on).
fn measure(xslt: &str) -> Result<Size, TransformError> {
    let mut xot = Xot::new();
    let Ok(root) = xot.parse(xslt) else { return Ok(Size::default()) };
    let mut depth = 0usize;
    // The units of the global variables (and the root element), and of the declaration being read when it is not one of those.
    let mut globals = 0usize;
    let mut declaration: Option<usize> = None;
    let mut largest = 0usize;
    for edge in xot.traverse(root) {
        let units = match edge {
            xot::NodeEdge::Start(node) if xot.is_element(node) => {
                depth = depth.saturating_add(1);
                if depth > MAX_STYLESHEET_DEPTH {
                    return fail(format!("the stylesheet's elements are nested more than {MAX_STYLESHEET_DEPTH} levels deep"));
                }
                if depth == 2 {
                    let global = xot.element(node).is_some_and(|e| {
                        let (local, namespace) = xot.name_ns_str(e.name());
                        namespace == XSLT_NAMESPACE && matches!(local, "variable" | "param")
                    });
                    declaration = (!global).then_some(0);
                }
                let literal = xot.element(node).is_some_and(|e| xot.name_ns_str(e.name()).1 != XSLT_NAMESPACE);
                xot.attributes(node).iter().fold(1usize, |n, (_, value)| {
                    // A literal element's attribute without a value template is one instruction, however long its text is.
                    let tokens = if literal && !value.contains('{') { 1 } else { crate::stack::tokens(value) };
                    n.saturating_add(1).saturating_add(tokens)
                })
            }
            xot::NodeEdge::Start(node) if xot.is_text(node) => usize::from(xot.text_str(node).is_some_and(|t| !t.trim().is_empty())),
            xot::NodeEdge::End(node) if xot.is_element(node) => {
                depth = depth.saturating_sub(1);
                if depth == 1 {
                    declaration = None;
                }
                0
            }
            _ => 0,
        };
        let total = match declaration.as_mut() {
            Some(d) => d,
            None => &mut globals,
        };
        *total = total.saturating_add(units);
        largest = largest.max(*total);
        if largest > MAX_EXPRESSION_TOKENS {
            return fail(format!(
                "a template, function or other declaration of the stylesheet (or its global variables together) is too large to compile: \
                 more than {MAX_EXPRESSION_TOKENS} instructions, attributes, texts and expression tokens"
            ));
        }
    }
    Ok(Size { largest, globals })
}

/// The units of one module, or of several together.
#[derive(Clone, Copy, Debug, Default)]
struct Size {
    largest: usize,
    globals: usize,
}

impl Size {
    /// Another module of the same stylesheet: the global variables of all are bound in one chain.
    fn add(&mut self, module: Size) -> Result<(), TransformError> {
        self.largest = self.largest.max(module.largest);
        self.globals = self.globals.saturating_add(module.globals);
        if self.globals > MAX_EXPRESSION_TOKENS {
            return fail(format!(
                "the global variables of the stylesheet's modules together are too large to compile: more than \
                 {MAX_EXPRESSION_TOKENS} instructions, attributes, texts and expression tokens"
            ));
        }
        Ok(())
    }

    fn units(&self) -> usize {
        self.largest.max(self.globals)
    }
}

/// Read the document a stylesheet is applied to (its DOCTYPE blanked, see `Prepared::new`).
pub(crate) fn read_document(xot: &mut Xot, xml: &str) -> Result<xot::Node, TransformError> {
    let source = crate::without_doctype(xml);
    xot.parse(&source).map_err(|e| TransformError { message: format!("the document cannot be read: {e}") })
}

/// The most nodes one run constructs (elements, attributes, text, copies), and the most bytes of their text.
pub const MAX_BUILT_NODES: usize = 20_000_000;
pub const MAX_BUILT_TEXT_BYTES: usize = 256 * 1024 * 1024;

/// Read the document and strip the white space the stylesheet asks to strip (`xsl:strip-space`).
pub(crate) fn read_source(xot: &mut Xot, xml: &str, declared: &Declared) -> Result<xot::Node, TransformError> {
    let root = read_document(xot, xml)?;
    declared.strip(xot, root);
    Ok(root)
}

/// Run a compiled stylesheet with the document `root` as the context node (what the engine's own `evaluate` does after it has
/// parsed), telling `hook` about each instruction when there is one.
#[cfg(test)]
pub(crate) fn execute(
    xot: &mut Xot,
    root: xot::Node,
    program: &xee_interpreter::interpreter::Program,
    files: TextResourcesRef,
    params: &[(String, ParamValue)],
    hook: Option<&mut dyn xee_interpreter::interpreter::hook::Hook>,
) -> Result<xee_interpreter::sequence::Sequence, TransformError> {
    execute_with(xot, root, program, files, params, hook, &mut Messages::default())
}

/// [`execute`], keeping what `xsl:message` said in `messages`. The run is bounded: strings, sequences and integers by the engine's
/// limits, the nodes it constructs by [`MAX_BUILT_NODES`] and [`MAX_BUILT_TEXT_BYTES`], recursion by the engine's frames.
pub(crate) fn execute_with(
    xot: &mut Xot,
    root: xot::Node,
    program: &xee_interpreter::interpreter::Program,
    files: TextResourcesRef,
    params: &[(String, ParamValue)],
    hook: Option<&mut dyn xee_interpreter::interpreter::hook::Hook>,
    messages: &mut Messages,
) -> Result<xee_interpreter::sequence::Sequence, TransformError> {
    let mut documents = xee_interpreter::xml::Documents::new();
    let handle = documents.add_root(None, root).map_err(|_| TransformError { message: "the document cannot be used".to_owned() })?;
    let context_node = documents.get_node_by_handle(handle).ok_or_else(|| TransformError { message: "the document cannot be used".to_owned() })?;
    let mut builder = program.dynamic_context_builder();
    builder.context_node(context_node);
    builder.documents(documents);
    builder.text_resources(files.0);
    let mut variables = xee_interpreter::context::Variables::default();
    for (name, value) in params {
        variables.insert(OwnedName::new(name.clone(), String::new(), String::new()), param_sequence(value)?);
    }
    builder.variables(variables);
    let context = builder.build();
    let runnable = program.runnable(&context);
    let _limits = value_limits();
    let _built = xee_interpreter::limits::install_build(MAX_BUILT_NODES, MAX_BUILT_TEXT_BYTES);
    let outcome = match hook {
        Some(hook) => runnable.many_with_hook(xot, hook),
        None => runnable.many(xot),
    };
    let (kept, dropped) = context.messages();
    messages.kept = kept;
    messages.dropped = dropped;
    messages.results = context.result_documents();
    outcome.map_err(|e| TransformError { message: format!("the transformation failed: {}", describe(&e)) })
}

/// The result written as the stylesheet's `xsl:output` asks (see [`crate::xslt_output`]).
#[cfg(test)]
pub(crate) fn written(sequence: &xee_interpreter::sequence::Sequence, xot: &mut Xot, declared: &Declared) -> Result<Transformed, TransformError> {
    let (text, method) = crate::xslt_output::serialize(sequence, xot, &declared.output, MAX_OUTPUT_BYTES)?;
    Ok(Transformed { text, method, items: sequence.len(), messages: Vec::new(), messages_dropped: 0, documents: Vec::new() })
}

fn describe(e: &xee_interpreter::error::SpannedError) -> String {
    if matches!(e.error, xee_interpreter::error::Error::StackOverflow) {
        return "the templates or functions call each other too deeply (endless recursion?); the run was stopped".to_owned();
    }
    let code = e.error.code();
    let message = e.error.message();
    if message.is_empty() { code } else { format!("{code}: {message}") }
}
