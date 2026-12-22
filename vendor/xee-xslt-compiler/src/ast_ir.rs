// XmlCraft patch: this file is largely rewritten (see vendor/README.md): global variables and parameters, named templates,
// template parameters, xsl:sort, xsl:message, built-in rules in every mode, `#current`, `current()`, union patterns, literal
// result elements with their namespaces, backwards-compatible behaviour for XSLT 1.0 stylesheets, and an error that names the
// instruction and its line for everything the engine does not implement, instead of ignoring it.

use ahash::{HashMap, HashMapExt, HashSet, HashSetExt};
use ibig::IBig;
use rust_decimal::Decimal;
use xee_name::{Name, Namespaces, FN_NAMESPACE};

use xee_interpreter::{context::StaticContext, error, interpreter};
use xee_ir::{compile_xslt, ir, Binding, Bindings, Variables};
use xee_xpath_ast::{ast as xpath_ast, pattern::transform_pattern, span::Spanned};
use xee_xslt_ast::{ast, error::AttributeError, error::ElementError, parse_transform};
use xot::xmlname::{NameStrInfo, OwnedName};

use crate::markers::{encode, Mark};
use crate::modules::{Stylesheet, Unit};
use crate::priority::default_priority;

/// The namespace of the error codes of the W3C specifications.
const ERR_NAMESPACE: &str = "http://www.w3.org/2005/xqt-errors";
/// The namespace of XmlCraft's own error codes.
const XMLCRAFT_NAMESPACE: &str = "http://xmlcraft.org/ns/xslt";
/// The priority of the built-in rules: below every rule of a stylesheet (they have the lowest import precedence).
const BUILT_IN_PRIORITY: &str = "-1000000";
const CODEPOINT_COLLATION: &str = "http://www.w3.org/2005/xpath-functions/collation/codepoint";

/// What the engine does for a node no rule of a mode matches (XSLT 3.0 §6.7, `xsl:mode on-no-match`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoMatch {
    TextOnlyCopy,
    ShallowCopy,
    DeepCopy,
    ShallowSkip,
    DeepSkip,
    Fail,
}

/// The built-in rules of a mode, in the order the profiler knows them (`document-node()`, `element()`, `text()`, `@*`,
/// `processing-instruction()`, `comment()`), for each kind.
fn built_in_text(kind: NoMatch) -> String {
    let apply = r##"<xsl:apply-templates mode="#current"/>"##;
    let apply_all = r##"<xsl:apply-templates select="@*|node()" mode="#current"/>"##;
    let string = r#"<xsl:value-of select="string(.)"/>"#;
    let copy = r#"<xsl:copy-of select="."/>"#;
    let shallow = format!("<xsl:copy>{apply_all}</xsl:copy>");
    let fail = r#"<xsl:sequence select="error(QName('http://www.w3.org/2005/xqt-errors', 'err:XTDE0555'), 'no template rule of the mode matches the node, and the mode has on-no-match=&quot;fail&quot;')"/>"#;
    let bodies: [&str; 6] = match kind {
        NoMatch::TextOnlyCopy => [apply, apply, string, string, "", ""],
        NoMatch::ShallowCopy => [&shallow, &shallow, copy, copy, copy, copy],
        NoMatch::DeepCopy => [copy, copy, copy, copy, copy, copy],
        NoMatch::ShallowSkip => [apply_all, apply_all, "", "", "", ""],
        NoMatch::DeepSkip => [apply, "", "", "", "", ""],
        NoMatch::Fail => [fail, fail, fail, fail, fail, fail],
    };
    let patterns = ["document-node()", "element()", "text()", "@*", "processing-instruction()", "comment()"];
    let mut text = String::from(r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">"#);
    for (pattern, body) in patterns.iter().zip(bodies) {
        text.push_str(&format!(r#"<xsl:template match="{pattern}" priority="{BUILT_IN_PRIORITY}">{body}</xsl:template>"#));
    }
    text.push_str("</xsl:stylesheet>");
    text
}

/// A named template: its number and its parameters (name, tunnel, required).
struct Named {
    index: usize,
    params: Vec<(Name, bool, bool)>,
}

struct IrConverter<'a> {
    variables: Variables,
    static_context: &'a StaticContext,
    /// The text of the module being compiled (for the line of an error).
    text: &'a str,
    // XmlCraft patch: the stylesheet's modules, and the one being compiled.
    units: &'a [Unit],
    unit: usize,
    /// Whether an expression calls `document()`, which needs to know the modules.
    uses_documents: bool,
    // XmlCraft patch: compile instruction marks (see `markers`) in the stylesheet's own declarations.
    marked: bool,
    marking: bool,
    // XmlCraft patch: compile the marks of XSLT back-mapping (every module; see `markers`), with each module's offset base, the
    // offset of the built-in rules' marks and the place of the built-in rule being compiled.
    mapped: bool,
    bases: Vec<usize>,
    built_in_base: usize,
    built_in_place: usize,
    /// Backwards-compatible behaviour (XSLT 3.0 §3.9): the stylesheet's version is below 2.0.
    compat: bool,
    /// The name `current()` is rewritten to.
    current_name: Name,
    named: HashMap<Name, Named>,
    /// Whether any template declares a parameter (else apply-templates passes none and the stack of parameters is not used).
    template_params: bool,
    /// Compiling a built-in rule (its apply-templates passes the parameters on).
    in_built_in: bool,
    /// The mode `#current` is, in the rule being compiled.
    current_mode: Option<ir::ApplyTemplatesModeValue>,
    /// Compiling where there is no current template rule (`for-each`, a function, a key, a global variable, …).
    no_rule: bool,
    /// The parameters (name and type) of the `xsl:iterate` instructions being compiled, innermost last.
    iterations: Vec<IterationParams>,
    /// Whether what is compiled ends the content of an `xsl:iterate`, where `xsl:break` and `xsl:next-iteration` may stand.
    tail: bool,
    /// The item of a sequence constructor that is in that position (compared by address).
    tail_item: Option<*const ast::SequenceConstructorItem>,
    /// The named modes the stylesheet uses, in order of first use.
    modes: Vec<OwnedName>,
    /// What each declared mode does with a node no rule matches (`None`: the unnamed mode).
    no_match: Vec<(Option<OwnedName>, NoMatch)>,
    /// The stylesheet's functions by name and arity, to the number of the compiled function.
    functions: xpath_ast::XsltFunctions,
    /// The patterns the run-time helpers match nodes against (keys, numbering, grouping).
    patterns: Vec<xee_xpath_ast::Pattern<ir::FunctionDefinition>>,
    /// The compiled functions of each attribute set, in declaration order.
    attribute_sets: HashMap<Name, Vec<usize>>,
}

type IterationParams = Vec<(Name, Option<xpath_ast::SequenceType>)>;

// XmlCraft patch: a stylesheet and its modules (see `modules`), compiled as one; `marked` marks the main module's instructions.
pub fn compile_stylesheet(
    static_context: StaticContext,
    stylesheet: &Stylesheet,
    marked: bool,
) -> error::SpannedResult<interpreter::Program> {
    let mut ir_converter = IrConverter::new(&static_context, &stylesheet.units, marked);
    let declarations = ir_converter.transform(&stylesheet.order)?;
    compile_xslt(declarations, static_context)
}

/// XmlCraft patch: [`compile_stylesheet`] with the marks XSLT back-mapping follows (see [`crate::markers`]): the same results and
/// errors, more engine instructions.
pub fn compile_stylesheet_mapped(static_context: StaticContext, stylesheet: &Stylesheet) -> error::SpannedResult<interpreter::Program> {
    let mut ir_converter = IrConverter::new(&static_context, &stylesheet.units, true);
    ir_converter.mapped = true;
    ir_converter.bases = stylesheet.mark_bases();
    ir_converter.built_in_base = stylesheet.built_in_base();
    ir_converter.marking = true;
    let declarations = ir_converter.transform(&stylesheet.order)?;
    compile_xslt(declarations, static_context)
}

pub fn parse(static_context: StaticContext, xslt: &str) -> error::SpannedResult<interpreter::Program> {
    parse_marked(static_context, xslt, false)
}

/// XmlCraft patch: [`parse`], with each instruction of the stylesheet between
/// an enter and an exit mark (see [`crate::markers`]). The program computes the
/// same results and errors; it runs a few more instructions.
pub fn parse_with_markers(static_context: StaticContext, xslt: &str) -> error::SpannedResult<interpreter::Program> {
    parse_marked(static_context, xslt, true)
}

fn parse_marked(static_context: StaticContext, xslt: &str, marked: bool) -> error::SpannedResult<interpreter::Program> {
    let stylesheet = Stylesheet::load(xslt, "", &mut |_, _| Err("no other files are read here".to_string()))?;
    compile_stylesheet(static_context, &stylesheet, marked)
}

/// An error of a stylesheet that has no place in one declaration.
pub(crate) fn module_error(code: &str, message: String) -> error::SpannedError {
    static_error(code, message)
}

/// `e`, saying that it is in the module at `location`.
pub(crate) fn in_module(e: error::SpannedError, location: &str) -> error::SpannedError {
    match e.error {
        error::Error::Application(a) => error::SpannedError {
            error: error::Error::Application(Box::new(error::ApplicationError::new(
                a.qname().clone(),
                format!("{} (in {location})", a.description()),
            ))),
            span: e.span,
        },
        other => error::SpannedError { error: other, span: e.span },
    }
}

/// The namespaces declared on the stylesheet element, as (prefix, URI), for names given as strings at run time (`key('p:k', …)`).
fn root_namespaces(text: &str) -> Vec<(String, String)> {
    let mut xot = xot::Xot::new();
    let Ok(root) = xot.parse(text) else { return Vec::new() };
    let Ok(top) = xot.document_element(root) else { return Vec::new() };
    xot.prefixes(top)
        .into_iter()
        .map(|(prefix, namespace)| (xot.prefix_str(prefix).to_string(), xot.namespace_str(namespace).to_string()))
        .collect()
}

/// The declarations of one kind by name: of several, the one of the highest import precedence counts, and two of that precedence
/// are an error. Declarations are given in ascending precedence.
struct Winners<K, V> {
    found: Vec<Winner<K, V>>,
}

struct Winner<K, V> {
    name: K,
    unit: usize,
    value: V,
    precedence: u32,
    offset: usize,
    twice: bool,
}

impl<K: PartialEq + Copy, V> Winners<K, V> {
    fn new() -> Self {
        Winners { found: Vec::new() }
    }

    fn declare(&mut self, name: K, value: V, unit: usize, precedence: u32, offset: usize) {
        match self.found.iter_mut().find(|w| w.name == name) {
            Some(winner) => {
                let twice = winner.precedence == precedence;
                *winner = Winner { name, unit, value, precedence, offset, twice };
            }
            None => self.found.push(Winner { name, unit, value, precedence, offset, twice: false }),
        }
    }

    /// A name declared twice with no declaration that overrides both: the name, and the module and place of the second.
    fn twice(&self) -> Option<(K, usize, usize)> {
        self.found.iter().find(|w| w.twice).map(|w| (w.name, w.unit, w.offset))
    }

    fn into_values(self) -> Vec<(usize, V)> {
        self.found.into_iter().map(|w| (w.unit, w.value)).collect()
    }
}

/// The variable `$err:local` of an `xsl:catch`.
fn error_variable(local: &str) -> Name {
    Name::new(local.to_string(), ERR_NAMESPACE.to_string(), "err".to_string())
}

/// A name in `xsl:catch errors` as `{namespace}local`, either part possibly `*`.
fn error_name(token: &str, namespaces: &[(String, String)]) -> Option<String> {
    if token == "*" {
        return Some("*".to_string());
    }
    if let Some(rest) = token.strip_prefix("Q{") {
        let (namespace, local) = rest.split_once('}')?;
        return Some(format!("{{{namespace}}}{local}"));
    }
    let (prefix, local) = token.split_once(':').unwrap_or(("", token));
    if local.is_empty() {
        return None;
    }
    let namespace = match prefix {
        "*" => "*",
        "" => "",
        prefix => namespaces.iter().find(|(p, _)| p == prefix).map(|(_, ns)| ns.as_str())?,
    };
    Some(format!("{{{namespace}}}{local}"))
}

/// Where a module has an `xml:base` attribute, if an element of it has one.
fn xml_base(text: &str) -> Option<usize> {
    let offset = text.find("xml:base")?;
    let mut xot = xot::Xot::new();
    let root = xot.parse(text).ok()?;
    let base = xot.add_name_ns("base", xot.xml_namespace());
    let found = xot.descendants(root).any(|n| xot.is_element(n) && xot.attributes(n).contains_key(base));
    found.then_some(offset)
}

/// The 1-based line of the byte `offset` of `text`.
fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes().iter().take(offset).filter(|b| **b == b'\n').count().saturating_add(1)
}

/// The name of the element whose span starts at `offset` (as written: `xsl:key`).
fn name_at(text: &str, offset: usize) -> String {
    let rest = text.get(offset..).unwrap_or_default();
    let rest = rest.strip_prefix('<').unwrap_or(rest);
    rest.chars().take_while(|c| !c.is_whitespace() && !matches!(c, '>' | '/')).take(80).collect()
}

fn coded(namespace: &str, code: &str, message: String) -> error::SpannedError {
    let prefix = if namespace == ERR_NAMESPACE { "err" } else { "" };
    error::SpannedError {
        error: error::Error::Application(Box::new(error::ApplicationError::new(
            OwnedName::new(code.to_string(), namespace.to_string(), prefix.to_string()),
            message,
        ))),
        span: None,
    }
}

/// A static error of the XSLT specification.
fn static_error(code: &str, message: String) -> error::SpannedError {
    coded(ERR_NAMESPACE, code, message)
}

/// What the parser of stylesheets found wrong, said with the line.
pub(crate) fn parse_error(text: &str, e: &ElementError) -> error::SpannedError {
    let at = |offset: usize| format!("line {}", line_of(text, offset));
    match e {
        ElementError::Incomplete { span } => static_error(
            "XTSE0010",
            format!("'{}' ({}) lacks a child element it needs", name_at(text, span.start), at(span.start)),
        ),
        ElementError::Unexpected { span } | ElementError::Misplaced { span } => static_error(
            "XTSE0010",
            format!(
                "'{}' ({}) is not allowed here, or is an XSLT element XmlCraft's XSLT engine does not implement",
                name_at(text, span.start),
                at(span.start)
            ),
        ),
        ElementError::UnexpectedEnd => static_error("XTSE0010", "the stylesheet ends where an element was expected".to_string()),
        ElementError::Attribute(a) => match a {
            AttributeError::NotFound { name, span } => static_error(
                "XTSE0010",
                format!("'{}' ({}) needs the attribute '{}'", name_at(text, span.start), at(span.start), name.local),
            ),
            AttributeError::Unexpected { name, span } => {
                static_error("XTSE0090", format!("the attribute '{}' ({}) is not allowed here", name.local, at(span.start)))
            }
            AttributeError::Invalid { value, span } => {
                static_error("XTSE0020", format!("the attribute value '{value}' ({}) is not allowed", at(span.start)))
            }
            AttributeError::InvalidEqName { value, span } => {
                static_error("XTSE0020", format!("'{value}' ({}) is not a valid name", at(span.start)))
            }
            AttributeError::XPathParser(p) => xpath_parse_error(text, p),
            AttributeError::ValueTemplate(v) => value_template_error(text, v),
            AttributeError::Internal => static_error("XTSE0010", "the stylesheet cannot be read".to_string()),
        },
        ElementError::ValueTemplate(v) => value_template_error(text, v),
        ElementError::XPathRunTime(e) => {
            static_error("XTSE0010", format!("a use-when or static expression failed: {}: {}", e.error.code(), e.error.message()))
        }
        ElementError::Internal => static_error("XTSE0010", "the stylesheet cannot be read".to_string()),
        ElementError::Unsupported => coded(
            XMLCRAFT_NAMESPACE,
            "XMLC0010",
            "the stylesheet uses something XmlCraft's XSLT engine does not implement".to_string(),
        ),
        ElementError::NotImplemented { what, span } => {
            let what = if what.is_empty() { name_at(text, span.start) } else { what.clone() };
            coded(XMLCRAFT_NAMESPACE, "XMLC0010", format!("{what} ({}) is not implemented by XmlCraft's XSLT engine", at(span.start)))
        }
        ElementError::NotWellFormed(message) => static_error("XTSE0010", format!("the stylesheet is not well-formed XML: {message}")),
        ElementError::StaticEvaluation(message) => {
            static_error("XTSE0010", format!("a use-when or static expression cannot be evaluated: {message}"))
        }
    }
}

fn xpath_parse_error(text: &str, e: &xee_xpath_ast::ParserError) -> error::SpannedError {
    use xee_xpath_ast::ParserError::*;
    let line = line_of(text, e.span().start);
    let what = match e {
        ExpectedFound { .. } => "a syntax error".to_string(),
        UnknownPrefix { prefix, .. } => format!("the prefix '{prefix}' is not declared"),
        Reserved { name, .. } => format!("'{name}' is a reserved name"),
        ArityOverflow { .. } => "too many arguments".to_string(),
        UnknownType { name, .. } => format!("the type '{}' is not known", name.local_name()),
        IllegalFunctionInPattern { name, .. } => format!("the function '{}' is not allowed in a pattern", name.local_name()),
        NestingTooDeep { limit, .. } => format!("the expression nests more than {limit} levels"),
        TooLong { limit, .. } => format!("the expression has more than {limit} tokens"),
        SchemaTest { .. } => "schema-element() and schema-attribute() need a schema, and there is none".to_string(),
    };
    let code = if matches!(e, SchemaTest { .. }) { "XPST0008" } else { "XPST0003" };
    static_error(code, format!("an XPath expression on line {line} cannot be read: {what}"))
}

fn value_template_error(text: &str, e: &xee_xslt_ast::error::ValueTemplateError) -> error::SpannedError {
    use xee_xslt_ast::error::ValueTemplateError::*;
    match e {
        UnescapedCurly { c, span } => {
            static_error("XTSE0370", format!("a '{c}' in a value template (line {}) is not doubled", line_of(text, span.start)))
        }
        IllegalSlice => static_error("XTSE0350", "a value template cannot be read".to_string()),
        XPath(p) => xpath_parse_error(text, p),
    }
}

fn sp<T>(value: T) -> Spanned<T> {
    Spanned::new(value, (0..0).into())
}

fn string_atom(s: &str) -> ir::AtomS {
    sp(ir::Atom::Const(ir::Const::String(s.to_string())))
}

fn integer_atom(i: usize) -> ir::AtomS {
    sp(ir::Atom::Const(ir::Const::Integer(IBig::from(i))))
}

fn empty_atom() -> ir::AtomS {
    sp(ir::Atom::Const(ir::Const::EmptySequence))
}

/// A name as the key of a parameter: `{namespace}local`, or `local` without a namespace.
fn clark(name: &Name) -> String {
    if name.namespace().is_empty() {
        name.local_name().to_string()
    } else {
        format!("{{{}}}{}", name.namespace(), name.local_name())
    }
}

fn display(name: &Name) -> String {
    if name.prefix().is_empty() {
        name.local_name().to_string()
    } else {
        format!("{}:{}", name.prefix(), name.local_name())
    }
}

impl<'a> IrConverter<'a> {
    fn new(static_context: &'a StaticContext, units: &'a [Unit], marked: bool) -> Self {
        let mut converter = IrConverter {
            variables: Variables::new(),
            static_context,
            text: "",
            units,
            unit: 0,
            uses_documents: false,
            marked,
            marking: false,
            mapped: false,
            bases: Vec::new(),
            built_in_base: 0,
            built_in_place: 0,
            compat: false,
            current_name: Name::new("current".to_string(), XMLCRAFT_NAMESPACE.to_string(), String::new()),
            named: HashMap::new(),
            template_params: false,
            in_built_in: false,
            current_mode: None,
            no_rule: false,
            iterations: Vec::new(),
            tail: false,
            tail_item: None,
            modes: Vec::new(),
            no_match: Vec::new(),
            functions: xpath_ast::XsltFunctions::default(),
            patterns: Vec::new(),
            attribute_sets: HashMap::new(),
        };
        converter.enter(0);
        converter
    }

    /// Turn to module `unit`: its text (for lines), its version and whether its instructions are marked (the main module's only).
    fn enter(&mut self, unit: usize) {
        let units: &'a [Unit] = self.units;
        if let Some(u) = units.get(unit) {
            self.unit = unit;
            self.text = &u.text;
            self.compat = u.transform.version < Decimal::from(2);
        }
    }

    /// Whether what is compiled now is between instruction marks.
    fn mark_here(&self) -> bool {
        self.mapped || (self.marked && self.unit == 0)
    }

    /// `done`, its error saying which module it is in (but for the main one).
    fn located<T>(&self, done: error::SpannedResult<T>) -> error::SpannedResult<T> {
        done.map_err(|e| match self.units.get(self.unit) {
            Some(unit) if self.unit != 0 => in_module(e, &unit.location),
            _ => e,
        })
    }

    /// The import precedence of module `unit` and the lowest of those its level imports.
    fn precedence(&self, unit: usize) -> (u32, u32) {
        self.units.get(unit).map_or((0, 0), |u| (u.precedence, u.lowest))
    }

    fn line(&self, offset: usize) -> usize {
        line_of(self.text, offset)
    }

    /// The error for something the engine does not implement: what it is, where.
    fn not_implemented(&self, what: &str, offset: usize) -> error::SpannedError {
        coded(
            XMLCRAFT_NAMESPACE,
            "XMLC0010",
            format!("{what} (line {}) is not implemented by XmlCraft's XSLT engine", self.line(offset)),
        )
    }

    fn element_not_implemented(&self, offset: usize) -> error::SpannedError {
        let name = name_at(self.text, offset);
        self.not_implemented(&name, offset)
    }

    fn static_function_atom(&mut self, name: &str, arity: u8) -> error::SpannedResult<ir::Atom> {
        let id = self
            .static_context
            .function_id_by_name(&Name::new(name.to_string(), FN_NAMESPACE.to_string(), String::new()), arity)
            .ok_or_else(|| static_error("XPST0017", format!("the engine has no function {name}#{arity}")))?;
        Ok(ir::Atom::Const(ir::Const::StaticFunctionReference(id, None)))
    }

    /// A call of the engine's function `name` with `args`.
    fn call(&mut self, name: &str, args: Vec<ir::AtomS>) -> error::SpannedResult<Bindings> {
        let arity = u8::try_from(args.len()).map_err(|_| static_error("XPST0017", format!("too many arguments for {name}")))?;
        let atom = self.static_function_atom(name, arity)?;
        Ok(Bindings::empty().bind_expr_no_span(&mut self.variables, ir::Expr::FunctionCall(ir::FunctionCall { atom: sp(atom), args })))
    }

    fn bind(&mut self, bindings: Bindings, expr: ir::Expr) -> Bindings {
        let bindings = match self.context_mark(&expr) {
            Some(mark) => bindings.bind(mark),
            None => bindings,
        };
        bindings.bind_expr_no_span(&mut self.variables, expr)
    }

    fn value(&mut self, expr: ir::Expr) -> Bindings {
        self.bind(Bindings::empty(), expr)
    }

    /// XmlCraft patch: the context mark (see [`crate::markers`]) before an expression that constructs a node, when mapping and
    /// there is a context item.
    fn context_mark(&mut self, expr: &ir::Expr) -> Option<Binding> {
        use ir::Expr as E;
        if !self.mapped
            || !matches!(
                expr,
                E::XmlElement(_)
                    | E::XmlAttribute(_)
                    | E::XmlText(_)
                    | E::XmlComment(_)
                    | E::XmlProcessingInstruction(_)
                    | E::CopyShallow(_)
                    | E::CopyDeep(_)
            )
        {
            return None;
        }
        let names = self.variables.current_context_names()?;
        let code = encode(Mark::Context, 0)?;
        let atom = Spanned::new(ir::Atom::Variable(names.item), (code..code).into());
        Some(Binding::new(self.variables.new_name(), ir::Expr::Atom(atom), (code..code).into()))
    }

    /// XmlCraft patch: when mapping, `bindings` between the marks of the element whose name is at `offset` in the module.
    fn mapped_mark(&mut self, offset: usize, bindings: Bindings) -> Bindings {
        if self.mapped {
            self.marked(offset, bindings)
        } else {
            bindings
        }
    }

    /// `true()` or `false()`.
    fn boolean(&mut self, b: bool) -> error::SpannedResult<Bindings> {
        self.call(if b { "true" } else { "false" }, Vec::new())
    }

    /// The sequence of the atoms' values, in order.
    fn comma(&mut self, atoms: Vec<ir::AtomS>) -> Bindings {
        let mut atoms = atoms.into_iter();
        let Some(first) = atoms.next() else { return Bindings::empty() };
        let mut acc = self.value(ir::Expr::Atom(first));
        for atom in atoms {
            let (left, bindings) = acc.atom_bindings();
            acc = self.bind(bindings, ir::Expr::Binary(ir::Binary { left, op: ir::BinaryOperator::Comma, right: atom }));
        }
        acc
    }

    /// The two parts one after the other.
    fn then(&mut self, first: Bindings, second: Bindings) -> Bindings {
        let (left, first) = first.atom_bindings();
        let (right, second) = second.atom_bindings();
        let bindings = first.concat(second);
        self.bind(bindings, ir::Expr::Binary(ir::Binary { left, op: ir::BinaryOperator::Comma, right }))
    }

    /// The value of `bindings` after `effect` has been run (its value is dropped).
    fn after(&mut self, effect: Bindings, bindings: Bindings) -> Bindings {
        effect.concat(bindings)
    }

    /// A document node with the content (a temporary tree, XSLT 3.0 §9.4).
    fn document_of(&mut self, content: Bindings) -> Bindings {
        let (content, bindings) = content.atom_bindings();
        let (document, bindings) = self.bind(bindings, ir::Expr::XmlDocument(ir::XmlRoot {})).atom_bindings();
        self.bind(bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent: document, child: content }))
    }

    /// The value converted to `as` by the function conversion rules (an error when it cannot be).
    fn convert(&mut self, value: Bindings, as_: &xpath_ast::SequenceType) -> Bindings {
        let (value, bindings) = value.atom_bindings();
        let param = self.variables.new_name();
        let definition = ir::FunctionDefinition {
            params: vec![ir::Param { name: param.clone(), type_: Some(as_.clone()) }],
            return_type: None,
            body: Box::new(sp(ir::Expr::Atom(sp(ir::Atom::Variable(param))))),
        };
        let (function, bindings) = self.bind(bindings, ir::Expr::FunctionDefinition(definition)).atom_bindings();
        self.bind(bindings, ir::Expr::FunctionCall(ir::FunctionCall { atom: function, args: vec![value] }))
    }

    fn context_params(names: &ir::ContextNames) -> Vec<ir::Param> {
        vec![
            ir::Param { name: names.item.clone(), type_: None },
            ir::Param { name: names.position.clone(), type_: None },
            ir::Param { name: names.last.clone(), type_: None },
        ]
    }

    // ---- the stylesheet ----

    fn transform(&mut self, order: &[(usize, usize)]) -> error::SpannedResult<ir::Declarations> {
        use ast::Declaration::*;
        let units: &'a [Unit] = self.units;
        // What is declared, before anything is compiled: globals, named templates, functions and modes are referred to from
        // everywhere. The declarations come in ascending import precedence, so the winner of a name is the last one seen.
        let mut globals: Winners<&'a Name, (Option<&'a ast::Param>, Option<&'a ast::Variable>)> = Winners::new();
        let mut named_templates: Winners<&'a Name, &'a ast::Template> = Winners::new();
        let mut stylesheet_functions: Winners<(&'a Name, usize), &'a ast::Function> = Winners::new();
        let mut matched: Vec<(usize, &'a ast::Template)> = Vec::new();
        let mut keys: Vec<(usize, &'a ast::Key)> = Vec::new();
        let mut attribute_sets: Vec<(usize, &'a ast::AttributeSet)> = Vec::new();
        for &(unit, index) in order {
            let Some(declaration) = units.get(unit).and_then(|u| u.transform.declarations.get(index)) else { continue };
            let precedence = self.precedence(unit).0;
            self.enter(unit);
            match declaration {
                Variable(variable) => globals.declare(&variable.name, (None, Some(&**variable)), unit, precedence, variable.span.start),
                Param(param) => {
                    if param.tunnel {
                        let line = self.line(param.span.start);
                        return self.located(Err(static_error("XTSE0020", format!("a global parameter (line {line}) cannot be a tunnel parameter"))));
                    }
                    globals.declare(&param.name, (Some(&**param), None), unit, precedence, param.span.start);
                }
                Template(template) => {
                    if !template.params.is_empty() {
                        self.template_params = true;
                    }
                    if let Some(name) = &template.name {
                        named_templates.declare(name, &**template, unit, precedence, template.span.start);
                    }
                    if template.match_.is_some() {
                        matched.push((unit, template));
                    }
                }
                Mode(mode) => {
                    let done = self.mode(mode);
                    self.located(done)?;
                }
                Function(function) => {
                    let line = self.line(function.span.start);
                    let name = &function.name;
                    if name.namespace().is_empty() {
                        return self.located(Err(static_error("XTSE0740", format!("the function {} (line {line}) needs a name with a prefix", display(name)))));
                    }
                    if name.namespace() == FN_NAMESPACE {
                        return self.located(Err(static_error("XTSE0080", format!("the function {} (line {line}) is in a reserved namespace", display(name)))));
                    }
                    stylesheet_functions.declare((name, function.params.len()), &**function, unit, precedence, function.span.start);
                }
                Key(key) => keys.push((unit, key)),
                AttributeSet(set) => attribute_sets.push((unit, set)),
                // Followed when the stylesheet was read.
                Include(_) | Import(_) => {}
                // Applied by the embedder (serialization, the source document's white space).
                Output(_) | StripSpace(_) | PreserveSpace(_) | CharacterMap(_) => {}
                _ => {
                    let done = Err(self.element_not_implemented(declaration_offset(declaration)));
                    return self.located(done);
                }
            }
        }
        if let Some((name, unit, offset)) = globals.twice() {
            self.enter(unit);
            let message = format!("the global variable ${} (line {}) is declared twice", display(name), self.line(offset));
            return self.located(Err(static_error("XTSE0630", message)));
        }
        if let Some((name, unit, offset)) = named_templates.twice() {
            self.enter(unit);
            let message = format!("two templates (line {}) are named {}", self.line(offset), display(name));
            return self.located(Err(static_error("XTSE0660", message)));
        }
        if let Some(((name, arity), unit, offset)) = stylesheet_functions.twice() {
            self.enter(unit);
            let message = format!("two functions (line {}) are named {} with {arity} parameters", self.line(offset), display(name));
            return self.located(Err(static_error("XTSE0770", message)));
        }
        let globals = globals.into_values();
        let named_templates = named_templates.into_values();
        let stylesheet_functions = stylesheet_functions.into_values();

        for (index, (_, template)) in named_templates.iter().enumerate() {
            let Some(name) = &template.name else { continue };
            let params = template.params.iter().map(|p| (p.name.clone(), p.tunnel, p.required)).collect();
            self.named.insert(name.clone(), Named { index, params });
        }
        for (k, (_, (param, variable))) in globals.iter().enumerate() {
            let Some(name) = param.map(|p| &p.name).or(variable.map(|v| &v.name)) else { continue };
            let atom = self.static_function_atom("xmlcraft-xslt-global", 1)?;
            let call = ir::Expr::FunctionCall(ir::FunctionCall { atom: sp(atom), args: vec![integer_atom(k)] });
            self.variables.set_global(name.clone(), call);
        }

        // Every compiled function of the stylesheet has a number, known before anything is compiled: the named templates, then the
        // stylesheet functions, the values of the keys and the attribute sets.
        for (i, (_, function)) in stylesheet_functions.iter().enumerate() {
            let slot = (function.name.namespace().to_string(), function.name.local_name().to_string(), function.params.len());
            self.functions.insert(slot, named_templates.len().saturating_add(i));
        }
        let first_key = named_templates.len().saturating_add(stylesheet_functions.len());
        let first_set = first_key.saturating_add(keys.len());
        for (i, (_, set)) in attribute_sets.iter().enumerate() {
            self.attribute_sets.entry(set.name.clone()).or_default().push(first_set.saturating_add(i));
        }
        self.enter(0);
        let sets: Vec<&ast::AttributeSet> = attribute_sets.iter().map(|(_, set)| *set).collect();
        self.check_attribute_sets(&sets)?;

        // The rules: the built-in rules of the unnamed mode first (the profiler knows them as the first six), then the stylesheet's,
        // then the built-in rules of the named modes.
        let mut rules = Vec::new();
        self.built_in_rules(None, &mut rules)?;
        for &(unit, template) in &matched {
            self.enter(unit);
            self.marking = self.mark_here();
            let done = self.rule(template, &mut rules);
            self.located(done)?;
        }
        self.marking = false;
        self.enter(0);

        // main: install the globals and the named templates, then apply templates to the document.
        let context_names = self.variables.push_context();
        let mut global_atoms = Vec::new();
        let mut name_atoms = Vec::new();
        let mut bindings = Bindings::empty();
        for (unit, (param, variable)) in &globals {
            self.enter(*unit);
            self.marking = self.mark_here();
            let value = match (param, variable) {
                (Some(param), _) => {
                    let value = self.global_param(param);
                    self.located(value)?
                }
                (_, Some(variable)) => {
                    let value = self.without_rule(|c| c.variable_value(variable.select.as_ref(), &variable.sequence_constructor, variable.as_.as_ref()));
                    let value = self.located(value)?;
                    self.marked(variable.span.start, value)
                }
                _ => Bindings::empty(),
            };
            let definition = ir::FunctionDefinition { params: Vec::new(), return_type: None, body: Box::new(value.expr()) };
            let (atom, b) = self.value(ir::Expr::FunctionDefinition(definition)).atom_bindings();
            bindings = bindings.concat(b);
            global_atoms.push(atom);
            let name = param.map(|p| display(&p.name)).or(variable.map(|v| display(&v.name))).unwrap_or_default();
            name_atoms.push(string_atom(&name));
        }
        let mut template_atoms = Vec::new();
        for (unit, template) in &named_templates {
            self.enter(*unit);
            self.marking = self.mark_here();
            let definition = self.template_function(template);
            let definition = self.located(definition)?;
            let (atom, b) = self.value(ir::Expr::FunctionDefinition(definition)).atom_bindings();
            bindings = bindings.concat(b);
            template_atoms.push(atom);
        }
        for (unit, function) in &stylesheet_functions {
            self.enter(*unit);
            self.marking = self.mark_here();
            let definition = self.stylesheet_function(function);
            let definition = self.located(definition)?;
            let (atom, b) = self.value(ir::Expr::FunctionDefinition(definition)).atom_bindings();
            bindings = bindings.concat(b);
            template_atoms.push(atom);
        }
        let mut key_specs = Vec::new();
        for (i, (unit, key)) in keys.iter().enumerate() {
            self.enter(*unit);
            self.marking = self.mark_here();
            let done = self.key(key);
            let (definition, pattern) = self.located(done)?;
            let (atom, b) = self.value(ir::Expr::FunctionDefinition(definition)).atom_bindings();
            bindings = bindings.concat(b);
            template_atoms.push(atom);
            key_specs.push(string_atom(&clark(&key.name)));
            key_specs.push(string_atom(&pattern.to_string()));
            key_specs.push(string_atom(&first_key.saturating_add(i).to_string()));
            key_specs.push(string_atom(if key.composite { "yes" } else { "no" }));
        }
        for (unit, set) in &attribute_sets {
            self.enter(*unit);
            self.marking = self.mark_here();
            let definition = self.attribute_set(set);
            let definition = self.located(definition)?;
            let (atom, b) = self.value(ir::Expr::FunctionDefinition(definition)).atom_bindings();
            bindings = bindings.concat(b);
            template_atoms.push(atom);
        }
        self.marking = false;
        self.enter(0);
        let (globals_array, b) = self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(global_atoms))).atom_bindings();
        bindings = bindings.concat(b);
        let (names, b) = self.comma(name_atoms).atom_bindings();
        bindings = bindings.concat(b);
        let (templates_array, b) =
            self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(template_atoms))).atom_bindings();
        bindings = bindings.concat(b);
        let install = self.call("xmlcraft-xslt-install", vec![globals_array, names, templates_array])?;
        bindings = bindings.concat(install);
        // What the run-time needs to know of the stylesheet itself: the namespaces its names are written with (the main module's
        // first), its functions, and for `document()` where each module is and what it says.
        let mut namespaces: Vec<ir::AtomS> = Vec::new();
        for unit in units {
            for (prefix, namespace) in root_namespaces(&unit.text) {
                namespaces.push(string_atom(&prefix));
                namespaces.push(string_atom(&namespace));
            }
        }
        let (namespaces, b) = self.comma(namespaces).atom_bindings();
        bindings = bindings.concat(b);
        let mut functions: Vec<String> =
            self.functions.keys().map(|(namespace, local, arity)| format!("{{{namespace}}}{local}#{arity}")).collect();
        functions.sort_unstable();
        let (functions, b) = self.comma(functions.iter().map(|f| string_atom(f)).collect()).atom_bindings();
        bindings = bindings.concat(b);
        let mut modules = Vec::new();
        if self.uses_documents {
            // `xml:base` would move where they are read from: refused, not read from the wrong place.
            for (index, unit) in units.iter().enumerate() {
                if let Some(offset) = xml_base(&unit.text) {
                    self.enter(index);
                    let error = self.not_implemented("xml:base in a stylesheet that reads documents", offset);
                    return self.located(Err(error));
                }
            }
            for unit in units {
                modules.push(string_atom(&unit.location));
                modules.push(string_atom(&unit.text));
            }
        }
        let (modules, b) = self.comma(modules).atom_bindings();
        bindings = bindings.concat(b);
        let install = self.call("xmlcraft-xslt-stylesheet", vec![namespaces, functions, modules])?;
        bindings = bindings.concat(install);
        if !key_specs.is_empty() {
            let (specs, b) = self.comma(key_specs).atom_bindings();
            bindings = bindings.concat(b);
            let (compat, b) = self.boolean(self.compat)?.atom_bindings();
            bindings = bindings.concat(b);
            let install = self.call("xmlcraft-xslt-keys", vec![specs, compat])?;
            bindings = bindings.concat(install);
        }
        let root = xpath_ast::XPath::parse("/", &Namespaces::default(), &xee_name::VariableNames::new())
            .map_err(|_| static_error("XTSE0010", "the initial template cannot be compiled".to_string()))?;
        let (select, select_bindings) = self.xpath(&root.0)?.atom_bindings();
        bindings = bindings.concat(select_bindings);
        let apply = self.bind(
            Bindings::empty(),
            ir::Expr::ApplyTemplates(ir::ApplyTemplates { mode: ir::ApplyTemplatesModeValue::Unnamed, select }),
        );
        bindings = bindings.concat(apply);
        self.variables.pop_context();
        let main = ir::FunctionDefinition {
            params: Self::context_params(&context_names),
            return_type: None,
            body: Box::new(bindings.expr()),
        };

        // The built-in rules of each named mode the stylesheet uses.
        let mut done = 0;
        while done < self.modes.len() {
            let mode = self.modes.get(done).cloned();
            done += 1;
            if let Some(mode) = mode {
                self.built_in_rules(Some(mode), &mut rules)?;
            }
        }

        let mut declarations = ir::Declarations::new(main);
        declarations.rules = rules;
        declarations.patterns = std::mem::take(&mut self.patterns);
        declarations.modes.insert(None, ir::Mode {});
        for mode in &self.modes {
            declarations.modes.insert(Some(mode.clone()), ir::Mode {});
        }
        Ok(declarations)
    }

    /// `xsl:next-match` and `xsl:apply-imports` (XSLT 3.0 §6.8): the context item given to the next rule after the current one, or
    /// (`imports`) to the next one among the imported modules' rules, with the parameters named here.
    fn apply_next(&mut self, with_params: &[&ast::WithParam], imports: bool) -> error::SpannedResult<Bindings> {
        if self.no_rule {
            let message = "xsl:next-match or xsl:apply-imports is used where there is no current template rule";
            return self.call("xmlcraft-xslt-error", vec![string_atom("XTDE0560"), string_atom(message)]);
        }
        let mut args = self.context_args();
        let (imports, bindings) = self.boolean(imports)?.atom_bindings();
        args.push(imports);
        let call = self.call("xmlcraft-xslt-apply-next", args)?;
        let apply = bindings.concat(call);
        if with_params.is_empty() && !self.template_params {
            return Ok(apply);
        }
        let (normal, tunnel, param_bindings) = self.with_params(with_params)?;
        self.with_pushed(normal, tunnel, param_bindings, apply)
    }

    /// Compile what is evaluated with no current template rule (XSLT 3.0 §6.7), whatever rule it is written in.
    fn without_rule<T>(&mut self, compile: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.no_rule, true);
        let result = compile(self);
        self.no_rule = saved;
        result
    }

    /// A stylesheet function: its parameters as arguments, with no context item.
    fn stylesheet_function(&mut self, function: &ast::Function) -> error::SpannedResult<ir::FunctionDefinition> {
        self.variables.push_absent_context();
        let saved = self.variables.locals();
        let mut params = Vec::new();
        let mut problem = None;
        for param in &function.params {
            if param.select.is_some() || !param.sequence_constructor.is_empty() {
                problem = Some(static_error(
                    "XTSE0760",
                    format!("the parameter ${} of a function (line {}) cannot have a default", display(&param.name), self.line(param.span.start)),
                ));
            }
            params.push(ir::Param { name: self.variables.bind_local(&param.name), type_: param.as_.clone() });
        }
        let body = self.without_rule(|c| c.sequence_constructor(&function.sequence_constructor)).map(|body| {
            let body = self.mapped_mark(function.span.start, body);
            match &function.as_ {
                Some(as_) => self.convert(body, as_),
                None => body,
            }
        });
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        if let Some(problem) = problem {
            return Err(problem);
        }
        Ok(ir::FunctionDefinition { params, return_type: None, body: Box::new(body?.expr()) })
    }

    /// The pattern as one the run-time helpers can match, and its number.
    fn pattern(&mut self, pattern: &ast::Pattern, offset: usize) -> error::SpannedResult<usize> {
        if rooted(&pattern.pattern) {
            return Err(self.not_implemented("a pattern that starts with a variable or a function (id(), key(), doc(), root())", offset));
        }
        let compiled = transform_pattern(&pattern.pattern, |expr| self.pattern_predicate(expr))?;
        self.patterns.push(compiled);
        Ok(self.patterns.len().saturating_sub(1))
    }

    /// The function that gives a key's values for a node, and the number of the key's pattern.
    fn key(&mut self, key: &ast::Key) -> error::SpannedResult<(ir::FunctionDefinition, usize)> {
        let offset = key.span.start;
        if key.collation.as_ref().is_some_and(|c| c.as_str() != CODEPOINT_COLLATION) {
            return Err(self.not_implemented("xsl:key collation", offset));
        }
        if key.use_.is_some() != key.sequence_constructor.is_empty() {
            return Err(static_error("XTSE1205", format!("xsl:key (line {}) needs a use attribute or content, not both", self.line(offset))));
        }
        let pattern = self.pattern(&key.match_, offset)?;
        let context_names = self.variables.push_context();
        let saved = self.variables.locals();
        let body = match &key.use_ {
            Some(use_) => self.expression(use_),
            None => self.without_rule(|c| c.sequence_constructor(&key.sequence_constructor)),
        };
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        let definition = ir::FunctionDefinition { params: Self::context_params(&context_names), return_type: None, body: Box::new(body?.expr()) };
        Ok((definition, pattern))
    }

    /// Refuse attribute sets that use each other in a circle (XTSE0720), and names no set has (XTSE0710).
    fn check_attribute_sets(&self, sets: &[&ast::AttributeSet]) -> error::SpannedResult<()> {
        let mut done = HashSet::new();
        for set in sets {
            // A depth-first walk with its own stack: (name, whether its uses have been walked).
            let mut path = HashSet::new();
            let mut stack = vec![(set.name.clone(), false)];
            while let Some((name, walked)) = stack.pop() {
                if walked {
                    path.remove(&name);
                    done.insert(name);
                    continue;
                }
                if done.contains(&name) {
                    continue;
                }
                if !path.insert(name.clone()) {
                    return Err(static_error("XTSE0720", format!("the attribute set {} uses itself", display(&name))));
                }
                stack.push((name.clone(), true));
                if !self.attribute_sets.contains_key(&name) {
                    return Err(static_error("XTSE0710", format!("no attribute set is named {}", display(&name))));
                }
                for used in sets.iter().filter(|s| s.name == name).flat_map(|s| s.use_attribute_sets.iter().flatten()) {
                    stack.push((used.clone(), false));
                }
            }
        }
        Ok(())
    }

    /// The function of one `xsl:attribute-set` declaration: the attributes of the sets it uses, then its own.
    fn attribute_set(&mut self, set: &ast::AttributeSet) -> error::SpannedResult<ir::FunctionDefinition> {
        let context_names = self.variables.push_context();
        let saved = self.variables.locals();
        let body = self.attribute_set_body(set);
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        Ok(ir::FunctionDefinition { params: Self::context_params(&context_names), return_type: None, body: Box::new(body?.expr()) })
    }

    fn attribute_set_body(&mut self, set: &ast::AttributeSet) -> error::SpannedResult<Bindings> {
        let used = set.use_attribute_sets.clone().unwrap_or_default();
        let mut body = self.used_attribute_sets(&used, set.span.start)?;
        for attribute in &set.attributes {
            let next = self.attribute(attribute)?;
            let next = self.mapped_mark(attribute.span.start, next);
            body = Some(match body {
                Some(body) => self.then(body, next),
                None => next,
            });
        }
        Ok(body.unwrap_or_else(|| self.comma_or_empty(Vec::new())))
    }

    /// The sequence of the atoms, `()` when there are none.
    fn comma_or_empty(&mut self, atoms: Vec<ir::AtomS>) -> Bindings {
        if atoms.is_empty() {
            self.value(ir::Expr::Atom(empty_atom()))
        } else {
            self.comma(atoms)
        }
    }

    /// The context item, position and size of the instruction, as the arguments of a compiled function (absent stays absent).
    fn context_args(&self) -> Vec<ir::AtomS> {
        match self.variables.current_context_names() {
            Some(names) => vec![sp(ir::Atom::Variable(names.item)), sp(ir::Atom::Variable(names.position)), sp(ir::Atom::Variable(names.last))],
            None => vec![empty_atom(), empty_atom(), empty_atom()],
        }
    }

    /// The attributes of the attribute sets named, in order (`None` when none is named).
    fn used_attribute_sets(&mut self, names: &[Name], offset: usize) -> error::SpannedResult<Option<Bindings>> {
        let mut all: Option<Bindings> = None;
        for name in names {
            let Some(functions) = self.attribute_sets.get(name).cloned() else {
                return Err(static_error("XTSE0710", format!("no attribute set is named {} (line {})", display(name), self.line(offset))));
            };
            for k in functions {
                let (function, call) = self.call("xmlcraft-xslt-template", vec![integer_atom(k)])?.atom_bindings();
                let args = self.context_args();
                let next = self.bind(call, ir::Expr::FunctionCall(ir::FunctionCall { atom: function, args }));
                all = Some(match all {
                    Some(all) => self.then(all, next),
                    None => next,
                });
            }
        }
        Ok(all)
    }

    /// `bindings` with the attributes of the sets named put on `element`.
    fn with_attribute_sets(&mut self, bindings: Bindings, element: ir::AtomS, names: &[Name], offset: usize) -> error::SpannedResult<Bindings> {
        let Some(attributes) = self.used_attribute_sets(names, offset)? else { return Ok(bindings) };
        let (attributes, attribute_bindings) = attributes.atom_bindings();
        let append = self.bind(attribute_bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent: element, child: attributes }));
        Ok(bindings.concat(append))
    }

    fn mode(&mut self, mode: &ast::Mode) -> error::SpannedResult<()> {
        let kind = match &mode.on_no_match {
            None | Some(ast::OnNoMatch::TextOnlyCopy) => NoMatch::TextOnlyCopy,
            Some(ast::OnNoMatch::ShallowCopy) => NoMatch::ShallowCopy,
            Some(ast::OnNoMatch::DeepCopy) => NoMatch::DeepCopy,
            Some(ast::OnNoMatch::ShallowSkip) => NoMatch::ShallowSkip,
            Some(ast::OnNoMatch::DeepSkip) => NoMatch::DeepSkip,
            Some(ast::OnNoMatch::Fail) => NoMatch::Fail,
        };
        if matches!(mode.on_multiple_match, Some(ast::OnMultipleMatch::Fail)) {
            return Err(self.not_implemented("xsl:mode on-multiple-match=\"fail\"", mode.span.start));
        }
        if matches!(mode.typed, Some(ast::Typed::Strict | ast::Typed::Lax)) {
            return Err(self.not_implemented("xsl:mode typed", mode.span.start));
        }
        if mode.use_accumulators.as_ref().is_some_and(|a| !a.is_empty()) {
            return Err(self.not_implemented("xsl:mode use-accumulators", mode.span.start));
        }
        let name = mode.name.clone();
        if let Some(name) = &name {
            self.use_mode(name);
        }
        self.no_match.retain(|(n, _)| *n != name);
        self.no_match.push((name, kind));
        Ok(())
    }

    fn use_mode(&mut self, name: &OwnedName) {
        if !self.modes.contains(name) {
            self.modes.push(name.clone());
        }
    }

    fn built_in_rules(&mut self, mode: Option<OwnedName>, rules: &mut Vec<ir::Rule>) -> error::SpannedResult<()> {
        let kind = self.no_match.iter().find(|(n, _)| *n == mode).map_or(NoMatch::TextOnlyCopy, |(_, k)| *k);
        let text = built_in_text(kind);
        let transform = parse_transform(&text).map_err(|e| parse_error(&text, &e))?;
        let (mode_value, apply_mode) = match &mode {
            Some(name) => (ast::ModeValue::EqName(name.clone()), ir::ApplyTemplatesModeValue::Named(name.clone())),
            None => (ast::ModeValue::Unnamed, ir::ApplyTemplatesModeValue::Unnamed),
        };
        let saved = (self.in_built_in, self.current_mode.take(), self.marking, self.text);
        self.in_built_in = true;
        self.marking = false;
        for (place, declaration) in transform.declarations.into_iter().enumerate() {
            if let ast::Declaration::Template(mut template) = declaration {
                self.built_in_place = place;
                template.mode = vec![mode_value.clone()];
                self.current_mode = Some(apply_mode.clone());
                self.rule(&template, rules)?;
            }
        }
        self.in_built_in = saved.0;
        self.current_mode = saved.1;
        self.marking = saved.2;
        Ok(())
    }

    /// A template rule (a template with `match`).
    fn rule(&mut self, template: &ast::Template, rules: &mut Vec<ir::Rule>) -> error::SpannedResult<()> {
        let Some(pattern) = &template.match_ else { return Ok(()) };
        let mut modes = Vec::new();
        for mode in &template.mode {
            match mode {
                ast::ModeValue::EqName(name) => {
                    self.use_mode(name);
                    modes.push(ir::ModeValue::Named(name.clone()));
                }
                ast::ModeValue::Unnamed => modes.push(ir::ModeValue::Unnamed),
                ast::ModeValue::All => modes.push(ir::ModeValue::All),
            }
        }
        let current = match template.mode.as_slice() {
            [ast::ModeValue::EqName(name)] => Some(ir::ApplyTemplatesModeValue::Named(name.clone())),
            [ast::ModeValue::Unnamed] => Some(ir::ApplyTemplatesModeValue::Unnamed),
            _ => None,
        };
        let saved = std::mem::replace(&mut self.current_mode, current);
        let function_definition = self.template_function(template);
        self.current_mode = saved;
        let function_definition = function_definition?;
        if rooted(&pattern.pattern) {
            return Err(self.not_implemented(
                "a match pattern that starts with a variable or a function (id(), key(), doc(), root(), element-with-id())",
                template.span.start,
            ));
        }
        let mut alternatives: Vec<(Decimal, xee_xpath_ast::Pattern<xpath_ast::ExprS>)> = Vec::new();
        if let Some(priority) = &template.priority {
            alternatives.push((*priority, pattern.pattern.clone()));
        } else {
            for (p, priority) in default_priority(&pattern.pattern) {
                alternatives.push((priority, p.into_owned()));
            }
        }
        let mut compiled = Vec::new();
        for (priority, p) in alternatives {
            compiled.push((priority, transform_pattern(&p, |expr| self.pattern_predicate(expr))?));
        }
        let mut compiled = compiled.into_iter();
        let Some((priority, pattern)) = compiled.next() else { return Ok(()) };
        // (The built-in rules are below every module's.)
        let (precedence, lowest) = if self.in_built_in { (0, 0) } else { self.precedence(self.unit) };
        rules.push(ir::Rule { priority, modes, pattern, function_definition, alternatives: compiled.collect(), precedence, lowest });
        Ok(())
    }

    /// The function of a template's body: the context item, position and size as its arguments, the parameters read first.
    fn template_function(&mut self, template: &ast::Template) -> error::SpannedResult<ir::FunctionDefinition> {
        if let Some(context_item) = &template.context_item {
            if context_item.as_.is_some() || context_item.use_.is_some() {
                return Err(self.not_implemented("xsl:context-item", context_item.span.start));
            }
        }
        let context_names = self.variables.push_context();
        let saved = self.variables.locals();
        let body = self.template_body(template);
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        Ok(ir::FunctionDefinition {
            params: Self::context_params(&context_names),
            return_type: template.as_.clone(),
            body: Box::new(body?.expr()),
        })
    }

    fn template_body(&mut self, template: &ast::Template) -> error::SpannedResult<Bindings> {
        let mut prologue = Vec::new();
        for param in &template.params {
            if template.params.iter().filter(|p| p.name == param.name).count() > 1 {
                return Err(static_error(
                    "XTSE0580",
                    format!("the template (line {}) has two parameters ${}", self.line(template.span.start), display(&param.name)),
                ));
            }
            let value = self.template_param(param)?;
            let value = self.marked(param.span.start, value);
            let name = self.variables.bind_local(&param.name);
            prologue.push((name, value));
        }
        let body = self.sequence_constructor(&template.sequence_constructor)?;
        // XmlCraft patch: when mapping, what the template itself writes (text in its content) is said to be its.
        let body = match (self.mapped, self.in_built_in) {
            (true, true) => {
                let offset = self.built_in_base.saturating_add(self.built_in_place);
                self.marked_at(offset, body)
            }
            (true, false) => self.marked(template.span.start, body),
            _ => body,
        };
        let mut expr = body.expr();
        for (name, value) in prologue.into_iter().rev() {
            expr = sp(ir::Expr::Let(ir::Let { name, var_expr: Box::new(value.expr()), return_expr: Box::new(expr) }));
        }
        Ok(Bindings::new(self.variables.new_binding(expr.value, expr.span)))
    }

    /// The value of a template parameter: the one the call passed, else its default (XTDE0700 when it is required).
    fn template_param(&mut self, param: &ast::Param) -> error::SpannedResult<Bindings> {
        let key = string_atom(&clark(&param.name));
        let (tunnel_atom, tunnel_bindings) = self.boolean(param.tunnel)?.atom_bindings();
        let has = self.call("xmlcraft-xslt-has-param", vec![key.clone(), tunnel_atom.clone()])?;
        let (has_atom, has_bindings) = tunnel_bindings.concat(has).atom_bindings();
        let given = self.call("xmlcraft-xslt-param", vec![key, tunnel_atom])?;
        let default = if param.required {
            let message = format!("the required parameter ${} (line {}) was not given a value", display(&param.name), self.line(param.span.start));
            self.call("xmlcraft-xslt-error", vec![string_atom("XTDE0700"), string_atom(&message)])?
        } else {
            self.variable_value(param.select.as_ref(), &param.sequence_constructor, param.as_.as_ref())?
        };
        let value = self.bind(
            has_bindings,
            ir::Expr::If(ir::If { condition: has_atom, then: Box::new(given.expr()), else_: Box::new(default.expr()) }),
        );
        Ok(match &param.as_ {
            Some(as_) => self.convert(value, as_),
            None => value,
        })
    }

    /// A global parameter: the value the embedder supplied, else its default (XTDE0050 when it is required).
    fn global_param(&mut self, param: &ast::Param) -> error::SpannedResult<Bindings> {
        if param.static_ {
            return Err(self.not_implemented("a static xsl:param", param.span.start));
        }
        let key = string_atom(&clark(&param.name));
        let (has_atom, has_bindings) = self.call("xmlcraft-xslt-has-external", vec![key.clone()])?.atom_bindings();
        let given = self.call("xmlcraft-xslt-external", vec![key])?;
        let default = if param.required {
            let message = format!("the required stylesheet parameter ${} (line {}) was not given a value", display(&param.name), self.line(param.span.start));
            self.call("xmlcraft-xslt-error", vec![string_atom("XTDE0050"), string_atom(&message)])?
        } else {
            self.without_rule(|c| c.variable_value(param.select.as_ref(), &param.sequence_constructor, param.as_.as_ref()))?
        };
        let value = self.bind(
            has_bindings,
            ir::Expr::If(ir::If { condition: has_atom, then: Box::new(given.expr()), else_: Box::new(default.expr()) }),
        );
        let value = match &param.as_ {
            Some(as_) => self.convert(value, as_),
            None => value,
        };
        Ok(self.marked(param.span.start, value))
    }

    /// The value of a variable or parameter given by `select` or by its content (XSLT 3.0 §9.3): without `as`, content makes a
    /// document node and nothing at all is the empty string.
    fn variable_value(
        &mut self,
        select: Option<&ast::Expression>,
        content: &ast::SequenceConstructor,
        as_: Option<&xpath_ast::SequenceType>,
    ) -> error::SpannedResult<Bindings> {
        let value = if let Some(select) = select {
            self.expression(select)?
        } else if content.is_empty() {
            match as_ {
                Some(_) => Bindings::empty(),
                None => self.value(ir::Expr::Atom(string_atom(""))),
            }
        } else {
            let content = self.sequence_constructor(content)?;
            match as_ {
                Some(_) => content,
                None => self.document_of(content),
            }
        };
        Ok(match as_ {
            Some(as_) => self.convert(value, as_),
            None => value,
        })
    }

    // ---- sequence constructors ----

    fn sequence_constructor(&mut self, items: &[ast::SequenceConstructorItem]) -> error::SpannedResult<Bindings> {
        let saved = self.variables.locals();
        // (The last item of a constructor in tail position is in tail position.)
        let (tail, tail_item) = (self.tail, self.tail_item);
        self.tail_item = if tail { items.last().map(std::ptr::from_ref) } else { None };
        self.tail = false;
        let result = self.sequence_constructor_scoped(items);
        (self.tail, self.tail_item) = (tail, tail_item);
        self.variables.restore_locals(saved);
        result
    }

    /// The items, with each `xsl:variable` in scope for the items after it.
    fn sequence_constructor_scoped(&mut self, items: &[ast::SequenceConstructorItem]) -> error::SpannedResult<Bindings> {
        let position = items.iter().position(|item| {
            matches!(item, ast::SequenceConstructorItem::Instruction(ast::SequenceConstructorInstruction::Variable(_)))
        });
        let Some(position) = position else { return self.items(items) };
        let (before, rest) = items.split_at(position);
        let Some((ast::SequenceConstructorItem::Instruction(ast::SequenceConstructorInstruction::Variable(variable)), after)) =
            rest.split_first()
        else {
            return self.items(items);
        };
        let before = if before.is_empty() { None } else { Some(self.items(before)?) };
        if variable.static_ {
            return Err(self.not_implemented("a static xsl:variable", variable.span.start));
        }
        let value = self.variable_value(variable.select.as_ref(), &variable.sequence_constructor, variable.as_.as_ref())?;
        let value = self.marked(variable.span.start, value);
        let name = self.variables.bind_local(&variable.name);
        let after = self.sequence_constructor_scoped(after)?;
        let expr = ir::Expr::Let(ir::Let { name, var_expr: Box::new(value.expr()), return_expr: Box::new(after.expr()) });
        let scoped = Bindings::new(self.variables.new_binding(expr, (0..0).into()));
        Ok(match before {
            Some(before) => self.then(before, scoped),
            None => scoped,
        })
    }

    fn items(&mut self, items: &[ast::SequenceConstructorItem]) -> error::SpannedResult<Bindings> {
        let mut items = items.iter();
        let Some(first) = items.next() else { return Ok(Bindings::empty()) };
        let mut acc = self.sequence_constructor_item(first)?;
        for item in items {
            let next = self.sequence_constructor_item(item)?;
            acc = self.then(acc, next);
        }
        Ok(acc)
    }

    fn sequence_constructor_item(&mut self, item: &ast::SequenceConstructorItem) -> error::SpannedResult<Bindings> {
        match item {
            ast::SequenceConstructorItem::Instruction(instruction) => {
                use ast::SequenceConstructorInstruction as I;
                let passes = matches!(instruction, I::If(_) | I::Choose(_) | I::NextIteration(_) | I::Break(_));
                let tail = std::mem::replace(&mut self.tail, passes && self.tail_item == Some(std::ptr::from_ref(item)));
                let bindings = self.sequence_constructor_instruction(instruction);
                self.tail = tail;
                Ok(self.marked(instruction_offset(instruction), bindings?))
            }
            ast::SequenceConstructorItem::Content(content) => {
                let bindings = self.sequence_constructor_content(content)?;
                match content {
                    ast::Content::Element(element) => Ok(self.marked(element.span.start, bindings)),
                    _ => Ok(bindings),
                }
            }
        }
    }

    /// XmlCraft patch: the bindings of an instruction between its enter and
    /// exit marks (see [`crate::markers`]) when marks are compiled, with the
    /// same value: its value is held in a local before the exit mark and is
    /// the value of the whole. Unchanged without marks (and for an offset of
    /// 0, which no element of a stylesheet has).
    fn marked(&mut self, offset: usize, bindings: Bindings) -> Bindings {
        if !self.marking || offset == 0 {
            return bindings;
        }
        let offset = match self.mapped {
            true => offset.saturating_add(self.bases.get(self.unit).copied().unwrap_or(0)),
            false => offset,
        };
        self.marked_at(offset, bindings)
    }

    /// The marks around `bindings`, at an offset that is unique across the modules.
    fn marked_at(&mut self, offset: usize, bindings: Bindings) -> Bindings {
        let (Some(enter), Some(exit)) = (encode(Mark::Enter, offset), encode(Mark::Exit, offset)) else {
            return bindings;
        };
        let mut mark = |code: usize| {
            let atom = Spanned::new(ir::Atom::Const(ir::Const::EmptySequence), (code..code).into());
            self.variables.new_binding_no_span(ir::Expr::Atom(atom))
        };
        let enter = mark(enter);
        let exit = mark(exit);
        let (value, inner) = bindings.atom_bindings();
        let held = self.variables.new_name();
        let hold = Binding::new(held.clone(), ir::Expr::Atom(value), (0..0).into());
        let result = self.variables.new_binding_no_span(ir::Expr::Atom(Spanned::new(ir::Atom::Variable(held), (0..0).into())));
        Bindings::new(enter).concat(inner).bind(hold).bind(exit).bind(result)
    }

    fn sequence_constructor_instruction(&mut self, instruction: &ast::SequenceConstructorInstruction) -> error::SpannedResult<Bindings> {
        use ast::SequenceConstructorInstruction::*;
        match instruction {
            ApplyTemplates(apply_templates) => self.apply_templates(apply_templates),
            CallTemplate(call_template) => self.call_template(call_template),
            ValueOf(value_of) => self.value_of(value_of),
            If(if_) => self.if_(if_),
            Choose(choose) => self.choose(choose),
            ForEach(for_each) => self.for_each(for_each),
            Copy(copy) => self.copy(copy),
            CopyOf(copy_of) => self.copy_of(copy_of),
            Sequence(sequence) => self.select_or_sequence_constructor(sequence.select.as_ref(), &sequence.sequence_constructor),
            Element(element) => self.element(element),
            Text(text) => self.text(text),
            Attribute(attribute) => self.attribute(attribute),
            Namespace(namespace) => self.namespace(namespace),
            Comment(comment) => self.comment(comment),
            ProcessingInstruction(pi) => self.processing_instruction(pi),
            Message(message) => self.message(message),
            ForEachGroup(for_each_group) => self.for_each_group(for_each_group),
            AnalyzeString(analyze_string) => self.analyze_string(analyze_string),
            Try(try_) => self.try_(try_),
            ResultDocument(result_document) => self.result_document(result_document),
            PerformSort(perform_sort) => self.perform_sort(perform_sort),
            Document(document) => {
                let line = self.line(document.span.start);
                if document.type_.is_some() || matches!(document.validation, Some(ast::Validation::Strict)) {
                    return Err(static_error("XTSE1660", format!("xsl:document (line {line}): there is no schema to validate with")));
                }
                let content = self.sequence_constructor(&document.sequence_constructor)?;
                Ok(self.document_of(content))
            }
            // (What to do if the parent is not implemented: here it is, XSLT 3.0 §24.2.3.)
            Fallback(_) => Ok(self.comma_or_empty(Vec::new())),
            Iterate(iterate) => self.iterate(iterate),
            NextIteration(next_iteration) => self.next_iteration(next_iteration),
            Break(break_) => self.break_(break_),
            Number(number) => self.number(number),
            NextMatch(next_match) => {
                let with_params: Vec<&ast::WithParam> = next_match
                    .content
                    .iter()
                    .filter_map(|c| match c {
                        ast::NextMatchContent::WithParam(w) => Some(w),
                        ast::NextMatchContent::Fallback(_) => None,
                    })
                    .collect();
                self.apply_next(&with_params, false)
            }
            ApplyImports(apply_imports) => {
                let with_params: Vec<&ast::WithParam> = apply_imports.with_params.iter().collect();
                self.apply_next(&with_params, true)
            }
            // (Handled by `sequence_constructor_scoped`; never here.)
            Variable(variable) => Err(self.not_implemented("xsl:variable here", variable.span.start)),
            _ => Err(self.element_not_implemented(instruction_offset(instruction))),
        }
    }

    fn sequence_constructor_content(&mut self, content: &ast::Content) -> error::SpannedResult<Bindings> {
        match content {
            ast::Content::Element(element_node) => self.literal_result_element(element_node),
            ast::Content::Text(text) => Ok(self.value(ir::Expr::XmlText(ir::XmlText { value: string_atom(text) }))),
            ast::Content::Value(expression) => {
                let (atom, bindings) = self.expression(expression)?.atom_bindings();
                let (text_atom, bindings) = self.simple_content(bindings, atom, string_atom(" "))?.atom_bindings();
                Ok(self.bind(bindings, ir::Expr::XmlText(ir::XmlText { value: text_atom })))
            }
        }
    }

    /// `fn:simple-content` of a value (XSLT 3.0 §5.7.2).
    fn simple_content(&mut self, bindings: Bindings, value: ir::AtomS, separator: ir::AtomS) -> error::SpannedResult<Bindings> {
        let call = self.call("simple-content", vec![value, separator])?;
        Ok(bindings.concat(call))
    }

    /// In backwards-compatible mode, the first item of a value (XSLT 1.0 took the first node of a node-set as its string).
    fn first_if_compat(&mut self, value: Bindings) -> error::SpannedResult<Bindings> {
        if !self.compat {
            return Ok(value);
        }
        let (atom, bindings) = value.atom_bindings();
        let head = self.call("head", vec![atom])?;
        Ok(bindings.concat(head))
    }

    fn literal_result_element(&mut self, element_node: &ast::ElementNode) -> error::SpannedResult<Bindings> {
        let (name_atom, bindings) = self.static_name(&element_node.name).atom_bindings();
        let (element_atom, mut bindings) = self.bind(bindings, ir::Expr::XmlElement(ir::XmlElement { name: name_atom })).atom_bindings();
        // The namespaces of the element (XSLT 3.0 §11.1.3), and those its name and attributes need.
        let mut namespaces = element_node.namespaces.clone();
        let mut needed = vec![(element_node.name.prefix().to_string(), element_node.name.namespace().to_string())];
        for (name, _) in &element_node.attributes {
            if !name.namespace().is_empty() && !name.prefix().is_empty() {
                needed.push((name.prefix().to_string(), name.namespace().to_string()));
            }
        }
        for (prefix, uri) in needed {
            if !uri.is_empty() && !namespaces.iter().any(|(p, _)| *p == prefix) {
                namespaces.push((prefix, uri));
            }
        }
        for (prefix, uri) in &namespaces {
            let namespace = self.value(ir::Expr::XmlNamespace(ir::XmlNamespace { prefix: string_atom(prefix), namespace: string_atom(uri) }));
            let (namespace, namespace_bindings) = namespace.atom_bindings();
            let append = self.bind(namespace_bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent: element_atom.clone(), child: namespace }));
            bindings = bindings.concat(append);
        }
        bindings = self.with_attribute_sets(bindings, element_atom.clone(), &element_node.use_attribute_sets, element_node.span.start)?;
        for (name, value) in &element_node.attributes {
            let (value_atom, value_bindings) = self.attribute_value_template(value)?.atom_bindings();
            let (attribute_name_atom, attribute_bindings) = self.static_name(name).atom_bindings();
            let value_bindings = value_bindings.concat(attribute_bindings);
            let attribute_expr = ir::Expr::XmlAttribute(ir::XmlAttribute { name: attribute_name_atom, value: value_atom });
            let (attribute_atom, attribute_bindings) = self.bind(value_bindings, attribute_expr).atom_bindings();
            let append = self.bind(attribute_bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent: element_atom.clone(), child: attribute_atom }));
            bindings = bindings.concat(append);
        }
        let content = self.append_content(element_atom, &element_node.sequence_constructor)?;
        Ok(bindings.concat(content))
    }

    fn append_content(&mut self, parent: ir::AtomS, sequence_constructor: &ast::SequenceConstructor) -> error::SpannedResult<Bindings> {
        if sequence_constructor.is_empty() {
            return Ok(self.value(ir::Expr::Atom(parent)));
        }
        let (atom, bindings) = self.sequence_constructor(sequence_constructor)?.atom_bindings();
        Ok(self.bind(bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent, child: atom })))
    }

    fn static_name(&mut self, name: &Name) -> Bindings {
        self.value(ir::Expr::XmlName(ir::XmlName {
            local_name: string_atom(name.local_name()),
            namespace: string_atom(name.namespace()),
        }))
    }

    // ---- instructions ----

    /// The parameters of a call (`xsl:with-param`), as two arrays `[name, value, …]`: the non-tunnel and the tunnel ones.
    fn with_params(&mut self, with_params: &[&ast::WithParam]) -> error::SpannedResult<(ir::AtomS, ir::AtomS, Bindings)> {
        let mut bindings = Bindings::empty();
        let mut normal = Vec::new();
        let mut tunnel = Vec::new();
        for (i, with_param) in with_params.iter().enumerate() {
            if with_params.iter().take(i).any(|w| w.name == with_param.name && w.tunnel == with_param.tunnel) {
                return Err(static_error(
                    "XTSE0670",
                    format!("the parameter ${} (line {}) is passed twice", display(&with_param.name), self.line(with_param.span.start)),
                ));
            }
            let value = self.variable_value(with_param.select.as_ref(), &with_param.sequence_constructor, with_param.as_.as_ref())?;
            let (atom, value) = value.atom_bindings();
            bindings = bindings.concat(value);
            let target = if with_param.tunnel { &mut tunnel } else { &mut normal };
            target.push(string_atom(&clark(&with_param.name)));
            target.push(atom);
        }
        let (normal, b) = self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(normal))).atom_bindings();
        bindings = bindings.concat(b);
        let (tunnel, b) = self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(tunnel))).atom_bindings();
        bindings = bindings.concat(b);
        Ok((normal, tunnel, bindings))
    }

    /// `call` run with the parameters pushed before and taken off after.
    fn with_pushed(&mut self, normal: ir::AtomS, tunnel: ir::AtomS, bindings: Bindings, call: Bindings) -> error::SpannedResult<Bindings> {
        let push = self.call("xmlcraft-xslt-push", vec![normal, tunnel])?;
        let (result, call) = call.atom_bindings();
        let pop = self.call("xmlcraft-xslt-pop", Vec::new())?;
        let value = self.value(ir::Expr::Atom(result));
        let done = self.after(pop, value);
        Ok(bindings.concat(push).concat(call).concat(done))
    }

    fn apply_templates(&mut self, apply_templates: &ast::ApplyTemplates) -> error::SpannedResult<Bindings> {
        let (select_atom, bindings) = self.expression(&apply_templates.select)?.atom_bindings();
        let sorts: Vec<&ast::Sort> = apply_templates
            .content
            .iter()
            .filter_map(|c| match c {
                ast::ApplyTemplatesContent::Sort(s) => Some(s),
                _ => None,
            })
            .collect();
        let with_params: Vec<&ast::WithParam> = apply_templates
            .content
            .iter()
            .filter_map(|c| match c {
                ast::ApplyTemplatesContent::WithParam(w) => Some(w),
                _ => None,
            })
            .collect();
        let (select_atom, bindings) = if sorts.is_empty() {
            (select_atom, bindings)
        } else {
            let sorted = self.sorted(select_atom, &sorts, false)?;
            bindings.concat(sorted).atom_bindings()
        };
        let mode = match &apply_templates.mode {
            ast::ApplyTemplatesModeValue::EqName(name) => {
                self.use_mode(name);
                ir::ApplyTemplatesModeValue::Named(name.clone())
            }
            ast::ApplyTemplatesModeValue::Unnamed => ir::ApplyTemplatesModeValue::Unnamed,
            ast::ApplyTemplatesModeValue::Current => match &self.current_mode {
                Some(mode) => mode.clone(),
                None => {
                    return Err(self.not_implemented(
                        "xsl:apply-templates mode=\"#current\" outside a template rule of one mode",
                        apply_templates.span.start,
                    ))
                }
            },
        };
        let apply = self.value(ir::Expr::ApplyTemplates(ir::ApplyTemplates { mode, select: select_atom }));
        // The parameters: a built-in rule passes on those it was given (XSLT 2.0 and later); otherwise the call has only those it
        // names, and the tunnel parameters in effect.
        let passes_on = self.in_built_in && !self.compat;
        if passes_on || (with_params.is_empty() && !self.template_params) {
            return Ok(bindings.concat(apply));
        }
        let (normal, tunnel, param_bindings) = self.with_params(&with_params)?;
        self.with_pushed(normal, tunnel, bindings.concat(param_bindings), apply)
    }

    fn call_template(&mut self, call_template: &ast::CallTemplate) -> error::SpannedResult<Bindings> {
        let line = self.line(call_template.span.start);
        let Some(named) = self.named.get(&call_template.name) else {
            return Err(static_error("XTSE0650", format!("no template is named {} (xsl:call-template, line {line})", display(&call_template.name))));
        };
        let index = named.index;
        let declared = named.params.clone();
        for with_param in &call_template.with_params {
            if !with_param.tunnel && !self.compat && !declared.iter().any(|(n, t, _)| *n == with_param.name && !*t) {
                return Err(static_error(
                    "XTSE0680",
                    format!(
                        "the template {} has no parameter ${} (xsl:call-template, line {line})",
                        display(&call_template.name),
                        display(&with_param.name)
                    ),
                ));
            }
        }
        for (name, tunnel, required) in &declared {
            if *required && !*tunnel && !call_template.with_params.iter().any(|w| w.name == *name && !w.tunnel) {
                return Err(static_error(
                    "XTSE0690",
                    format!("the required parameter ${} of {} is not given (xsl:call-template, line {line})", display(name), display(&call_template.name)),
                ));
            }
        }
        let with_params: Vec<&ast::WithParam> = call_template.with_params.iter().collect();
        let (normal, tunnel, bindings) = self.with_params(&with_params)?;
        // The template, called with the context item, position and size of the call (an absent focus stays absent).
        let (function, call) = self.call("xmlcraft-xslt-template", vec![integer_atom(index)])?.atom_bindings();
        let args = self.context_args();
        let call = self.bind(call, ir::Expr::FunctionCall(ir::FunctionCall { atom: function, args }));
        self.with_pushed(normal, tunnel, bindings, call)
    }

    /// The items of `select` in the order of the sort keys (XSLT 3.0 §13): each item with its keys, computed with the item as the
    /// context item (and its position in `select`), given to the engine's sort. For `grouping` the items are the first of each group:
    /// the keys are computed with that group as the current one, and the result is the numbers of the groups in order.
    fn sorted(&mut self, select: ir::AtomS, sorts: &[&ast::Sort], grouping: bool) -> error::SpannedResult<Bindings> {
        let context_names = self.variables.push_context();
        let saved = self.variables.locals();
        let mut row = Bindings::empty();
        let sorted_item = if grouping { context_names.position.clone() } else { context_names.item.clone() };
        let mut atoms = vec![sp(ir::Atom::Variable(sorted_item))];
        let mut failure = None;
        if grouping {
            row = self.call("xmlcraft-xslt-group-enter", vec![sp(ir::Atom::Variable(context_names.position.clone()))])?;
        }
        for sort in sorts {
            let key = match (&sort.select, sort.sequence_constructor.is_empty()) {
                (Some(select), _) => self.expression(select),
                (None, false) => self.without_rule(|c| c.sequence_constructor(&sort.sequence_constructor)),
                (None, true) => self.variables.context_item((0..0).into()),
            };
            match key {
                Ok(key) => {
                    let (atom, key) = key.atom_bindings();
                    row = row.concat(key);
                    atoms.push(atom);
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        if let Some(e) = failure {
            return Err(e);
        }
        let row = self.bind(row, ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(atoms)));
        let rows = self.value(ir::Expr::Map(ir::Map { context_names, var_atom: select, return_expr: Box::new(row.expr()) }));
        let (rows, mut bindings) = rows.atom_bindings();
        let mut specs = Vec::new();
        for sort in sorts {
            for template in [
                sort.order.as_ref().map(|t| &t.template),
                sort.data_type.as_ref().map(|t| &t.template),
                sort.case_order.as_ref().map(|t| &t.template),
                sort.collation.as_ref().map(|t| &t.template),
            ] {
                let (atom, b) = match template {
                    Some(items) => self.value_template_items(items)?.atom_bindings(),
                    None => (string_atom(""), Bindings::empty()),
                };
                bindings = bindings.concat(b);
                specs.push(atom);
            }
            if let Some(ast::ValueTemplate { template, .. }) = &sort.data_type {
                if let [ast::ValueTemplateItem::String { text, span }] = template.as_slice() {
                    if !matches!(text.trim(), "text" | "number") {
                        return Err(self.not_implemented(&format!("xsl:sort data-type=\"{text}\""), span.start));
                    }
                }
            }
        }
        let (specs, b) = self.comma(specs).atom_bindings();
        bindings = bindings.concat(b);
        let (compat, b) = self.boolean(self.compat)?.atom_bindings();
        bindings = bindings.concat(b);
        let sort = self.call("xmlcraft-xslt-sort", vec![rows, specs, compat])?;
        Ok(bindings.concat(sort))
    }

    fn select_or_sequence_constructor(
        &mut self,
        select: Option<&ast::Expression>,
        content: &ast::SequenceConstructor,
    ) -> error::SpannedResult<Bindings> {
        match select {
            Some(select) => self.expression(select),
            None => self.sequence_constructor(content),
        }
    }

    /// Simple content (XSLT 3.0 §5.7.2) of `select` or the content, with the separator (a space when none is given; in
    /// backwards-compatible mode only the first item of `select`).
    fn simple_content_of(
        &mut self,
        select: Option<&ast::Expression>,
        content: &ast::SequenceConstructor,
        separator: Option<&ast::ValueTemplate<String>>,
        spaced: bool,
    ) -> error::SpannedResult<Bindings> {
        let value = self.select_or_sequence_constructor(select, content)?;
        let value = if select.is_some() { self.first_if_compat(value)? } else { value };
        let (select_atom, bindings) = value.atom_bindings();
        let (separator_atom, separator_bindings) = match separator {
            Some(separator) => self.attribute_value_template(separator)?.atom_bindings(),
            // (Content without `select` is joined with no separator for xsl:value-of and xsl:attribute, XSLT 3.0 §5.7.2;
            // xsl:comment, xsl:processing-instruction and xsl:namespace always join with a space.)
            None if select.is_none() && !spaced => (string_atom(""), Bindings::empty()),
            None => (string_atom(" "), Bindings::empty()),
        };
        let bindings = bindings.concat(separator_bindings);
        self.simple_content(bindings, select_atom, separator_atom)
    }

    fn value_of(&mut self, value_of: &ast::ValueOf) -> error::SpannedResult<Bindings> {
        let (text_atom, bindings) =
            self.simple_content_of(value_of.select.as_ref(), &value_of.sequence_constructor, value_of.separator.as_ref(), false)?.atom_bindings();
        Ok(self.bind(bindings, ir::Expr::XmlText(ir::XmlText { value: text_atom })))
    }

    fn attribute_value_template<V: Clone + PartialEq + Eq>(&mut self, value_template: &ast::ValueTemplate<V>) -> error::SpannedResult<Bindings> {
        self.value_template_items(&value_template.template)
    }

    fn value_template_items(&mut self, items: &[ast::ValueTemplateItem]) -> error::SpannedResult<Bindings> {
        let mut parts = Vec::new();
        for item in items {
            let bindings = match item {
                ast::ValueTemplateItem::String { text, span: _ } => self.value(ir::Expr::Atom(string_atom(text))),
                ast::ValueTemplateItem::Curly { c } => self.value(ir::Expr::Atom(string_atom(&c.to_string()))),
                ast::ValueTemplateItem::Value { xpath, span: _ } => {
                    let value = self.xpath_rewritten(xpath)?;
                    let value = self.first_if_compat(value)?;
                    let (atom, bindings) = value.atom_bindings();
                    self.simple_content(bindings, atom, string_atom(" "))?
                }
            };
            parts.push(bindings);
        }
        if parts.len() <= 1 {
            return Ok(parts.pop().unwrap_or_else(|| self.value(ir::Expr::Atom(string_atom("")))));
        }
        // Several parts: their strings joined.
        let mut combined = Bindings::empty();
        let mut atoms = Vec::new();
        for part in parts {
            let (atom, part) = part.atom_bindings();
            combined = combined.concat(part);
            atoms.push(atom);
        }
        let (sequence, b) = self.comma(atoms).atom_bindings();
        combined = combined.concat(b);
        let join = self.call("string-join", vec![sequence, string_atom("")])?;
        Ok(combined.concat(join))
    }

    fn if_(&mut self, if_: &ast::If) -> error::SpannedResult<Bindings> {
        let (condition, bindings) = self.expression(&if_.test)?.atom_bindings();
        let then = self.sequence_constructor(&if_.sequence_constructor)?;
        Ok(self.bind(
            bindings,
            ir::Expr::If(ir::If { condition, then: Box::new(then.expr()), else_: Box::new(Bindings::empty().expr()) }),
        ))
    }

    fn choose(&mut self, choose: &ast::Choose) -> error::SpannedResult<Bindings> {
        self.choose_when_otherwise(&choose.when, choose.otherwise.as_ref(), choose.span.start)
    }

    fn choose_when_otherwise(&mut self, when: &[ast::When], otherwise: Option<&ast::Otherwise>, offset: usize) -> error::SpannedResult<Bindings> {
        // XmlCraft patch: a choose without a when is an error, not a panic.
        let Some((first, rest)) = when.split_first() else {
            return Err(static_error("XTSE0010", format!("xsl:choose (line {}) has no xsl:when", self.line(offset))));
        };
        let (condition, bindings) = self.expression(&first.test)?.atom_bindings();
        let else_expr = if !rest.is_empty() {
            self.choose_when_otherwise(rest, otherwise, offset)?.expr()
        } else if let Some(otherwise) = otherwise {
            let bindings = self.sequence_constructor(&otherwise.sequence_constructor)?;
            self.marked(otherwise.span.start, bindings).expr()
        } else {
            Bindings::empty().expr()
        };
        let then = self.sequence_constructor(&first.sequence_constructor)?;
        let then = self.marked(first.span.start, then);
        Ok(self.bind(bindings, ir::Expr::If(ir::If { condition, then: Box::new(then.expr()), else_: Box::new(else_expr) })))
    }

    /// `xsl:for-each-group` (XSLT 3.0 §14): the groups are made by the run-time, and the body runs with the first item of each as
    /// the context item.
    fn for_each_group(&mut self, instruction: &ast::ForEachGroup) -> error::SpannedResult<Bindings> {
        let offset = instruction.span.start;
        let ways = [
            instruction.group_by.is_some(),
            instruction.group_adjacent.is_some(),
            instruction.group_starting_with.is_some(),
            instruction.group_ending_with.is_some(),
        ];
        if ways.iter().filter(|w| **w).count() != 1 {
            return Err(static_error(
                "XTSE1080",
                format!(
                    "xsl:for-each-group (line {}) needs one of group-by, group-adjacent, group-starting-with and group-ending-with",
                    self.line(offset)
                ),
            ));
        }
        if let Some(collation) = &instruction.collation {
            let codepoint = matches!(collation.template.as_slice(), [ast::ValueTemplateItem::String { text, .. }] if text == CODEPOINT_COLLATION);
            if !codepoint {
                return Err(self.not_implemented("xsl:for-each-group collation", offset));
            }
        }
        let (select, mut bindings) = self.expression(&instruction.select)?.atom_bindings();
        let firsts = match (&instruction.group_by, &instruction.group_adjacent) {
            (Some(key), _) | (None, Some(key)) => {
                let context_names = self.variables.push_context();
                let saved = self.variables.locals();
                let value = self.expression(key);
                self.variables.restore_locals(saved);
                self.variables.pop_context();
                let (value, value_bindings) = value?.atom_bindings();
                let item = sp(ir::Atom::Variable(context_names.item.clone()));
                let row = self.bind(value_bindings, ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(vec![item, value])));
                let rows = self.value(ir::Expr::Map(ir::Map { context_names, var_atom: select, return_expr: Box::new(row.expr()) }));
                let (rows, rows_bindings) = rows.atom_bindings();
                bindings = bindings.concat(rows_bindings);
                let (composite, b) = self.boolean(instruction.composite)?.atom_bindings();
                bindings = bindings.concat(b);
                let by = instruction.group_by.is_some();
                self.call(if by { "xmlcraft-xslt-group-by" } else { "xmlcraft-xslt-group-adjacent" }, vec![rows, composite])?
            }
            (None, None) => {
                let ending = instruction.group_ending_with.is_some();
                let Some(pattern) = instruction.group_starting_with.as_ref().or(instruction.group_ending_with.as_ref()) else {
                    return Err(static_error("XTSE1080", "xsl:for-each-group has no way to group".to_string()));
                };
                let pattern = self.pattern(pattern, offset)?;
                let (ending, b) = self.boolean(ending)?.atom_bindings();
                bindings = bindings.concat(b);
                self.call("xmlcraft-xslt-group-pattern", vec![select, integer_atom(pattern), ending])?
            }
        };
        let (mut firsts, b) = firsts.atom_bindings();
        bindings = bindings.concat(b);
        if !instruction.sort.is_empty() {
            let sorts: Vec<&ast::Sort> = instruction.sort.iter().collect();
            let (order, b) = self.sorted(firsts, &sorts, true)?.atom_bindings();
            bindings = bindings.concat(b);
            let (ordered, b) = self.call("xmlcraft-xslt-group-order", vec![order])?.atom_bindings();
            bindings = bindings.concat(b);
            firsts = ordered;
        }
        let context_names = self.variables.push_context();
        let body = self.without_rule(|c| c.sequence_constructor(&instruction.sequence_constructor));
        self.variables.pop_context();
        let body = body?;
        let enter = self.call("xmlcraft-xslt-group-enter", vec![sp(ir::Atom::Variable(context_names.position.clone()))])?;
        let body = self.then(enter, body);
        let (result, b) =
            self.value(ir::Expr::Map(ir::Map { context_names, var_atom: firsts, return_expr: Box::new(body.expr()) })).atom_bindings();
        bindings = bindings.concat(b);
        let end = self.call("xmlcraft-xslt-group-end", Vec::new())?;
        let value = self.value(ir::Expr::Atom(result));
        let done = self.after(end, value);
        Ok(bindings.concat(done))
    }

    /// `xsl:number` (XSLT 3.0 §12): the numbers of `value`, or counted from the place of a node, written as `format` asks.
    fn number(&mut self, number: &ast::Number) -> error::SpannedResult<Bindings> {
        let offset = number.span.start;
        let (numbers, mut bindings) = match &number.value {
            Some(value) => {
                if number.select.is_some() || number.count.is_some() || number.from.is_some() || number.level.is_some() {
                    return Err(static_error(
                        "XTSE0975",
                        format!("xsl:number (line {}) has value and also select, level, count or from", self.line(offset)),
                    ));
                }
                let (value, bindings) = self.expression(value)?.atom_bindings();
                let (compat, b) = self.boolean(self.compat)?.atom_bindings();
                let bindings = bindings.concat(b);
                let call = self.call("xmlcraft-xslt-number-values", vec![value, compat])?;
                bindings.concat(call).atom_bindings()
            }
            None => {
                let (node, bindings) = match &number.select {
                    Some(select) => self.expression(select)?.atom_bindings(),
                    None => self.variables.context_item((0..0).into())?.atom_bindings(),
                };
                let level = match number.level {
                    Some(ast::NumberLevel::Multiple) => "multiple",
                    Some(ast::NumberLevel::Any) => "any",
                    Some(ast::NumberLevel::Single) | None => "single",
                };
                let mut patterns = [None, None];
                for (slot, pattern) in patterns.iter_mut().zip([&number.count, &number.from]) {
                    if let Some(pattern) = pattern {
                        *slot = Some(self.pattern(pattern, offset)?);
                    }
                }
                let [count, from] = patterns.map(|p| match p {
                    Some(k) => integer_atom(k),
                    None => sp(ir::Atom::Const(ir::Const::Integer(IBig::from(-1)))),
                });
                let call = self.call("xmlcraft-xslt-number-of", vec![node, string_atom(level), count, from])?;
                bindings.concat(call).atom_bindings()
            }
        };
        let mut args = vec![numbers];
        let templates = [
            (number.format.as_ref().map(|t| &t.template), "1"),
            (number.grouping_separator.as_ref().map(|t| &t.template), ""),
            (number.grouping_size.as_ref().map(|t| &t.template), ""),
            (number.ordinal.as_ref().map(|t| &t.template), ""),
            (number.start_at.as_ref().map(|t| &t.template), ""),
        ];
        for (template, default) in templates {
            let (atom, b) = match template {
                Some(items) => self.value_template_items(items)?.atom_bindings(),
                None => (string_atom(default), Bindings::empty()),
            };
            bindings = bindings.concat(b);
            args.push(atom);
        }
        let (text, b) = self.call("xmlcraft-xslt-number-format", args)?.atom_bindings();
        bindings = bindings.concat(b);
        Ok(self.bind(bindings, ir::Expr::XmlText(ir::XmlText { value: text })))
    }

    fn for_each(&mut self, for_each: &ast::ForEach) -> error::SpannedResult<Bindings> {
        let (var_atom, bindings) = self.expression(&for_each.select)?.atom_bindings();
        let (var_atom, bindings) = if for_each.sort.is_empty() {
            (var_atom, bindings)
        } else {
            let sorts: Vec<&ast::Sort> = for_each.sort.iter().collect();
            let sorted = self.sorted(var_atom, &sorts, false)?;
            bindings.concat(sorted).atom_bindings()
        };
        let context_names = self.variables.push_context();
        let return_bindings = self.without_rule(|c| c.sequence_constructor(&for_each.sequence_constructor));
        self.variables.pop_context();
        let return_bindings = return_bindings?;
        Ok(self.bind(bindings, ir::Expr::Map(ir::Map { context_names, var_atom, return_expr: Box::new(return_bindings.expr()) })))
    }

    /// `xsl:perform-sort` (XSLT 3.0 §13.2).
    fn perform_sort(&mut self, instruction: &ast::PerformSort) -> error::SpannedResult<Bindings> {
        let value = match &instruction.select {
            Some(select) if instruction.sequence_constructor.is_empty() => self.expression(select)?,
            Some(_) => {
                let line = self.line(instruction.span.start);
                return Err(static_error("XTSE1040", format!("xsl:perform-sort (line {line}) has both select and content")));
            }
            None => self.sequence_constructor(&instruction.sequence_constructor)?,
        };
        let (value, bindings) = value.atom_bindings();
        let sorts: Vec<&ast::Sort> = instruction.sorts.iter().collect();
        let sorted = self.sorted(value, &sorts, false)?;
        Ok(bindings.concat(sorted))
    }

    /// `xsl:result-document` (XSLT 3.0 §25.1): the content and what is asked of its serialization go to the embedder.
    fn result_document(&mut self, instruction: &ast::ResultDocument) -> error::SpannedResult<Bindings> {
        let line = self.line(instruction.span.start);
        let strict = matches!(instruction.validation, Some(ast::Validation::Strict));
        if instruction.type_.is_some() || strict || instruction.parameter_document.is_some() {
            return Err(static_error(
                "XTSE0010",
                format!("xsl:result-document (line {line}): type, validation=\"strict\" and parameter-document are not implemented"),
            ));
        }
        let content = self.sequence_constructor(&instruction.sequence_constructor)?;
        let (content, mut bindings) = content.atom_bindings();
        let (href, b) = self.optional_template(instruction.href.as_ref())?.atom_bindings();
        bindings = bindings.concat(b);
        let (format, b) = self.optional_template(instruction.format.as_ref())?.atom_bindings();
        bindings = bindings.concat(b);
        macro_rules! parameters {
            ($($name:literal => $field:ident),*) => {{
                let mut out = Vec::new();
                $(if let Some(template) = &instruction.$field {
                    out.push(string_atom($name));
                    let (value, b) = self.attribute_value_template(template)?.atom_bindings();
                    bindings = bindings.clone().concat(b);
                    out.push(value);
                })*
                out
            }};
        }
        let mut params = parameters!(
            "method" => method, "build-tree" => build_tree, "byte-order-mark" => bye_order_mark,
            "cdata-section-elements" => cdata_section_elements, "doctype-public" => doctype_public,
            "doctype-system" => doctype_system, "encoding" => encoding, "escape-uri-attributes" => escape_uri_attributes,
            "html-version" => html_version, "include-content-type" => include_content_type, "indent" => indent,
            "item-separator" => item_separator, "media-type" => media_type, "normalization-form" => normalization_form,
            "omit-xml-declaration" => omit_xml_declaration, "standalone" => standalone,
            "undeclare-prefixes" => undeclare_prefixes, "version" => version
        );
        if let Some(maps) = &instruction.use_character_maps {
            let names: Vec<String> = maps.iter().map(|m| format!("Q{{{}}}{}", m.namespace(), m.local_name())).collect();
            params.push(string_atom("use-character-maps"));
            params.push(string_atom(&names.join(" ")));
        }
        let (params, b) = self.comma_or_empty(params).atom_bindings();
        bindings = bindings.concat(b);
        let namespaces = instruction.namespaces.iter().flat_map(|(p, ns)| [string_atom(p), string_atom(ns)]).collect();
        let (namespaces, b) = self.comma_or_empty(namespaces).atom_bindings();
        bindings = bindings.concat(b);
        let call = self.call("xmlcraft-xslt-result-document", vec![content, href, format, params, namespaces])?;
        Ok(bindings.concat(call))
    }

    /// The value of an attribute value template, or the empty string.
    fn optional_template<T: Clone + PartialEq + Eq>(&mut self, template: Option<&ast::ValueTemplate<T>>) -> error::SpannedResult<Bindings> {
        match template {
            Some(template) => self.attribute_value_template(template),
            None => Ok(self.value(ir::Expr::Atom(string_atom("")))),
        }
    }

    /// `xsl:try` (XSLT 3.0 §8.3): the content is a function of no arguments that shares the context; a second function gets the
    /// error and runs the first `xsl:catch` that names its code, raising it again when none does.
    fn try_(&mut self, instruction: &ast::Try) -> error::SpannedResult<Bindings> {
        let line = self.line(instruction.span.start);
        if instruction.select.is_some() && !instruction.sequence_constructor.is_empty() {
            return Err(static_error("XTSE3140", format!("xsl:try (line {line}) has both select and content before xsl:catch")));
        }
        let body = match &instruction.select {
            Some(select) => self.expression(select)?,
            None => self.sequence_constructor(&instruction.sequence_constructor)?,
        };
        let body = ir::FunctionDefinition { params: Vec::new(), return_type: None, body: Box::new(body.expr()) };

        let saved = self.variables.locals();
        let code = self.variables.bind_local(&error_variable("code"));
        let description = self.variables.bind_local(&error_variable("description"));
        let value = self.variables.bind_local(&error_variable("value"));
        let params = vec![
            ir::Param { name: code.clone(), type_: None },
            ir::Param { name: description.clone(), type_: None },
            ir::Param { name: value, type_: None },
        ];
        // (The engine keeps no place for an error: these are empty.)
        let mut empty = Vec::new();
        for name in ["module", "line-number", "column-number", "additional"] {
            empty.push((self.variables.bind_local(&error_variable(name)), self.comma_or_empty(Vec::new())));
        }
        let code = sp(ir::Atom::Variable(code));
        let description = sp(ir::Atom::Variable(description));
        let catches: Vec<&ast::Catch> = std::iter::once(&instruction.catch)
            .chain(instruction.catches.iter().filter_map(|c| match c {
                ast::TryCatchOrFallback::Catch(c) => Some(c),
                ast::TryCatchOrFallback::Fallback(_) => None,
            }))
            .collect();
        let handler = self.catches(&catches, code, description);
        self.variables.restore_locals(saved);
        let mut handler = handler?;
        for (name, nothing) in empty.into_iter().rev() {
            let expr = ir::Expr::Let(ir::Let { name, var_expr: Box::new(nothing.expr()), return_expr: Box::new(handler.expr()) });
            handler = Bindings::new(self.variables.new_binding(expr, (0..0).into()));
        }
        let handler = ir::FunctionDefinition { params, return_type: None, body: Box::new(handler.expr()) };

        let (body, mut bindings) = self.value(ir::Expr::FunctionDefinition(body)).atom_bindings();
        let (handler, b) = self.value(ir::Expr::FunctionDefinition(handler)).atom_bindings();
        bindings = bindings.concat(b);
        let call = self.call("xmlcraft-try", vec![body, handler])?;
        Ok(bindings.concat(call))
    }

    /// The `xsl:catch` clauses as a chain of choices, the last raising the error again.
    fn catches(&mut self, catches: &[&ast::Catch], code: ir::AtomS, description: ir::AtomS) -> error::SpannedResult<Bindings> {
        let Some((catch, rest)) = catches.split_first() else {
            return self.call("error", vec![code, description]);
        };
        let line = self.line(catch.span.start);
        if catch.select.is_some() && !catch.sequence_constructor.is_empty() {
            return Err(static_error("XTSE3150", format!("xsl:catch (line {line}) has both select and content")));
        }
        let taken = match &catch.select {
            Some(select) => self.expression(select)?,
            None => self.sequence_constructor(&catch.sequence_constructor)?,
        };
        let Some(errors) = &catch.errors else { return Ok(taken) };
        let mut names = Vec::new();
        for token in errors {
            let name = error_name(token, &catch.namespaces)
                .ok_or_else(|| static_error("XTSE0280", format!("xsl:catch (line {line}): '{token}' does not name an error")))?;
            names.push(string_atom(&name));
        }
        let (names, b) = self.comma(names).atom_bindings();
        let (matches, b2) = self.call("xmlcraft-xslt-error-matches", vec![code.clone(), names])?.atom_bindings();
        let bindings = b.concat(b2);
        let other = self.catches(rest, code, description)?;
        let choice = ir::Expr::If(ir::If { condition: matches, then: Box::new(taken.expr()), else_: Box::new(other.expr()) });
        Ok(self.bind(bindings, choice))
    }

    /// `xsl:iterate` (XSLT 3.0 §7): the parameters' first values, then the loop.
    fn iterate(&mut self, instruction: &ast::Iterate) -> error::SpannedResult<Bindings> {
        let (items, bindings) = self.expression(&instruction.select)?.atom_bindings();
        let saved = self.variables.locals();
        let rest = self.iterate_params(instruction, 0, items, Vec::new());
        self.variables.restore_locals(saved);
        Ok(bindings.concat(rest?))
    }

    /// The first value of parameter `k`, with those before it in scope, and on to the loop.
    fn iterate_params(
        &mut self,
        instruction: &ast::Iterate,
        k: usize,
        items: ir::AtomS,
        mut first: Vec<ir::AtomS>,
    ) -> error::SpannedResult<Bindings> {
        let Some(param) = instruction.params.get(k) else { return self.iterate_loop(instruction, items, first) };
        if instruction.params.iter().take(k).any(|p| p.name == param.name) {
            let message = format!("xsl:iterate (line {}) has two parameters ${}", self.line(instruction.span.start), display(&param.name));
            return Err(static_error("XTSE0580", message));
        }
        let value = self.variable_value(param.select.as_ref(), &param.sequence_constructor, param.as_.as_ref())?;
        let name = self.variables.bind_local(&param.name);
        first.push(sp(ir::Atom::Variable(name.clone())));
        let rest = self.iterate_params(instruction, k.saturating_add(1), items, first)?;
        let expr = ir::Expr::Let(ir::Let { name, var_expr: Box::new(value.expr()), return_expr: Box::new(rest.expr()) });
        Ok(Bindings::new(self.variables.new_binding(expr, (0..0).into())))
    }

    /// The content and `xsl:on-completion` as functions, for the run-time to call.
    fn iterate_loop(&mut self, instruction: &ast::Iterate, items: ir::AtomS, first: Vec<ir::AtomS>) -> error::SpannedResult<Bindings> {
        let context_names = self.variables.push_context();
        let saved = self.variables.locals();
        let mut params = Self::context_params(&context_names);
        for param in &instruction.params {
            params.push(ir::Param { name: self.variables.bind_local(&param.name), type_: None });
        }
        self.iterations.push(instruction.params.iter().map(|p| (p.name.clone(), p.as_.clone())).collect());
        let tail = std::mem::replace(&mut self.tail, true);
        let body = self.without_rule(|c| c.sequence_constructor(&instruction.sequence_constructor));
        self.tail = tail;
        self.iterations.pop();
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        let body = ir::FunctionDefinition { params, return_type: None, body: Box::new(body?.expr()) };

        self.variables.push_absent_context();
        let saved = self.variables.locals();
        let params: Vec<ir::Param> =
            instruction.params.iter().map(|p| ir::Param { name: self.variables.bind_local(&p.name), type_: None }).collect();
        let done = match &instruction.on_completion {
            Some(completion) => match &completion.select {
                Some(select) => self.expression(select),
                None => self.without_rule(|c| c.sequence_constructor(&completion.sequence_constructor)),
            },
            None => Ok(self.comma_or_empty(Vec::new())),
        };
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        let done = ir::FunctionDefinition { params, return_type: None, body: Box::new(done?.expr()) };

        let (body, mut bindings) = self.value(ir::Expr::FunctionDefinition(body)).atom_bindings();
        let (done, b) = self.value(ir::Expr::FunctionDefinition(done)).atom_bindings();
        bindings = bindings.concat(b);
        let (first, b) = self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(first))).atom_bindings();
        bindings = bindings.concat(b);
        let call = self.call("xmlcraft-xslt-iterate", vec![items, body, done, first])?;
        Ok(bindings.concat(call))
    }

    /// `xsl:break` or `xsl:next-iteration` (`what`) stands only at the end of the content of an `xsl:iterate`.
    fn in_loop_tail(&self, what: &str, offset: usize) -> error::SpannedResult<IterationParams> {
        match self.iterations.last() {
            Some(params) if self.tail => Ok(params.clone()),
            _ => Err(static_error(
                "XTSE3120",
                format!("{what} (line {}) stands only as the last thing done in the content of an xsl:iterate", self.line(offset)),
            )),
        }
    }

    fn next_iteration(&mut self, instruction: &ast::NextIteration) -> error::SpannedResult<Bindings> {
        let params = self.in_loop_tail("xsl:next-iteration", instruction.span.start)?;
        let tail = std::mem::replace(&mut self.tail, false);
        let mut bindings = Bindings::empty();
        let mut which = Vec::new();
        let mut values = Vec::new();
        for with in &instruction.with_params {
            let Some((number, (_, declared))) = params.iter().enumerate().find(|(_, (name, _))| *name == with.name) else {
                let message = format!(
                    "xsl:next-iteration (line {}) sets ${}, which the xsl:iterate has not",
                    self.line(instruction.span.start),
                    display(&with.name)
                );
                return Err(static_error("XTSE3130", message));
            };
            let value = self.variable_value(with.select.as_ref(), &with.sequence_constructor, with.as_.as_ref())?;
            let value = match declared {
                Some(type_) => self.convert(value, type_),
                None => value,
            };
            let (value, b) = value.atom_bindings();
            bindings = bindings.concat(b);
            values.push(value);
            which.push(integer_atom(number));
        }
        self.tail = tail;
        let (which, b) = self.comma(which).atom_bindings();
        bindings = bindings.concat(b);
        let (values, b) = self.value(ir::Expr::ArrayConstructor(ir::ArrayConstructor::Square(values))).atom_bindings();
        bindings = bindings.concat(b);
        let call = self.call("xmlcraft-xslt-next-iteration", vec![which, values])?;
        Ok(bindings.concat(call))
    }

    fn break_(&mut self, instruction: &ast::Break) -> error::SpannedResult<Bindings> {
        self.in_loop_tail("xsl:break", instruction.span.start)?;
        let tail = std::mem::replace(&mut self.tail, false);
        let content = match &instruction.select {
            Some(_) if !instruction.sequence_constructor.is_empty() => {
                let message = format!("xsl:break (line {}) has both select and content", self.line(instruction.span.start));
                return Err(static_error("XTSE3125", message));
            }
            Some(select) => self.expression(select)?,
            None => self.sequence_constructor(&instruction.sequence_constructor)?,
        };
        self.tail = tail;
        let stop = self.call("xmlcraft-xslt-break", Vec::new())?;
        Ok(self.then(content, stop))
    }

    /// `xsl:analyze-string` (XSLT 3.0 §17): the content of `matching-substring` or `non-matching-substring` for each piece of the
    /// input, the piece as the context item; there is no current template rule inside.
    fn analyze_string(&mut self, instruction: &ast::AnalyzeString) -> error::SpannedResult<Bindings> {
        if instruction.matching_substring.is_none() && instruction.non_matching_substring.is_none() {
            return Err(static_error(
                "XTSE1130",
                format!(
                    "xsl:analyze-string (line {}) has neither xsl:matching-substring nor xsl:non-matching-substring",
                    self.line(instruction.span.start)
                ),
            ));
        }
        let (select, mut bindings) = self.expression(&instruction.select)?.atom_bindings();
        let (regex, b) = self.attribute_value_template(&instruction.regex)?.atom_bindings();
        bindings = bindings.concat(b);
        let flags = match &instruction.flags {
            Some(flags) => self.attribute_value_template(flags)?,
            None => self.value(ir::Expr::Atom(string_atom(""))),
        };
        let (flags, b) = flags.atom_bindings();
        bindings = bindings.concat(b);
        let (pieces, b) = self.call("xmlcraft-xslt-analyze", vec![select, regex, flags])?.atom_bindings();
        bindings = bindings.concat(b);
        let context_names = self.variables.push_context();
        let body = self.without_rule(|c| {
            let matching = match &instruction.matching_substring {
                Some(part) => c.sequence_constructor(&part.sequence_constructor)?,
                None => c.comma_or_empty(Vec::new()),
            };
            let other = match &instruction.non_matching_substring {
                Some(part) => c.sequence_constructor(&part.sequence_constructor)?,
                None => c.comma_or_empty(Vec::new()),
            };
            let (is_matching, b) = c.call("xmlcraft-xslt-analyze-matching", Vec::new())?.atom_bindings();
            Ok::<_, error::SpannedError>(c.bind(b, ir::Expr::If(ir::If { condition: is_matching, then: Box::new(matching.expr()), else_: Box::new(other.expr()) })))
        });
        self.variables.pop_context();
        let body = body?;
        let enter = self.call("xmlcraft-xslt-analyze-enter", vec![sp(ir::Atom::Variable(context_names.position.clone()))])?;
        let body = self.then(enter, body);
        let (result, b) =
            self.value(ir::Expr::Map(ir::Map { context_names, var_atom: pieces, return_expr: Box::new(body.expr()) })).atom_bindings();
        bindings = bindings.concat(b);
        let end = self.call("xmlcraft-xslt-analyze-end", Vec::new())?;
        let value = self.value(ir::Expr::Atom(result));
        let done = self.after(end, value);
        Ok(bindings.concat(done))
    }

    fn no_schema(&self, type_: &Option<Name>, validation: Option<&ast::Validation>, what: &str, offset: usize) -> error::SpannedResult<()> {
        if type_.is_some() {
            return Err(self.not_implemented(&format!("{what} with type"), offset));
        }
        // (Lax validation with no schema leaves the nodes untyped, as strip does, XSLT 3.0 §25.4.)
        if matches!(validation, Some(ast::Validation::Strict)) {
            return Err(self.not_implemented(&format!("{what} with validation=\"strict\""), offset));
        }
        Ok(())
    }

    fn copy(&mut self, copy: &ast::Copy) -> error::SpannedResult<Bindings> {
        let offset = copy.span.start;
        self.no_schema(&copy.type_, Some(&copy.validation), "xsl:copy", offset)?;
        if !copy.copy_namespaces {
            return Err(self.not_implemented("xsl:copy copy-namespaces=\"no\"", offset));
        }
        if !copy.inherit_namespaces {
            return Err(self.not_implemented("xsl:copy inherit-namespaces=\"no\"", offset));
        }
        let (context_atom, bindings) = match &copy.select {
            Some(select) => self.expression(select)?.atom_bindings(),
            None => self.variables.context_item((0..0).into())?.atom_bindings(),
        };
        let (copy_atom, bindings) = self.bind(bindings, ir::Expr::CopyShallow(ir::CopyShallow { select: context_atom })).atom_bindings();
        // The content goes into a copied element or document node.
        let element_or_document = ir::Expr::InstanceOf(ir::InstanceOf {
            atom: copy_atom.clone(),
            sequence_type: xpath_ast::SequenceType::Item(xpath_ast::Item {
                item_type: xpath_ast::ItemType::KindTest(xpath_ast::KindTest::Element(None)),
                occurrence: xpath_ast::Occurrence::One,
            }),
        });
        let (is_element, bindings) = self.bind(bindings, element_or_document).atom_bindings();
        let document = ir::Expr::InstanceOf(ir::InstanceOf {
            atom: copy_atom.clone(),
            sequence_type: xpath_ast::SequenceType::Item(xpath_ast::Item {
                item_type: xpath_ast::ItemType::KindTest(xpath_ast::KindTest::Document(None)),
                occurrence: xpath_ast::Occurrence::One,
            }),
        });
        let (is_document, bindings) = self.bind(bindings, document).atom_bindings();
        let either = ir::Expr::Binary(ir::Binary { left: is_element.clone(), op: ir::BinaryOperator::Or, right: is_document });
        let (is_parent, bindings) = self.bind(bindings, either).atom_bindings();
        let used = copy.use_attribute_sets.clone().unwrap_or_default();
        // (With `select`, the content has no current template rule.)
        let content = match &copy.select {
            Some(_) => self.without_rule(|c| c.append_content(copy_atom.clone(), &copy.sequence_constructor))?,
            None => self.append_content(copy_atom.clone(), &copy.sequence_constructor)?,
        };
        // (Attribute sets give an element its attributes; for another node they are ignored.)
        let then = match self.used_attribute_sets(&used, offset)? {
            None => content,
            Some(attributes) => {
                let none = self.comma_or_empty(Vec::new());
                let chosen = self.value(ir::Expr::If(ir::If { condition: is_element, then: Box::new(attributes.expr()), else_: Box::new(none.expr()) }));
                let (chosen, chosen_bindings) = chosen.atom_bindings();
                let append = self.bind(chosen_bindings, ir::Expr::XmlAppend(ir::XmlAppend { parent: copy_atom.clone(), child: chosen }));
                append.concat(content)
            }
        };
        Ok(self.bind(
            bindings,
            ir::Expr::If(ir::If {
                condition: is_parent,
                then: Box::new(then.expr()),
                else_: Box::new(sp(ir::Expr::Atom(copy_atom))),
            }),
        ))
    }

    fn copy_of(&mut self, copy_of: &ast::CopyOf) -> error::SpannedResult<Bindings> {
        let offset = copy_of.span.start;
        self.no_schema(&copy_of.type_, copy_of.validation.as_ref(), "xsl:copy-of", offset)?;
        if !copy_of.copy_namespaces {
            return Err(self.not_implemented("xsl:copy-of copy-namespaces=\"no\"", offset));
        }
        let (atom, bindings) = self.expression(&copy_of.select)?.atom_bindings();
        Ok(self.bind(bindings, ir::Expr::CopyDeep(ir::CopyDeep { select: atom })))
    }

    /// The name of `xsl:element` or `xsl:attribute`: a value template with a lexical QName, its prefix resolved with the namespaces
    /// in scope (an unprefixed element name in the default namespace) unless `namespace` gives the namespace.
    fn dynamic_name(
        &mut self,
        name: &ast::ValueTemplate<String>,
        namespace: Option<&ast::ValueTemplate<String>>,
        in_scope: &[(String, String)],
        element: bool,
    ) -> error::SpannedResult<Bindings> {
        let (lexical, bindings) = self.attribute_value_template(name)?.atom_bindings();
        let (local, local_bindings) = self.call("xmlcraft-xslt-qname-local", vec![lexical.clone()])?.atom_bindings();
        let bindings = bindings.concat(local_bindings);
        let (namespace, bindings) = match namespace {
            Some(namespace) => {
                let (ns, b) = self.attribute_value_template(namespace)?.atom_bindings();
                (ns, bindings.concat(b))
            }
            None => {
                let pairs: Vec<ir::AtomS> = in_scope.iter().flat_map(|(p, u)| [string_atom(p), string_atom(u)]).collect();
                let (pairs, b) = self.comma(pairs).atom_bindings();
                let bindings = bindings.concat(b);
                let (default, b) = self.boolean(element)?.atom_bindings();
                let bindings = bindings.concat(b);
                let (ns, b) = self.call("xmlcraft-xslt-qname-ns", vec![lexical, pairs, default])?.atom_bindings();
                (ns, bindings.concat(b))
            }
        };
        Ok(self.bind(bindings, ir::Expr::XmlName(ir::XmlName { local_name: local, namespace })))
    }

    fn element(&mut self, element: &ast::Element) -> error::SpannedResult<Bindings> {
        let offset = element.span.start;
        self.no_schema(&element.type_, element.validation.as_ref(), "xsl:element", offset)?;
        if !element.inherit_namespaces {
            return Err(self.not_implemented("xsl:element inherit-namespaces=\"no\"", offset));
        }
        let name_bindings = self.dynamic_name(&element.name, element.namespace.as_ref(), &element.namespaces, true)?;
        let (name_atom, bindings) = name_bindings.atom_bindings();
        let (element_atom, mut bindings) = self.bind(bindings, ir::Expr::XmlElement(ir::XmlElement { name: name_atom })).atom_bindings();
        // The element declares the prefix its name was written with (XSLT 3.0 §11.2), else one is made up on writing.
        let (lexical, b) = self.attribute_value_template(&element.name)?.atom_bindings();
        bindings = bindings.concat(b);
        let declare = self.call("xmlcraft-xslt-declare", vec![element_atom.clone(), lexical])?;
        bindings = bindings.concat(declare);
        let used = element.use_attribute_sets.clone().unwrap_or_default();
        let bindings = self.with_attribute_sets(bindings, element_atom.clone(), &used, offset)?;
        let content = self.append_content(element_atom, &element.sequence_constructor)?;
        Ok(bindings.concat(content))
    }

    fn text(&mut self, text: &ast::Text) -> error::SpannedResult<Bindings> {
        let (atom, bindings) = self.attribute_value_template(&text.content)?.atom_bindings();
        Ok(self.bind(bindings, ir::Expr::XmlText(ir::XmlText { value: atom })))
    }

    fn attribute(&mut self, attribute: &ast::Attribute) -> error::SpannedResult<Bindings> {
        self.no_schema(&attribute.type_, attribute.validation.as_ref(), "xsl:attribute", attribute.span.start)?;
        let name_bindings = self.dynamic_name(&attribute.name, attribute.namespace.as_ref(), &attribute.namespaces, false)?;
        let (name_atom, name_bindings) = name_bindings.atom_bindings();
        let (text_atom, text_bindings) = self
            .simple_content_of(attribute.select.as_ref(), &attribute.sequence_constructor, attribute.separator.as_ref(), false)?
            .atom_bindings();
        let bindings = name_bindings.concat(text_bindings);
        Ok(self.bind(bindings, ir::Expr::XmlAttribute(ir::XmlAttribute { name: name_atom, value: text_atom })))
    }

    fn namespace(&mut self, namespace: &ast::Namespace) -> error::SpannedResult<Bindings> {
        let (ncname_atom, ncname_bindings) = self.attribute_value_template(&namespace.name)?.atom_bindings();
        let (text_atom, text_bindings) =
            self.simple_content_of(namespace.select.as_ref(), &namespace.sequence_constructor, None, true)?.atom_bindings();
        let bindings = ncname_bindings.concat(text_bindings);
        Ok(self.bind(bindings, ir::Expr::XmlNamespace(ir::XmlNamespace { prefix: ncname_atom, namespace: text_atom })))
    }

    fn comment(&mut self, comment: &ast::Comment) -> error::SpannedResult<Bindings> {
        let (atom, bindings) = self.simple_content_of(comment.select.as_ref(), &comment.sequence_constructor, None, true)?.atom_bindings();
        Ok(self.bind(bindings, ir::Expr::XmlComment(ir::XmlComment { value: atom })))
    }

    fn processing_instruction(&mut self, pi: &ast::ProcessingInstruction) -> error::SpannedResult<Bindings> {
        let (ncname_atom, ncname_bindings) = self.attribute_value_template(&pi.name)?.atom_bindings();
        let (content_atom, content_bindings) = self.simple_content_of(pi.select.as_ref(), &pi.sequence_constructor, None, true)?.atom_bindings();
        let bindings = ncname_bindings.concat(content_bindings);
        Ok(self.bind(
            bindings,
            ir::Expr::XmlProcessingInstruction(ir::XmlProcessingInstruction { target: ncname_atom, content: content_atom }),
        ))
    }

    /// `xsl:message` (XSLT 3.0 §23.1): its value is given to the embedder, or ends the run when `terminate` is yes. It adds nothing to
    /// the result.
    fn message(&mut self, message: &ast::Message) -> error::SpannedResult<Bindings> {
        let content = match &message.select {
            Some(select) => {
                let value = self.expression(select)?;
                if message.sequence_constructor.is_empty() {
                    value
                } else {
                    let content = self.sequence_constructor(&message.sequence_constructor)?;
                    self.then(value, content)
                }
            }
            None => {
                let content = self.sequence_constructor(&message.sequence_constructor)?;
                self.document_of(content)
            }
        };
        let (content, bindings) = content.atom_bindings();
        let (terminate, b) = match &message.terminate {
            Some(t) => self.attribute_value_template(t)?.atom_bindings(),
            None => (string_atom("no"), Bindings::empty()),
        };
        let bindings = bindings.concat(b);
        let (code, b) = match &message.error_code {
            Some(c) => self.attribute_value_template(c)?.atom_bindings(),
            None => (string_atom(""), Bindings::empty()),
        };
        let bindings = bindings.concat(b);
        let call = self.call("xmlcraft-xslt-message", vec![content, terminate, code])?;
        Ok(bindings.concat(call))
    }

    // ---- expressions ----

    fn expression(&mut self, expression: &ast::Expression) -> error::SpannedResult<Bindings> {
        self.xpath_rewritten(&expression.xpath)
    }

    /// An expression of the stylesheet: `current()` is the context item outside it, and the engine's own functions are refused.
    fn xpath_rewritten(&mut self, xpath: &xpath_ast::XPath) -> error::SpannedResult<Bindings> {
        let mut xpath = xpath.clone();
        let found = xpath_ast::rewrite_for_xslt(&mut xpath, &self.current_name, &self.functions, self.unit);
        self.uses_documents |= found.document;
        if let Some(hidden) = found.hidden {
            return Err(static_error("XPST0017", format!("the function {hidden} is not available to stylesheets")));
        }
        let saved = self.variables.locals();
        if let Some(names) = self.variables.current_context_names() {
            self.variables.alias_local(&self.current_name.clone(), names.item);
        }
        let result = self.xpath(&xpath.0);
        self.variables.restore_locals(saved);
        result
    }

    fn xpath(&mut self, xpath: &xee_xpath_ast::ast::ExprS) -> error::SpannedResult<Bindings> {
        let mut ir_converter = xee_xpath_compiler::IrConverter::new(&mut self.variables, self.static_context);
        ir_converter.expr(xpath)
    }

    fn pattern_predicate(&mut self, expr: &xpath_ast::ExprS) -> error::SpannedResult<ir::FunctionDefinition> {
        let context_names = self.variables.push_context();
        let mut xpath = xpath_ast::XPath(expr.clone());
        let found = xpath_ast::rewrite_for_xslt(&mut xpath, &self.current_name, &self.functions, self.unit);
        self.uses_documents |= found.document;
        let saved = self.variables.locals();
        self.variables.alias_local(&self.current_name.clone(), context_names.item.clone());
        let bindings = match found.hidden {
            Some(hidden) => Err(static_error("XPST0017", format!("the function {hidden} is not available to stylesheets"))),
            None => self.xpath(&xpath.0),
        };
        self.variables.restore_locals(saved);
        self.variables.pop_context();
        let bindings = bindings?;
        // a predicate is a function that takes a sequence as an argument and returns
        // a boolean that is true if the sequence matches the predicate
        let name = self.variables.new_name();
        let var_atom = Spanned::new(ir::Atom::Variable(name.clone()), (0..0).into());
        let filter = ir::Expr::PatternPredicate(ir::PatternPredicate {
            context_names: context_names.clone(),
            var_atom,
            expr: Box::new(bindings.expr()),
        });
        let bindings = bindings.bind_expr(&mut self.variables, Spanned::new(filter, (0..0).into()));
        Ok(ir::FunctionDefinition { params: Self::context_params(&context_names), return_type: None, body: Box::new(bindings.expr()) })
    }
}

/// The offset of a declaration's element.
fn declaration_offset(declaration: &ast::Declaration) -> usize {
    use ast::Declaration::*;
    match declaration {
        Accumulator(d) => d.span.start,
        AttributeSet(d) => d.span.start,
        CharacterMap(d) => d.span.start,
        DecimalFormat(d) => d.span.start,
        Function(d) => d.span.start,
        GlobalContextItem(d) => d.span.start,
        Import(d) => d.span.start,
        ImportSchema(d) => d.span.start,
        Include(d) => d.span.start,
        Key(d) => d.span.start,
        Mode(d) => d.span.start,
        NamespaceAlias(d) => d.span.start,
        Output(d) => d.span.start,
        Param(d) => d.span.start,
        PreserveSpace(d) => d.span.start,
        StripSpace(d) => d.span.start,
        Template(d) => d.span.start,
        UsePackage(d) => d.span.start,
        Variable(d) => d.span.start,
    }
}

/// XmlCraft patch: the offset of the name of an instruction's element.
fn instruction_offset(instruction: &ast::SequenceConstructorInstruction) -> usize {
    use ast::SequenceConstructorInstruction::*;
    match instruction {
        AnalyzeString(i) => i.span.start,
        ApplyImports(i) => i.span.start,
        ApplyTemplates(i) => i.span.start,
        Assert(i) => i.span.start,
        Attribute(i) => i.span.start,
        Break(i) => i.span.start,
        CallTemplate(i) => i.span.start,
        Choose(i) => i.span.start,
        Comment(i) => i.span.start,
        Copy(i) => i.span.start,
        CopyOf(i) => i.span.start,
        Document(i) => i.span.start,
        Element(i) => i.span.start,
        Evaluate(i) => i.span.start,
        Fallback(i) => i.span.start,
        ForEach(i) => i.span.start,
        ForEachGroup(i) => i.span.start,
        Fork(i) => i.span.start,
        If(i) => i.span.start,
        Iterate(i) => i.span.start,
        Map(i) => i.span.start,
        MapEntry(i) => i.span.start,
        Merge(i) => i.span.start,
        Message(i) => i.span.start,
        Namespace(i) => i.span.start,
        NextIteration(i) => i.span.start,
        NextMatch(i) => i.span.start,
        Number(i) => i.span.start,
        OnEmpty(i) => i.span.start,
        OnNonEmpty(i) => i.span.start,
        PerformSort(i) => i.span.start,
        ProcessingInstruction(i) => i.span.start,
        ResultDocument(i) => i.span.start,
        Sequence(i) => i.span.start,
        SourceDocument(i) => i.span.start,
        Text(i) => i.span.start,
        Try(i) => i.span.start,
        ValueOf(i) => i.span.start,
        Variable(i) => i.span.start,
        WherePopulated(i) => i.span.start,
    }
}

/// Whether a pattern has a part that starts with a variable or a function call (the engine cannot match those yet).
fn rooted<E>(pattern: &xee_xpath_ast::Pattern<E>) -> bool {
    use xee_xpath_ast::pattern::{ExprPattern, PathRoot, Pattern};
    fn expr<E>(e: &ExprPattern<E>) -> bool {
        match e {
            ExprPattern::Path(path) => matches!(path.root, PathRoot::Rooted { .. }),
            ExprPattern::BinaryExpr(b) => expr(&b.left) || expr(&b.right),
        }
    }
    match pattern {
        Pattern::Predicate(_) => false,
        Pattern::Expr(e) => expr(e),
    }
}
