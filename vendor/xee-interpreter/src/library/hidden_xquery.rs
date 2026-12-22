// XmlCraft patch: functions XmlCraft's XQuery compiler (`xmlcraft-xquery`) compiles to, not meant to be called by name.

use xee_xpath_macros::xpath_fn;
use xot::xmlname::NameStrInfo;

use crate::atomic;
use crate::error;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::wrap_xpath_fn;

/// Errors in this namespace are XmlCraft's limits (a step budget, a stopped run): `try`/`catch` does not catch them.
const LIMIT_NAMESPACE: &str = "http://xmlcraft.org/ns/limit";

// XQuery 3.1 §3.17 `try { body } catch … { … }`: run `$body` (a function of no arguments that shares the context of the `try`);
// when it raises a dynamic error, put the interpreter back as it was before the call and return `$handler($code, $description,
// $value)`. The handler picks the `catch` clause and raises the error again when none matches. (The error object of `fn:error`
// is not kept by the engine, so `$value` is empty.)
#[xpath_fn("fn:xmlcraft-try($body as function(*), $handler as function(*)) as item()*")]
fn xmlcraft_try(
    interpreter: &mut Interpreter,
    body: sequence::Item,
    handler: sequence::Item,
) -> error::Result<sequence::Sequence> {
    let body = body.to_function()?;
    let handler = handler.to_function()?;
    let checkpoint = interpreter.checkpoint();
    // (A stylesheet's own stacks, for `xsl:try`.)
    let xslt = interpreter.xslt.checkpoint();
    let results = interpreter.runnable().dynamic_context().result_count();
    let nested = interpreter.nested_calls;
    match interpreter.call_function_with_arguments(&body, &[]) {
        Ok(value) => Ok(value),
        Err(e) => {
            let qname = e.code_qname();
            // (The W3C codes get the `err` prefix, so that `$err:code` reads as the specifications write it.)
            let qname = if qname.namespace() == "http://www.w3.org/2005/xqt-errors" && qname.prefix().is_empty() {
                xot::xmlname::OwnedName::new(qname.local_name().to_string(), qname.namespace().to_string(), "err".to_string())
            } else {
                qname
            };
            if qname.namespace() == LIMIT_NAMESPACE || matches!(e, error::Error::StackOverflow) {
                return Err(e);
            }
            interpreter.restore(checkpoint);
            interpreter.xslt.restore(xslt);
            interpreter.runnable().dynamic_context().truncate_results(results);
            interpreter.nested_calls = nested;
            let description = e.message().to_string();
            let code: sequence::Sequence = atomic::Atomic::from(qname).into();
            let description: sequence::Sequence = atomic::Atomic::from(description).into();
            interpreter.call_function_with_arguments(
                &handler,
                &[code, description, sequence::Sequence::default()],
            )
        }
    }
}

// XmlCraft patch: a slot for one function of the host (XmlCraft's XQuery crate), called by `fn:xmlcraft-host($op, $args)` with
// the tree the run works on. XmlCraft's XQuery Update Facility uses it to copy nodes and to apply pending updates to copies
// (`copy … modify … return`); the semantics live in the host, not here.

/// A function of the host: the operation's name, its arguments (the members of the array `fn:xmlcraft-host` was given) and the
/// tree, which it may change.
pub type XQueryHost =
    fn(&mut xot::Xot, &str, Vec<sequence::Sequence>) -> error::Result<sequence::Sequence>;

static HOST: std::sync::OnceLock<XQueryHost> = std::sync::OnceLock::new();

/// Set the host's function (once: a later call changes nothing and returns false).
pub fn set_xquery_host(host: XQueryHost) -> bool {
    HOST.set(host).is_ok()
}

#[xpath_fn("fn:xmlcraft-host($op as xs:string, $args as array(*)) as item()*")]
fn xmlcraft_host(
    interpreter: &mut Interpreter,
    op: &str,
    args: crate::function::Array,
) -> error::Result<sequence::Sequence> {
    let Some(host) = HOST.get() else {
        return Err(error::Error::Application(Box::new(error::ApplicationError::new(
            xot::xmlname::OwnedName::new(
                "XMLC0002".to_string(),
                LIMIT_NAMESPACE.to_string(),
                String::new(),
            ),
            "the XQuery host function is not set".to_string(),
        ))));
    };
    let args: Vec<sequence::Sequence> = args.iter().cloned().collect();
    host(interpreter.xot_mut(), op, args)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![wrap_xpath_fn!(xmlcraft_try), wrap_xpath_fn!(xmlcraft_host)]
}
