// XmlCraft patch: `fn:transform` (XPath and XQuery Functions 3.1 §14.8.4). The options are read here; the transformation itself
// is run by the embedder (XmlCraft's query crate), which has the XSLT compiler and reads the files.

use std::sync::OnceLock;

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xot::xmlname::{NameStrInfo, OwnedName};

use crate::atomic;
use crate::context::TextResourcesRef;
use crate::error;
use crate::function::{Map, StaticFunctionDescription};
use crate::interpreter::Interpreter;
use crate::library::xslt_runtime::raise;
use crate::sequence;
use crate::wrap_xpath_fn;

/// Where the stylesheet of a `fn:transform` is.
#[derive(Debug, Clone)]
pub enum TransformStylesheet {
    Location(String),
    Text(String),
    Node(xot::Node),
}

/// How the results are wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformDelivery {
    Document,
    Serialized,
    Raw,
}

/// One `fn:transform`.
#[derive(Debug, Clone)]
pub struct TransformRequest {
    pub stylesheet: TransformStylesheet,
    pub source: xot::Node,
    pub delivery: TransformDelivery,
    pub params: Vec<(OwnedName, sequence::Sequence)>,
    /// The serialization parameters given, by name.
    pub serialization: Vec<(String, String)>,
    /// The location of the XSLT module that called, when one did.
    pub base: String,
}

/// What the embedder's run gave, already in the form asked for.
#[derive(Debug, Clone, Default)]
pub struct TransformOutcome {
    pub output: sequence::Sequence,
    /// The results of `xsl:result-document`, by `href`.
    pub documents: Vec<(String, sequence::Sequence)>,
    pub messages: Vec<String>,
}

pub type TransformHost = fn(&mut xot::Xot, TransformRequest, Option<TextResourcesRef>) -> error::Result<TransformOutcome>;

static HOST: OnceLock<TransformHost> = OnceLock::new();

/// Set the function that runs transformations (once: a later call changes nothing and returns false).
pub fn set_transform_host(host: TransformHost) -> bool {
    HOST.set(host).is_ok()
}

fn invalid(message: impl Into<String>) -> error::Error {
    raise("FOXT0002", message.into())
}

fn one(value: &sequence::Sequence, option: &str) -> error::Result<sequence::Item> {
    value.clone().one().map_err(|_| invalid(format!("fn:transform: {option} takes one value")))
}

fn text(value: &sequence::Sequence, option: &str) -> error::Result<String> {
    match one(value, option)? {
        sequence::Item::Atomic(atomic) => Ok(atomic.string_value()),
        _ => Err(invalid(format!("fn:transform: {option} is a string"))),
    }
}

fn request(options: &Map, base: String) -> error::Result<TransformRequest> {
    let mut stylesheets = Vec::new();
    let mut source = None;
    let mut delivery = TransformDelivery::Document;
    let mut params = Vec::new();
    let mut serialization = Vec::new();
    for (key, value) in options.entries() {
        let option = key.string_value();
        match option.as_str() {
            "stylesheet-location" => stylesheets.push(TransformStylesheet::Location(text(value, &option)?)),
            "stylesheet-text" => stylesheets.push(TransformStylesheet::Text(text(value, &option)?)),
            "stylesheet-node" => stylesheets.push(TransformStylesheet::Node(one(value, &option)?.to_node()?)),
            "source-node" => source = Some(one(value, &option)?.to_node()?),
            "delivery-format" => {
                delivery = match text(value, &option)?.as_str() {
                    "document" => TransformDelivery::Document,
                    "serialized" => TransformDelivery::Serialized,
                    "raw" => TransformDelivery::Raw,
                    other => return Err(invalid(format!("fn:transform: there is no delivery-format '{other}'"))),
                };
            }
            "stylesheet-params" => {
                for (name, value) in one(value, &option)?.to_map()?.entries() {
                    let atomic::Atomic::QName(name) = name else {
                        return Err(invalid("fn:transform: the keys of stylesheet-params are QNames"));
                    };
                    let name = OwnedName::new(name.local_name().to_string(), name.namespace().to_string(), String::new());
                    params.push((name, value.clone()));
                }
            }
            "serialization-params" => {
                for (name, value) in one(value, &option)?.to_map()?.entries() {
                    let value = match one(value, &option)? {
                        sequence::Item::Atomic(atomic::Atomic::Boolean(b)) => if b { "yes" } else { "no" }.to_string(),
                        sequence::Item::Atomic(atomic) => atomic.string_value(),
                        _ => return Err(invalid("fn:transform: a serialization parameter is a string or a boolean")),
                    };
                    serialization.push((name.string_value(), value));
                }
            }
            // Without effect here.
            "vendor-options" | "cache" | "enable-messages" | "enable-assertions" | "enable-trace" | "xslt-version" => {}
            other => return Err(invalid(format!("fn:transform: the option '{other}' is not implemented"))),
        }
    }
    let (Some(stylesheet), None) = (stylesheets.pop(), stylesheets.pop()) else {
        return Err(invalid("fn:transform takes one of stylesheet-location, stylesheet-text and stylesheet-node"));
    };
    let Some(source) = source else {
        return Err(invalid("fn:transform needs source-node (initial templates and functions are not implemented)"));
    };
    Ok(TransformRequest { stylesheet, source, delivery, params, serialization, base })
}

fn run(interpreter: &mut Interpreter, options: &Map, base: String) -> error::Result<Map> {
    let request = request(options, base)?;
    let allowed = !interpreter.runnable().dynamic_context().no_transforms;
    let Some(host) = HOST.get().filter(|_| allowed) else {
        return Err(raise("FOXT0001", "fn:transform: there is no XSLT processor here".to_string()));
    };
    let files = interpreter.runnable().dynamic_context().text_resources.clone();
    let outcome = host(interpreter.xot_mut(), request, files)?;
    for message in outcome.messages {
        interpreter.runnable().dynamic_context().add_message(message);
    }
    let mut entries = Vec::new();
    if !outcome.output.is_empty() || outcome.documents.is_empty() {
        entries.push((atomic::Atomic::from("output".to_string()), outcome.output));
    }
    for (href, value) in outcome.documents {
        entries.push((atomic::Atomic::from(href), value));
    }
    Map::new(entries)
}

#[xpath_fn("fn:transform($options as map(*)) as map(*)")]
fn transform(interpreter: &mut Interpreter, options: Map) -> error::Result<Map> {
    run(interpreter, &options, String::new())
}

// The same, called from a stylesheet: relative locations are read from the module `$module` that calls.
#[xpath_fn("fn:xmlcraft-xslt-transform($options as map(*), $module as xs:integer) as map(*)")]
fn xmlcraft_xslt_transform(interpreter: &mut Interpreter, options: Map, module: IBig) -> error::Result<Map> {
    let base = crate::library::xslt_stylesheet::module_location(interpreter, &module)?;
    run(interpreter, &options, base)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![wrap_xpath_fn!(transform), wrap_xpath_fn!(xmlcraft_xslt_transform)]
}
