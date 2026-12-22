// XmlCraft patch: the run-time support of XmlCraft's XSLT compiler (`vendor/xee-xslt-compiler`): global variables and parameters
// (evaluated once, on first use, with circularity found), named templates, template parameters (tunnel parameters included),
// `xsl:sort` and `xsl:message`. The compiler writes calls to these functions; like `fn:simple-content` they are in the `fn`
// namespace under names no stylesheet uses, and XmlCraft refuses a stylesheet that names them. Every argument is checked: a call
// with the wrong values is an error, never a panic.

use std::cmp::Ordering;
use std::rc::Rc;

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xot::xmlname::{NameStrInfo, OwnedName};

use crate::library::format_number::is_ncname;
use crate::atomic;
use crate::error;
use crate::function;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::string::Collation;
use crate::wrap_xpath_fn;

const ERR_NAMESPACE: &str = "http://www.w3.org/2005/xqt-errors";

/// The most parameter frames on the stack (each call of a template with parameters pushes one).
const MAX_FRAMES: usize = 100_000;

type Pairs = Rc<Vec<(String, sequence::Sequence)>>;

/// The state of one XSLT run.
#[derive(Default)]
pub(crate) struct XsltRuntime {
    globals: Vec<Global>,
    names: Vec<String>,
    /// The compiled functions of the stylesheet, by number: named templates, stylesheet functions, key values, attribute sets.
    templates: Vec<function::Function>,
    frames: Vec<Frame>,
    pub(super) stage2: crate::library::xslt_tables::Tables,
    /// Whether a stylesheet is running (its functions have been installed).
    running: bool,
    pub(crate) stylesheet: crate::library::xslt_stylesheet::Stylesheet,
    /// The `xsl:analyze-string` instructions being run, innermost last.
    pub(crate) analyses: Vec<crate::library::xslt_analyze::Analysis>,
    /// The `xsl:iterate` loops being run, innermost last.
    pub(crate) iterations: Vec<crate::library::xslt_iterate::Iteration>,
    /// The template rules being run, innermost last: (mode, place in the mode's rules).
    rules: Vec<(crate::pattern::ModeId, usize)>,
}

impl XsltRuntime {
    /// Whether this run is a transformation: its content rules differ from XQuery's (XSLT 3.0 §5.7.1).
    pub(crate) fn is_running(&self) -> bool {
        self.running
    }

    pub(crate) fn enter_rule(&mut self, mode: crate::pattern::ModeId, place: usize) {
        self.rules.push((mode, place));
    }

    pub(crate) fn leave_rule(&mut self) {
        self.rules.pop();
    }

    /// How deep the run's stacks are, for `xsl:try` to put them back after an error.
    pub(crate) fn checkpoint(&self) -> [usize; 5] {
        [self.frames.len(), self.rules.len(), self.analyses.len(), self.iterations.len(), self.stage2.groupings()]
    }

    pub(crate) fn restore(&mut self, [frames, rules, analyses, iterations, groupings]: [usize; 5]) {
        self.frames.truncate(frames);
        self.rules.truncate(rules);
        self.analyses.truncate(analyses);
        self.iterations.truncate(iterations);
        self.stage2.restore_groupings(groupings);
    }

    /// The current template rule, for `xsl:next-match` and `xsl:apply-imports`.
    pub(crate) fn current_rule(&self) -> Option<(crate::pattern::ModeId, usize)> {
        self.rules.last().copied()
    }
}

/// The parameters a template is called with: the non-tunnel ones of this call, and the tunnel ones in effect.
#[derive(Clone, Default)]
struct Frame {
    normal: Pairs,
    tunnel: Pairs,
}

enum Global {
    Pending(function::Function),
    Running,
    Done(sequence::Sequence),
}

/// A dynamic error with a W3C code (`XTDE0640`, …) and a message.
pub(crate) fn raise(code: &str, message: String) -> error::Error {
    error::Error::Application(Box::new(error::ApplicationError::new(
        OwnedName::new(code.to_string(), ERR_NAMESPACE.to_string(), "err".to_string()),
        message,
    )))
}

fn index(k: &IBig) -> error::Result<usize> {
    usize::try_from(k).map_err(|_| error::Error::XPTY0004)
}

fn string_of(item: &sequence::Item) -> error::Result<String> {
    Ok(item.to_atomic()?.string_value())
}

pub(super) fn strings(sequence: &sequence::Sequence) -> error::Result<Vec<String>> {
    sequence.iter().map(|item| string_of(&item)).collect()
}

/// An array `[name1, value1, name2, value2, …]` as pairs.
fn pairs(array: &function::Array) -> error::Result<Vec<(String, sequence::Sequence)>> {
    let mut out = Vec::new();
    let mut members = array.iter();
    while let Some(name) = members.next() {
        let value = members.next().ok_or(error::Error::XPTY0004)?;
        let name = name.iter().next().ok_or(error::Error::XPTY0004)?;
        out.push((string_of(&name)?, value.clone()));
    }
    Ok(out)
}

// Install the global variables (functions of no arguments, by number), their names (for errors) and the named templates.
#[xpath_fn("fn:xmlcraft-xslt-install($globals as array(*), $names as item()*, $templates as array(*)) as item()*")]
fn xmlcraft_xslt_install(
    interpreter: &mut Interpreter,
    globals: function::Array,
    names: &sequence::Sequence,
    templates: function::Array,
) -> error::Result<sequence::Sequence> {
    let mut slots = Vec::new();
    for member in globals.iter() {
        let item = member.iter().next().ok_or(error::Error::XPTY0004)?;
        slots.push(Global::Pending(item.to_function()?));
    }
    let mut functions = Vec::new();
    for member in templates.iter() {
        let item = member.iter().next().ok_or(error::Error::XPTY0004)?;
        functions.push(item.to_function()?);
    }
    let runtime = &mut interpreter.xslt;
    runtime.running = true;
    runtime.globals = slots;
    runtime.names = strings(names)?;
    runtime.templates = functions;
    Ok(sequence::Sequence::default())
}

// The value of global variable `$k`, evaluated on first use. A variable whose value depends on itself is XTDE0640.
#[xpath_fn("fn:xmlcraft-xslt-global($k as xs:integer) as item()*")]
fn xmlcraft_xslt_global(interpreter: &mut Interpreter, k: IBig) -> error::Result<sequence::Sequence> {
    let k = index(&k)?;
    let name = interpreter.xslt.names.get(k).cloned().unwrap_or_default();
    let slot = interpreter.xslt.globals.get_mut(k).ok_or(error::Error::XPTY0004)?;
    let function = match std::mem::replace(slot, Global::Running) {
        Global::Done(value) => {
            *slot = Global::Done(value.clone());
            return Ok(value);
        }
        Global::Running => {
            return Err(raise(
                "XTDE0640",
                format!("the value of the global variable ${name} depends on itself (a circular definition)"),
            ))
        }
        Global::Pending(function) => function,
    };
    let result = interpreter.call_function_with_arguments(&function, &[]);
    let slot = interpreter.xslt.globals.get_mut(k).ok_or(error::Error::XPTY0004)?;
    match result {
        Ok(value) => {
            *slot = Global::Done(value.clone());
            Ok(value)
        }
        Err(e) => {
            *slot = Global::Pending(function);
            Err(e)
        }
    }
}

// Named template `$k` (a function of the context item, position and size).
#[xpath_fn("fn:xmlcraft-xslt-template($k as xs:integer) as item()*")]
fn xmlcraft_xslt_template(interpreter: &mut Interpreter, k: IBig) -> error::Result<sequence::Sequence> {
    let k = index(&k)?;
    let function = interpreter.xslt.templates.get(k).cloned().ok_or(error::Error::XPTY0004)?;
    Ok(sequence::Item::Function(function).into())
}

// The parameters of the call about to be made: `$params` and `$tunnel` are arrays `[name1, value1, …]`; the tunnel parameters in
// effect are passed on, with those of `$tunnel` added or replaced.
#[xpath_fn("fn:xmlcraft-xslt-push($params as array(*), $tunnel as array(*)) as item()*")]
fn xmlcraft_xslt_push(
    interpreter: &mut Interpreter,
    params: function::Array,
    tunnel: function::Array,
) -> error::Result<sequence::Sequence> {
    let runtime = &mut interpreter.xslt;
    if runtime.frames.len() >= MAX_FRAMES {
        return Err(error::Error::StackOverflow);
    }
    let current = runtime.frames.last().cloned().unwrap_or_default();
    let added = pairs(&tunnel)?;
    let tunnel = if added.is_empty() {
        current.tunnel
    } else {
        let mut all: Vec<(String, sequence::Sequence)> =
            current.tunnel.iter().filter(|(n, _)| !added.iter().any(|(m, _)| m == n)).cloned().collect();
        all.extend(added);
        Rc::new(all)
    };
    runtime.frames.push(Frame { normal: Rc::new(pairs(&params)?), tunnel });
    Ok(sequence::Sequence::default())
}

// The call is done: its parameters are taken off.
#[xpath_fn("fn:xmlcraft-xslt-pop() as item()*")]
fn xmlcraft_xslt_pop(interpreter: &mut Interpreter) -> error::Result<sequence::Sequence> {
    interpreter.xslt.frames.pop();
    Ok(sequence::Sequence::default())
}

fn find(interpreter: &Interpreter, name: &str, tunnel: bool) -> Option<sequence::Sequence> {
    let frame = interpreter.xslt.frames.last()?;
    let pairs = if tunnel { &frame.tunnel } else { &frame.normal };
    pairs.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

// Whether the template was called with parameter `$name`.
#[xpath_fn("fn:xmlcraft-xslt-has-param($name as xs:string, $tunnel as xs:boolean) as xs:boolean")]
fn xmlcraft_xslt_has_param(interpreter: &mut Interpreter, name: &str, tunnel: bool) -> bool {
    find(interpreter, name, tunnel).is_some()
}

// The value the template was called with for parameter `$name` (empty when none).
#[xpath_fn("fn:xmlcraft-xslt-param($name as xs:string, $tunnel as xs:boolean) as item()*")]
fn xmlcraft_xslt_param(interpreter: &mut Interpreter, name: &str, tunnel: bool) -> sequence::Sequence {
    find(interpreter, name, tunnel).unwrap_or_default()
}

/// The value the embedder supplied for the global parameter `name` (`{namespace}local` or `local`), if any.
fn external(interpreter: &Interpreter, name: &str) -> Option<sequence::Sequence> {
    let (namespace, local) = match name.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
        Some((namespace, local)) => (namespace, local),
        None => ("", name),
    };
    interpreter
        .runnable()
        .dynamic_context()
        .variables()
        .iter()
        .find(|(n, _)| n.local_name() == local && n.namespace() == namespace)
        .map(|(_, v)| v.clone())
}

// Whether a value is supplied for the global parameter `$name`.
#[xpath_fn("fn:xmlcraft-xslt-has-external($name as xs:string) as xs:boolean")]
fn xmlcraft_xslt_has_external(interpreter: &mut Interpreter, name: &str) -> bool {
    external(interpreter, name).is_some()
}

// The value supplied for the global parameter `$name` (empty when none).
#[xpath_fn("fn:xmlcraft-xslt-external($name as xs:string) as item()*")]
fn xmlcraft_xslt_external(interpreter: &mut Interpreter, name: &str) -> sequence::Sequence {
    external(interpreter, name).unwrap_or_default()
}

// A dynamic error with the code and message given.
#[xpath_fn("fn:xmlcraft-xslt-error($code as xs:string, $message as xs:string) as item()*")]
fn xmlcraft_xslt_error(code: &str, message: &str) -> error::Result<sequence::Sequence> {
    Err(raise(code, message.to_string()))
}

/// The text of a message: nodes as XML (text as its text), other items as their string, separated by a space.
fn message_text(xot: &xot::Xot, content: &sequence::Sequence) -> String {
    fn node_text(xot: &xot::Xot, node: xot::Node, out: &mut String) {
        if xot.is_document(node) {
            for child in xot.children(node) {
                node_text(xot, child, out);
            }
        } else if xot.is_element(node) {
            out.push_str(&xot.to_string(node).map_or_else(|_| xot.string_value(node), crate::xml::keep_white_space));
        } else {
            out.push_str(&xot.string_value(node));
        }
    }
    let mut out = String::new();
    let mut atomic_before = false;
    for item in content.iter() {
        match item {
            sequence::Item::Node(node) => {
                node_text(xot, node, &mut out);
                atomic_before = false;
            }
            sequence::Item::Atomic(a) => {
                if atomic_before {
                    out.push(' ');
                }
                out.push_str(&a.string_value());
                atomic_before = true;
            }
            sequence::Item::Function(_) => out.push_str("(a function)"),
        }
        if out.len() > crate::context::MAX_MESSAGE_BYTES {
            break;
        }
    }
    out
}

// `xsl:message`: keep the message for the embedder, or stop the run with it (`$terminate`), with `$code` (XTMM9000 when empty).
#[xpath_fn("fn:xmlcraft-xslt-message($content as item()*, $terminate as xs:string, $code as xs:string) as item()*")]
fn xmlcraft_xslt_message(
    interpreter: &mut Interpreter,
    content: &sequence::Sequence,
    terminate: &str,
    code: &str,
) -> error::Result<sequence::Sequence> {
    let terminate = match terminate.trim() {
        "yes" | "true" | "1" => true,
        "" | "no" | "false" | "0" => false,
        other => return Err(raise("XTDE0030", format!("xsl:message terminate=\"{other}\" is not yes or no"))),
    };
    let text = message_text(interpreter.xot(), content);
    if terminate {
        let code = if code.is_empty() { "XTMM9000" } else { code };
        return Err(raise(code, format!("xsl:message terminated the transformation: {text}")));
    }
    interpreter.runnable().dynamic_context().add_message(text);
    Ok(sequence::Sequence::default())
}

// `xsl:result-document`: keep the content for the embedder to serialize. Without `href` it stays part of the principal result,
// and what the instruction asks of the serialization is kept for it.
#[xpath_fn("fn:xmlcraft-xslt-result-document($content as item()*, $href as xs:string, $format as xs:string, $params as item()*, $namespaces as item()*) as item()*")]
fn xmlcraft_xslt_result_document(
    interpreter: &mut Interpreter,
    content: &sequence::Sequence,
    href: &str,
    format: &str,
    params: &sequence::Sequence,
    namespaces: &sequence::Sequence,
) -> error::Result<sequence::Sequence> {
    let pairs = |flat: &[String]| flat.chunks_exact(2).map(|p| (p.first().cloned().unwrap_or_default(), p.get(1).cloned().unwrap_or_default())).collect();
    let principal = href.is_empty();
    let result = crate::context::ResultDocument {
        href: href.to_string(),
        format: format.trim().to_string(),
        params: pairs(&strings(params)?),
        namespaces: pairs(&strings(namespaces)?),
        items: if principal { sequence::Sequence::default() } else { content.clone() },
    };
    interpreter.runnable().dynamic_context().add_result(result).map_err(|(code, message)| raise(code, message))?;
    Ok(if principal { content.clone() } else { sequence::Sequence::default() })
}

/// A sort key value, ready to compare.
#[derive(Clone)]
enum Key {
    Empty,
    Number(f64),
    Text(String),
    Typed(atomic::Atomic),
}

/// One `xsl:sort`, as the code gives it: order, data type, case order, collation.
struct Spec {
    descending: bool,
    data_type: DataType,
    upper_first: Option<bool>,
    collation: Rc<Collation>,
}

#[derive(Clone, Copy, PartialEq)]
enum DataType {
    Text,
    Number,
    Typed,
}

/// A number as `number()` reads a string (NaN when it is not one).
pub(super) fn number_of(atomic: &atomic::Atomic) -> f64 {
    let s = atomic.string_value();
    let t = s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r'));
    match t {
        "INF" | "+INF" => return f64::INFINITY,
        "-INF" => return f64::NEG_INFINITY,
        _ => {}
    }
    // (Rust also reads `inf`, `nan` and `infinity`, which XPath does not.)
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

fn compare_text(a: &str, b: &str, spec: &Spec) -> Ordering {
    match spec.upper_first {
        None => spec.collation.compare(a, b),
        Some(upper_first) => {
            let la = a.to_lowercase();
            let lb = b.to_lowercase();
            match spec.collation.compare(&la, &lb) {
                Ordering::Equal => {
                    // The same letters: the first place where the case differs decides.
                    for (x, y) in a.chars().zip(b.chars()) {
                        if x != y {
                            let x_upper = x.is_uppercase();
                            return match (x_upper == upper_first, y.is_uppercase() == upper_first) {
                                (true, false) => Ordering::Less,
                                (false, true) => Ordering::Greater,
                                _ => x.cmp(&y),
                            };
                        }
                    }
                    a.len().cmp(&b.len())
                }
                other => other,
            }
        }
    }
}

// `xsl:sort`: `$rows` are arrays `[item, key1, …, keyN]`; `$specs` gives four strings for each key (order, data-type, case-order,
// collation; empty for the default); `$compat` is backwards-compatible behaviour (XSLT 1.0: a key's first item, text by default).
// Returns the items in sorted order (a stable sort).
#[xpath_fn("fn:xmlcraft-xslt-sort($rows as item()*, $specs as item()*, $compat as xs:boolean) as item()*")]
fn xmlcraft_xslt_sort(
    interpreter: &mut Interpreter,
    rows: &sequence::Sequence,
    specs: &sequence::Sequence,
    compat: bool,
) -> error::Result<sequence::Sequence> {
    let texts = strings(specs)?;
    let mut parsed = Vec::new();
    for chunk in texts.chunks(4) {
        let [order, data_type, case_order, collation] = chunk else { return Err(error::Error::XPTY0004) };
        let descending = match order.trim() {
            "" | "ascending" => false,
            "descending" => true,
            other => return Err(raise("XTDE0030", format!("xsl:sort order=\"{other}\" is not ascending or descending"))),
        };
        let data_type = match data_type.trim() {
            "" if compat => DataType::Text,
            "" => DataType::Typed,
            "text" => DataType::Text,
            "number" => DataType::Number,
            other => return Err(raise("XTDE0030", format!("xsl:sort data-type=\"{other}\" is not text or number"))),
        };
        let upper_first = match case_order.trim() {
            "" => None,
            "upper-first" => Some(true),
            "lower-first" => Some(false),
            other => {
                return Err(raise("XTDE0030", format!("xsl:sort case-order=\"{other}\" is not upper-first or lower-first")))
            }
        };
        let collation = if collation.is_empty() {
            interpreter.runnable().default_collation()?
        } else {
            let uri = iri_string::types::IriReferenceStr::new(collation.as_str())
                .map_err(|_| raise("XTDE1035", format!("the collation {collation} is not known")))?;
            interpreter
                .runnable()
                .static_context()
                .collation(uri)
                .map_err(|_| raise("XTDE1035", format!("the collation {collation} is not known")))?
        };
        parsed.push(Spec { descending, data_type, upper_first, collation });
    }
    let xot = interpreter.xot();
    let mut keyed: Vec<(Vec<Key>, sequence::Item)> = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        let array = row.to_array()?;
        let mut members = array.iter();
        let item = members.next().and_then(|m| m.iter().next()).ok_or(error::Error::XPTY0004)?;
        let mut keys = Vec::with_capacity(parsed.len());
        for spec in &parsed {
            let value = members.next().ok_or(error::Error::XPTY0004)?;
            let mut atoms = value.atomized(xot);
            let first = match atoms.next() {
                None => None,
                Some(first) => Some(first?),
            };
            if !compat && atoms.next().is_some() {
                return Err(raise("XTTE1020", "a sort key is more than one item".to_string()));
            }
            keys.push(match (first, spec.data_type) {
                (None, _) => Key::Empty,
                (Some(a), DataType::Number) => Key::Number(number_of(&a)),
                (Some(a), DataType::Text) => Key::Text(a.string_value()),
                (Some(a), DataType::Typed) if a.is_untyped() => Key::Text(a.string_value()),
                (Some(a), DataType::Typed) => Key::Typed(a),
            });
        }
        keyed.push((keys, item));
    }
    let timezone = interpreter.runnable().implicit_timezone();
    for (column, spec) in parsed.iter().enumerate() {
        settle(&mut keyed, column, spec, timezone)?;
    }
    let compare = |a: &Key, b: &Key, spec: &Spec| -> Ordering {
        match (a, b) {
            (Key::Empty, Key::Empty) => Ordering::Equal,
            (Key::Empty, _) => Ordering::Less,
            (_, Key::Empty) => Ordering::Greater,
            (Key::Number(x), Key::Number(y)) => match (x.is_nan(), y.is_nan()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
            },
            (Key::Text(x), Key::Text(y)) => compare_text(x, y, spec),
            (Key::Typed(x), Key::Typed(y)) => x.fallible_compare(y, &spec.collation, timezone).unwrap_or(Ordering::Equal),
            // (`settle` leaves one kind of key in a column.)
            _ => Ordering::Equal,
        }
    };
    crate::merge_sort::merge_sort_by(&mut keyed, |(a, _), (b, _)| {
        for ((x, y), spec) in a.iter().zip(b.iter()).zip(parsed.iter()) {
            let o = compare(x, y, spec);
            let o = if spec.descending { o.reverse() } else { o };
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    let items: Vec<sequence::Item> = keyed.into_iter().map(|(_, item)| item).collect();
    Ok(items.into())
}

// Makes the keys of one `xsl:sort` comparable with each other, or refuses them (XTDE1030), before anything is sorted: the standard
// sort may panic on a comparison that is not a total order. Text (untyped values) goes with strings only; numbers with a float or a
// double among them are all compared as doubles, as each pair would be.
fn settle(
    keyed: &mut [(Vec<Key>, sequence::Item)],
    column: usize,
    spec: &Spec,
    timezone: chrono::FixedOffset,
) -> error::Result<()> {
    let incomparable = || raise("XTDE1030", "the values of a sort key cannot be compared with each other".to_string());
    let keys = || keyed.iter().filter_map(|(keys, _)| keys.get(column));
    let Some(first) = keys().find_map(|k| match k {
        Key::Typed(a) => Some(a.clone()),
        _ => None,
    }) else {
        return Ok(());
    };
    let text = keys().any(|k| matches!(k, Key::Text(_)));
    let mut floating = false;
    let mut numeric = true;
    for key in keys() {
        let Key::Typed(a) = key else { continue };
        if text && !matches!(a, atomic::Atomic::String(..)) {
            return Err(incomparable());
        }
        floating |= matches!(a, atomic::Atomic::Float(_) | atomic::Atomic::Double(_));
        numeric &= a.is_numeric();
        if first.fallible_compare(a, &spec.collation, timezone).is_err() || a.fallible_compare(a, &spec.collation, timezone).is_err() {
            return Err(incomparable());
        }
    }
    if text || (numeric && floating) {
        for key in keyed.iter_mut().filter_map(|(keys, _)| keys.get_mut(column)) {
            if let Key::Typed(a) = key {
                *key = if text { Key::Text(a.string_value()) } else { Key::Number(number_of(a)) };
            }
        }
    }
    Ok(())
}

// The parts of a lexical QName for `xsl:element` and `xsl:attribute` (XSLT 3.0 §11.2, §11.3): its local part.
#[xpath_fn("fn:xmlcraft-xslt-qname-local($lexical as xs:string) as xs:string")]
fn xmlcraft_xslt_qname_local(lexical: &str) -> error::Result<String> {
    let lexical = lexical.trim();
    let (prefix, local) = lexical.split_once(':').unwrap_or(("", lexical));
    if !is_ncname(local) || (lexical.contains(':') && !is_ncname(prefix)) {
        return Err(raise("XTDE0820", format!("'{lexical}' is not a lexical QName")));
    }
    Ok(local.to_string())
}

// Its prefix (empty when it has none).
#[xpath_fn("fn:xmlcraft-xslt-qname-prefix($lexical as xs:string) as xs:string")]
fn xmlcraft_xslt_qname_prefix(lexical: &str) -> String {
    lexical.trim().split_once(':').map(|(p, _)| p.to_string()).unwrap_or_default()
}

// Its namespace, from the namespaces in scope of the instruction (`$namespaces`: prefix, URI, prefix, URI, …); an unprefixed name is
// in the default namespace when `$default` (xsl:element), else in none. An undeclared prefix is XTDE0830.
#[xpath_fn("fn:xmlcraft-xslt-qname-ns($lexical as xs:string, $namespaces as item()*, $default as xs:boolean) as xs:string")]
fn xmlcraft_xslt_qname_ns(lexical: &str, namespaces: &sequence::Sequence, default: bool) -> error::Result<String> {
    let lexical = lexical.trim();
    let prefix = match lexical.split_once(':') {
        Some((p, _)) => p,
        None if default => "",
        None => return Ok(String::new()),
    };
    if prefix == "xml" {
        return Ok("http://www.w3.org/XML/1998/namespace".to_string());
    }
    let all = strings(namespaces)?;
    for pair in all.chunks(2) {
        if let [p, uri] = pair {
            if p == prefix {
                return Ok(uri.clone());
            }
        }
    }
    if prefix.is_empty() {
        return Ok(String::new());
    }
    Err(raise("XTDE0830", format!("the prefix '{prefix}' of '{lexical}' is not declared")))
}

// Declare on a built element the prefix its name `$lexical` was written with, for the namespace the element is in.
#[xpath_fn("fn:xmlcraft-xslt-declare($element as node(), $lexical as xs:string) as node()")]
fn xmlcraft_xslt_declare(interpreter: &mut Interpreter, element: xot::Node, lexical: &str) -> xot::Node {
    let prefix = lexical.trim().split_once(':').map_or("", |(p, _)| p);
    let xot = interpreter.xot_mut();
    if let Some(name) = xot.element(element).map(|e| e.name()) {
        let namespace = xot.namespace_for_name(name);
        if namespace != xot.no_namespace() && !matches!(prefix, "xml" | "xmlns") {
            let prefix = xot.add_prefix(prefix);
            xot.namespaces_mut(element).insert(prefix, namespace);
        }
    }
    element
}

// Whether the error `$code` is one of `$names`: `*`, or `{namespace}local` with `*` for either part.
#[xpath_fn("fn:xmlcraft-xslt-error-matches($code as xs:QName, $names as item()*) as xs:boolean")]
fn xmlcraft_xslt_error_matches(code: xot::xmlname::OwnedName, names: &sequence::Sequence) -> error::Result<bool> {
    Ok(strings(names)?.iter().any(|name| {
        name == "*"
            || name.strip_prefix('{').and_then(|rest| rest.split_once('}')).is_some_and(|(namespace, local)| {
                (namespace == "*" || namespace == code.namespace()) && (local == "*" || local == code.local_name())
            })
    }))
}

/// The compiled function number `k` of the stylesheet.
pub(super) fn compiled(interpreter: &Interpreter, k: usize) -> error::Result<function::Function> {
    interpreter.xslt.templates.get(k).cloned().ok_or(error::Error::XPTY0004)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(xmlcraft_xslt_declare),
        wrap_xpath_fn!(xmlcraft_xslt_error_matches),
        wrap_xpath_fn!(xmlcraft_xslt_result_document),
        wrap_xpath_fn!(xmlcraft_xslt_install),
        wrap_xpath_fn!(xmlcraft_xslt_global),
        wrap_xpath_fn!(xmlcraft_xslt_template),
        wrap_xpath_fn!(xmlcraft_xslt_push),
        wrap_xpath_fn!(xmlcraft_xslt_pop),
        wrap_xpath_fn!(xmlcraft_xslt_has_param),
        wrap_xpath_fn!(xmlcraft_xslt_param),
        wrap_xpath_fn!(xmlcraft_xslt_has_external),
        wrap_xpath_fn!(xmlcraft_xslt_external),
        wrap_xpath_fn!(xmlcraft_xslt_error),
        wrap_xpath_fn!(xmlcraft_xslt_message),
        wrap_xpath_fn!(xmlcraft_xslt_sort),
        wrap_xpath_fn!(xmlcraft_xslt_qname_local),
        wrap_xpath_fn!(xmlcraft_xslt_qname_prefix),
        wrap_xpath_fn!(xmlcraft_xslt_qname_ns),
    ]
    .into_iter()
    .chain(crate::library::xslt_tables::static_function_descriptions())
    .chain(crate::library::xslt_stylesheet::static_function_descriptions())
    .chain(crate::library::xslt_analyze::static_function_descriptions())
    .chain(crate::library::xslt_iterate::static_function_descriptions())
    .collect()
}
