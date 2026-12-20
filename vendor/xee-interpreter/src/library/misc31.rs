//! XmlCraft patch: `fn:nilled`, `fn:default-language` and `fn:collation-key` (F&O 3.1 §2.2, §16.2.4, §5.3.6), written from the
//! specification.

use xee_xpath_macros::xpath_fn;

use crate::atomic::Atomic;
use crate::atomic::{BinaryType, StringType};
use crate::context::DynamicContext;
use crate::error;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::string::Collation;
use crate::wrap_xpath_fn;

/// The engine's trees are untyped (never validated), so no element is nilled; a node that is not an element has no nilled
/// property.
#[xpath_fn("fn:nilled($arg as node()?) as xs:boolean?", context_first)]
fn nilled(interpreter: &Interpreter, arg: Option<xot::Node>) -> Option<bool> {
    arg.filter(|n| interpreter.xot().is_element(*n))
        .map(|_| false)
}

/// The language the formatting functions write: English (the only one they have).
#[xpath_fn("fn:default-language() as xs:language")]
fn default_language() -> Atomic {
    Atomic::String(StringType::Language, "en".into())
}

/// A key that compares as the strings do under the collation: their UTF-8 bytes for the codepoint collation (UTF-8 keeps code
/// point order), the ASCII-lowercased bytes for the HTML ASCII case-insensitive one. The Unicode Collation Algorithm collations
/// have no keys here (FOCH0004, as the specification allows).
#[xpath_fn(
    "fn:collation-key($key as xs:string, $collation as xs:string) as xs:base64Binary",
    collation
)]
fn collation_key(context: &DynamicContext, key: &str, collation: &str) -> error::Result<Atomic> {
    let collation = context
        .static_context()
        .resolve_collation_str(Some(collation))?;
    let bytes: Vec<u8> = match collation.as_ref() {
        Collation::CodePoint => key.as_bytes().to_vec(),
        Collation::HtmlAscii => key.to_ascii_lowercase().into_bytes(),
        Collation::Uca(_) => return Err(error::Error::FOCH0004),
    };
    crate::limits::string(bytes.len())?;
    Ok(Atomic::Binary(BinaryType::Base64, bytes.into()))
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(nilled),
        wrap_xpath_fn!(default_language),
        wrap_xpath_fn!(collation_key),
    ]
}
