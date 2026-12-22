//! The run behind `fn:transform` (XPath and XQuery Functions 3.1 §14.8.4): the engine reads the options and calls here, where
//! the XSLT compiler is. Files are read as the calling run reads them, what is built counts against its budget, and calls are
//! limited in number and depth.

use std::cell::Cell;
use std::rc::Rc;

use xee_interpreter::context::{DynamicContextBuilder, ResultDocument, TextResources, TextResourcesRef, Variables};
use xee_interpreter::error;
use xee_interpreter::library::hidden_transform::{TransformDelivery, TransformOutcome, TransformRequest, TransformStylesheet, set_transform_host};
use xee_interpreter::sequence::{Item, Sequence};
use xot::Xot;

use crate::xslt::{MAX_OUTPUT_BYTES, compile_loaded, load_with};
use crate::xslt_output::{Declared, serialize};

/// The most calls inside one another.
const MAX_DEPTH: u32 = 4;
/// The most calls of one outermost call, its own and those inside it (each compiles a stylesheet).
const MAX_CALLS: u32 = 200;

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static CALLS: Cell<u32> = const { Cell::new(0) };
}

/// Make `fn:transform` run here.
pub fn register_transform() {
    set_transform_host(host);
}

fn failed(code: &str, message: String) -> error::Error {
    error::Error::Application(Box::new(error::ApplicationError::new(
        xot::xmlname::OwnedName::new(code.to_owned(), "http://www.w3.org/2005/xqt-errors".to_owned(), "err".to_owned()),
        message,
    )))
}

fn host(xot: &mut Xot, request: TransformRequest, files: Option<TextResourcesRef>) -> error::Result<TransformOutcome> {
    let depth = DEPTH.get();
    if depth == 0 {
        CALLS.set(0);
    }
    let calls = CALLS.get().saturating_add(1);
    CALLS.set(calls);
    if depth >= MAX_DEPTH || calls > MAX_CALLS {
        return Err(failed("FOXT0003", format!("fn:transform is called more than {MAX_CALLS} times or {MAX_DEPTH} deep")));
    }
    DEPTH.set(depth + 1);
    let outcome = run(xot, request, files);
    DEPTH.set(depth);
    outcome
}

/// The stylesheet's text and location.
fn stylesheet(xot: &mut Xot, request: &TransformRequest, files: Option<&TextResourcesRef>) -> error::Result<(String, String)> {
    let unreadable = |why: String| failed("FOXT0002", format!("fn:transform: the stylesheet cannot be read: {why}"));
    match &request.stylesheet {
        TransformStylesheet::Text(text) => Ok((text.clone(), request.base.clone())),
        TransformStylesheet::Location(href) => {
            let files = files.ok_or_else(|| unreadable("no files are read here".to_owned()))?;
            let (location, text) = files.0.document(href, &request.base).map_err(unreadable)?;
            Ok((text, location))
        }
        TransformStylesheet::Node(node) => {
            let location = files.and_then(|f| f.0.location(*node)).unwrap_or_else(|| request.base.clone());
            let text = xee_interpreter::xml::keep_white_space(xot.to_string(*node).map_err(|e| unreadable(e.to_string()))?);
            Ok((text, location))
        }
    }
}

/// The calling run's files, with the white space of what is read stripped as the called stylesheet says.
struct CalledFiles {
    outer: Option<TextResourcesRef>,
    declared: Declared,
}

impl TextResources for CalledFiles {
    fn read(&self, href: &str) -> Result<Vec<u8>, String> {
        match &self.outer {
            Some(files) => files.0.read(href),
            None => Err("no files are read here".to_owned()),
        }
    }

    fn document(&self, href: &str, base: &str) -> Result<(String, String), String> {
        match &self.outer {
            Some(files) => files.0.document(href, base),
            None => Err("no files are read here".to_owned()),
        }
    }

    fn prepare(&self, xot: &mut Xot, root: xot::Node) {
        self.declared.strip(xot, root);
    }
}

fn run(xot: &mut Xot, request: TransformRequest, files: Option<TextResourcesRef>) -> error::Result<TransformOutcome> {
    let (text, location) = stylesheet(xot, &request, files.as_ref())?;
    let cannot = |message: String| failed("FOXT0003", format!("fn:transform: {message}"));
    let mut read = |href: &str, base: &str| match &files {
        Some(files) => files.0.document(href, base),
        None => Err("no files are read here".to_owned()),
    };
    let loaded = load_with(&text, &location, files.is_some(), &mut read).map_err(|e| cannot(e.message))?;
    let compiled = compile_loaded(loaded, false).map_err(|e| cannot(e.message))?;
    let declared = compiled.declared;

    // (The source is a whole document; a copy of it where white space is stripped, so that the caller's is left as it is.)
    let source = match xot.parent(request.source) {
        Some(parent) if xot.is_document(parent) => parent,
        None if xot.is_document(request.source) => request.source,
        _ => return Err(failed("FOXT0002", "fn:transform: source-node is a document (other nodes are not implemented)".to_owned())),
    };
    let source = if declared.strips() {
        xee_interpreter::limits::count_copy(xot, source)?;
        let copy = xot.clone_node(source);
        declared.strip(xot, copy);
        copy
    } else {
        source
    };

    let mut documents = xee_interpreter::xml::Documents::new();
    let handle = documents.add_root(None, source).map_err(|_| cannot("the source document cannot be used".to_owned()))?;
    let context_node = documents.get_node_by_handle(handle).ok_or_else(|| cannot("the source document cannot be used".to_owned()))?;
    let mut builder: DynamicContextBuilder = compiled.program.dynamic_context_builder();
    builder.context_node(context_node);
    builder.documents(documents);
    builder.text_resources(Rc::new(CalledFiles { outer: files.clone(), declared: declared.clone() }));
    let mut variables = Variables::default();
    for (name, value) in &request.params {
        variables.insert(name.clone(), value.clone());
    }
    builder.variables(variables);
    let context = builder.build();
    let sequence = compiled.program.runnable(&context).many(xot).map_err(|e| e.error)?;
    let (messages, _) = context.messages();

    // What the principal result is written with: the stylesheet's output, what its result-document without `href` said, then
    // what the caller says.
    let results = context.result_documents();
    let mut principal = results.iter().rev().find(|r| r.href.is_empty()).cloned().unwrap_or_else(|| ResultDocument {
        href: String::new(),
        format: String::new(),
        params: Vec::new(),
        namespaces: Vec::new(),
        items: Sequence::default(),
    });
    principal.params.extend(request.serialization.iter().cloned());
    let principal = declared.result_output(&principal).map_err(|e| cannot(e.message))?;
    let mut left = MAX_OUTPUT_BYTES;
    let mut deliver = |xot: &mut Xot, items: &Sequence, output: &crate::xslt_output::Output| -> error::Result<Sequence> {
        match request.delivery {
            TransformDelivery::Raw => Ok(items.clone()),
            TransformDelivery::Document if items.is_empty() => Ok(Sequence::default()),
            TransformDelivery::Document => {
                let node = items.normalize(output.item_separator.as_deref().unwrap_or(" "), xot)?;
                Ok(Sequence::from(Item::Node(node)))
            }
            TransformDelivery::Serialized => {
                let (text, _) = serialize(items, xot, output, left).map_err(|e| cannot(e.message))?;
                left = left.saturating_sub(text.len());
                Ok(Sequence::from(Item::from(text)))
            }
        }
    };
    let output = deliver(xot, &sequence, &principal)?;
    let mut documents = Vec::new();
    for result in results.iter().filter(|r| !r.href.is_empty()) {
        let format = declared.result_output(result).map_err(|e| cannot(e.message))?;
        documents.push((result.href.clone(), deliver(xot, &result.items, &format)?));
    }
    Ok(TransformOutcome { output, documents, messages })
}
