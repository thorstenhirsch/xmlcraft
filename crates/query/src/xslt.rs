//! XSLT: a stylesheet applied to a document, on the `xee` engine's XSLT compiler.
//!
//! The engine implements part of XSLT 3.0 (templates and `apply-templates`, `for-each`, `value-of`, literal result elements, …) and
//! reports what it does not implement as an error, so a stylesheet that uses more than it has fails with that said and nothing is
//! half-run. The result is the sequence of items the transformation makes, written as text: nodes as XML, text and values as their
//! string.

use xee_interpreter::context::{DecimalFormat, DecimalFormatError, StaticContext};
use xee_interpreter::sequence::Item;
use xee_name::{FN_NAMESPACE, Namespaces};
use xee_xpath_ast::MAX_EXPRESSION_TOKENS;
use xot::Xot;
use xot::xmlname::OwnedName;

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
    let Ok(root) = xot.parse(xslt) else { return Vec::new() };
    let Ok(top) = xot.document_element(root) else { return Vec::new() };
    xot.children(top)
        .filter(|c| is_xslt(&xot, *c, "param"))
        .filter_map(|c| Some(DeclaredParam { name: attribute(&xot, c, "name")?, select: attribute(&xot, c, "select") }))
        .take(MAX_PARAMS)
        .collect()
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
    /// How many items the result sequence had.
    pub items: usize,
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

/// [`transform`] with values for the global parameters of the stylesheet (see `with_parameters`: the values are written into the
/// expressions of a copy of the stylesheet, because the engine implements no `xsl:param`).
pub fn transform_with(xml: &str, xslt: &str, params: &[Param]) -> Result<Transformed, TransformError> {
    if params.len() > MAX_PARAMS {
        return fail(format!("at most {MAX_PARAMS} parameters are passed"));
    }
    // (The engine is early: it can panic on input it does not expect, so a panic is an error here, not a crash.)
    match std::panic::catch_unwind(|| run(xml, xslt, params)) {
        Ok(done) => done,
        Err(_) => fail("the XSLT engine stopped on this input (it does not implement everything of XSLT); nothing was produced"),
    }
}

/// The XPath attributes of an XSLT element in which `$name` is replaced; every other attribute is a value template (`{$name}` only).
pub(crate) const XPATH_ATTRIBUTES: &[&str] = &["select", "test", "use", "group-by", "group-adjacent", "count", "from", "value"];

/// A reference to a parameter replaced by its literal: at `at` (bytes) of the expression, `old` bytes became `new` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub at: usize,
    pub old: usize,
    pub new: usize,
}

/// `expression` with each reference to a parameter replaced by its value written as an XPath literal in parentheses. Text inside string
/// literals and comments is left alone, and so is a reference to a prefixed name.
fn substitute(expression: &str, literals: &[(String, String)]) -> String {
    substitute_mapped(expression, literals, &mut Vec::new())
}

/// [`substitute`], saying in `edits` (in the order of the text) what was replaced.
pub(crate) fn substitute_mapped(expression: &str, literals: &[(String, String)], edits: &mut Vec<Edit>) -> String {
    let mut out = String::with_capacity(expression.len());
    let mut chars = expression.char_indices().peekable();
    let mut quote: Option<char> = None;
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(q) => {
                out.push(c);
                if c == q {
                    quote = None;
                }
                continue;
            }
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                out.push(c);
                continue;
            }
            None => {}
        }
        if c != '$' {
            out.push(c);
            continue;
        }
        let rest = expression.get(at + 1..).unwrap_or_default();
        let len = rest.find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.'))).unwrap_or(rest.len());
        let name = rest.get(..len).unwrap_or_default();
        let prefixed = rest.get(len..).is_some_and(|after| after.starts_with(':') && !after.starts_with("::"));
        match literals.iter().find(|(n, _)| n == name) {
            Some((_, literal)) if !name.is_empty() && !prefixed => {
                out.push('(');
                out.push_str(literal);
                out.push(')');
                edits.push(Edit { at, old: len.saturating_add(1), new: literal.len().saturating_add(2) });
                for _ in 0..name.chars().count() {
                    chars.next();
                }
            }
            _ => out.push('$'),
        }
    }
    out
}

/// A value template with the references inside its `{…}` replaced (`{{` and `}}` are braces of the text).
fn substitute_template(template: &str, literals: &[(String, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(rest.get(..open).unwrap_or_default());
        let after = rest.get(open..).unwrap_or_default();
        if after.starts_with("{{") {
            out.push_str("{{");
            rest = after.get(2..).unwrap_or_default();
            continue;
        }
        match after.find('}') {
            Some(close) => {
                out.push('{');
                out.push_str(&substitute(after.get(1..close).unwrap_or_default(), literals));
                out.push('}');
                rest = after.get(close + 1..).unwrap_or_default();
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A value as an XPath literal.
fn literal_of(value: &ParamValue) -> Result<String, TransformError> {
    Ok(match value {
        ParamValue::String(s) => format!("'{}'", s.replace('\'', "''")),
        ParamValue::Boolean(true) => "true()".to_owned(),
        ParamValue::Boolean(false) => "false()".to_owned(),
        ParamValue::Number(text) => {
            let t = text.trim();
            if t.parse::<i64>().is_ok() {
                t.to_owned()
            } else if t.parse::<f64>().is_ok_and(f64::is_finite) {
                format!("number('{t}')")
            } else {
                return fail(format!("{t:?} is not a number"));
            }
        }
    })
}

/// The stylesheet as it is run: without its top-level `xsl:param`s, and with each `$name` that refers to one replaced by its value.
///
/// The engine's compiler does not implement `xsl:param` or `xsl:variable` declarations (it stops at them), and it does not take variable
/// names from outside, so a global parameter is passed by writing its value into the expressions that use it, in a copy of the
/// stylesheet that only the engine sees. The value is the one given, else the default the parameter declares when that is a literal
/// (`'text'`, `12`, `true()`), else the empty string when it declares none; a default that is an expression is an error that says to
/// give a value (it is not evaluated), and so is a parameter the stylesheet does not declare.
fn with_parameters(xslt: &str, params: &[Param]) -> Result<String, TransformError> {
    let mut xot = Xot::new();
    // (A stylesheet that cannot be read is left for the compiler to say so; a parameter has nowhere to go in it.)
    let Ok(root) = xot.parse(xslt) else {
        return match params.first() {
            Some(first) => fail(format!("the stylesheet cannot be read, so the parameter {} has nowhere to go", first.name)),
            None => Ok(xslt.to_owned()),
        };
    };
    let Ok(top) = xot.document_element(root) else { return Ok(xslt.to_owned()) };
    let parameters = parameters(&xot, top, params)?;
    if parameters.declared.is_empty() {
        return Ok(xslt.to_owned());
    }
    write_parameters(&mut xot, top, &parameters)?;
    xot.to_string(root).map_err(|_| TransformError { message: "the stylesheet cannot be written".to_owned() })
}

/// The global parameters of a stylesheet and the values they are run with.
pub(crate) struct Parameters {
    /// The top-level `xsl:param` elements.
    pub declared: Vec<xot::Node>,
    /// Each parameter's name, its value and the value as an XPath literal.
    pub values: Vec<(String, ParamValue, String)>,
}

impl Parameters {
    /// The names and the literals that replace references to them.
    pub(crate) fn literals(&self) -> Vec<(String, String)> {
        self.values.iter().map(|(name, _, literal)| (name.clone(), literal.clone())).collect()
    }
}

/// The values the top-level `xsl:param`s of the stylesheet under `top` are run with (see [`with_parameters`]).
pub(crate) fn parameters(xot: &Xot, top: xot::Node, params: &[Param]) -> Result<Parameters, TransformError> {
    if params.len() > MAX_PARAMS {
        return fail(format!("at most {MAX_PARAMS} parameters are passed"));
    }
    let declared: Vec<xot::Node> = xot.children(top).filter(|c| is_xslt(xot, *c, "param")).collect();
    let mut values: Vec<(String, ParamValue, String)> = Vec::new();
    for node in &declared {
        let Some(name) = attribute(xot, *node, "name") else { continue };
        let value = match params.iter().find(|p| p.name == name) {
            Some(given) => given.value.clone(),
            None => match attribute(xot, *node, "select") {
                Some(select) => literal_default(&select).ok_or_else(|| TransformError {
                    message: format!(
                        "the parameter {name} has the default select=\"{select}\", an expression, which is not evaluated: give it a value"
                    ),
                })?,
                None => ParamValue::String(String::new()),
            },
        };
        let literal = literal_of(&value)?;
        values.push((name, value, literal));
    }
    if let Some(unknown) = params.iter().find(|p| !values.iter().any(|(n, _, _)| *n == p.name)) {
        return fail(format!("the stylesheet declares no top-level xsl:param {}", unknown.name));
    }
    Ok(Parameters { declared, values })
}

/// Whether an attribute of an element is one whose value is changed for the parameters, and how: an XPath one (`select`, `test`, …),
/// a value template (every other attribute), or one that is left alone (`match`, `mode`, …).
pub(crate) fn is_xpath_attribute(in_xslt: bool, local: &str) -> bool {
    in_xslt && XPATH_ATTRIBUTES.contains(&local)
}

/// Take the top-level `xsl:param`s out and write the values into the expressions that use them.
pub(crate) fn write_parameters(xot: &mut Xot, top: xot::Node, parameters: &Parameters) -> Result<(), TransformError> {
    let literals = parameters.literals();
    for node in &parameters.declared {
        xot.remove(*node).map_err(|_| TransformError { message: "the stylesheet cannot be changed".to_owned() })?;
    }
    let elements: Vec<xot::Node> = xot.descendants(top).filter(|n| xot.element(*n).is_some()).collect();
    for node in elements {
        let in_xslt = xot.element(node).is_some_and(|e| xot.name_ns_str(e.name()).1 == XSLT_NAMESPACE);
        let changes: Vec<(xot::NameId, String)> = xot
            .attributes(node)
            .iter()
            .filter_map(|(name, value)| {
                let (local, namespace) = xot.name_ns_str(name);
                if !namespace.is_empty() || !value.contains('$') && !value.contains('{') {
                    return None;
                }
                let changed = if is_xpath_attribute(in_xslt, local) {
                    substitute(value, &literals)
                } else if in_xslt && matches!(local, "match" | "mode" | "version" | "as" | "priority") {
                    return None;
                } else {
                    substitute_template(value, &literals)
                };
                (changed != *value).then_some((name, changed))
            })
            .collect();
        for (name, value) in changes {
            xot.set_attribute(node, name, value);
        }
    }
    Ok(())
}

fn run(xml: &str, xslt: &str, params: &[Param]) -> Result<Transformed, TransformError> {
    let xslt = with_parameters(xslt, params)?;
    let program = compile(&xslt)?;
    let mut xot = Xot::new();
    let root = read_document(&mut xot, xml)?;
    let sequence = execute(&mut xot, root, &program, None)?;
    written(&sequence, &xot)
}

/// Compile a stylesheet as the engine is given it.
pub(crate) fn compile(xslt: &str) -> Result<xee_interpreter::interpreter::Program, TransformError> {
    compile_with(xslt, false)
}

/// [`compile`], with each instruction between the marks the XSLT debugger and profiler follow (`marked`; see
/// `xee_xslt_compiler::markers`): the same results and errors, a few more engine instructions.
pub(crate) fn compile_with(xslt: &str, marked: bool) -> Result<xee_interpreter::interpreter::Program, TransformError> {
    let units = measure(xslt)?;
    let namespaces = Namespaces::new(Namespaces::default_namespaces(), String::new(), FN_NAMESPACE.to_string());
    // On a stack sized for the largest declaration (`stack`, #220): the engine compiles each template, function and the global
    // variables together into one chain of code as long as their instructions and expressions, and recurses through it.
    let (formats, xslt) = decimal_formats(xslt)?;
    let xslt = xslt.as_str();
    let static_context = || {
        let mut sc = StaticContext::from_namespaces(namespaces);
        for (name, format) in formats {
            sc.add_decimal_format(name, format);
        }
        sc
    };
    let parse = || {
        if marked { xee_xslt_compiler::parse_with_markers(static_context(), xslt) } else { xee_xslt_compiler::parse(static_context(), xslt) }
    };
    crate::stack::with_stack_for(units, parse).map_err(|e| TransformError {
        message: format!("the stylesheet cannot be used: {} (the engine does not implement all of XSLT)", describe(&e)),
    })
}

/// The `xsl:decimal-format` declarations of a stylesheet (XSLT 3.0 §21.2.2) for `format-number`: declarations of one name are merged,
/// and a property given two values is an error (XTSE1290), as is a value that is not allowed (XTSE0020) or two properties with one
/// character (XTSE1300). (A stylesheet that is not well-formed has none; the engine says what is wrong with it.)
///
/// Also the stylesheet as the engine is given it: the engine does not know the declaration, so each is blanked out with spaces (its
/// line breaks kept), which keeps every other offset and line where it was.
#[allow(clippy::type_complexity)]
fn decimal_formats(xslt: &str) -> Result<(Vec<(Option<OwnedName>, DecimalFormat)>, String), TransformError> {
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
    let mut declared: Vec<(Option<OwnedName>, Vec<(String, String)>)> = Vec::new();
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
        match declared.iter_mut().find(|(n, _)| *n == name) {
            Some((_, existing)) => {
                for (p, v) in properties {
                    match existing.iter().find(|(q, _)| *q == p) {
                        Some((_, w)) if *w != v => {
                            return Err(TransformError {
                                message: format!("two xsl:decimal-format declarations give '{p}' different values (XTSE1290)"),
                            });
                        }
                        Some(_) => {}
                        None => existing.push((p, v)),
                    }
                }
            }
            None => declared.push((name, properties)),
        }
    }
    let formats = declared
        .into_iter()
        .map(|(name, properties)| {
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
        .collect::<Result<Vec<_>, _>>()?;
    Ok((formats, engine_text))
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
fn measure(xslt: &str) -> Result<usize, TransformError> {
    let mut xot = Xot::new();
    let Ok(root) = xot.parse(xslt) else { return Ok(0) };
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
    Ok(largest)
}

/// Read the document a stylesheet is applied to (its DOCTYPE blanked, see `Prepared::new`).
pub(crate) fn read_document(xot: &mut Xot, xml: &str) -> Result<xot::Node, TransformError> {
    let source = crate::without_doctype(xml);
    xot.parse(&source).map_err(|e| TransformError { message: format!("the document cannot be read: {e}") })
}

/// Run a compiled stylesheet with the document `root` as the context node (what the engine's own `evaluate` does after it has
/// parsed), telling `hook` about each instruction when there is one.
pub(crate) fn execute(
    xot: &mut Xot,
    root: xot::Node,
    program: &xee_interpreter::interpreter::Program,
    hook: Option<&mut dyn xee_interpreter::interpreter::hook::Hook>,
) -> Result<xee_interpreter::sequence::Sequence, TransformError> {
    let mut documents = xee_interpreter::xml::Documents::new();
    let handle = documents.add_root(None, root).map_err(|_| TransformError { message: "the document cannot be used".to_owned() })?;
    let context_node = documents.get_node_by_handle(handle).ok_or_else(|| TransformError { message: "the document cannot be used".to_owned() })?;
    let mut builder = program.dynamic_context_builder();
    builder.context_node(context_node);
    builder.documents(documents);
    let context = builder.build();
    let runnable = program.runnable(&context);
    let outcome = match hook {
        Some(hook) => runnable.many_with_hook(xot, hook),
        None => runnable.many(xot),
    };
    outcome.map_err(|e| TransformError { message: format!("the transformation failed: {}", describe(&e)) })
}

/// The result sequence written out: nodes as XML, text and values as their string.
pub(crate) fn written(sequence: &xee_interpreter::sequence::Sequence, xot: &Xot) -> Result<Transformed, TransformError> {
    let mut text = String::new();
    let mut items = 0usize;
    for item in sequence.iter() {
        items += 1;
        match item {
            Item::Node(node) => text.push_str(&xot.to_string(node).unwrap_or_else(|_| xot.string_value(node))),
            Item::Atomic(atomic) => {
                if !text.is_empty() && !text.ends_with(['\n', ' ']) {
                    text.push(' ');
                }
                text.push_str(&unquote(&atomic.xpath_representation()));
            }
            Item::Function(_) => return fail("the transformation made a function, which has no text"),
        }
        if text.len() > MAX_OUTPUT_BYTES {
            return fail("the result is larger than the 64 MB that is written out");
        }
    }
    Ok(Transformed { text, items })
}

fn describe(e: &xee_interpreter::error::SpannedError) -> String {
    let code = e.error.code();
    let message = e.error.message();
    if message.is_empty() { code } else { format!("{code}: {message}") }
}

/// An XPath string representation (`"a"`) as the string: one pair of the surrounding quotes off.
fn unquote(representation: &str) -> String {
    let quote = representation.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote {
        Some(q) if representation.len() >= 2 && representation.ends_with(q) => {
            representation.get(1..representation.len() - 1).unwrap_or_default().replace(&format!("{q}{q}"), &q.to_string())
        }
        _ => representation.to_owned(),
    }
}
