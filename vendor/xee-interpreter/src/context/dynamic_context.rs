use ahash::{AHashMap, HashMap};
use iri_string::types::{IriStr, IriString};
use std::fmt::Debug;

use crate::function::{self, Function};
use crate::{error::Error, interpreter::Program};
use crate::{interpreter, sequence};

use super::{DocumentsRef, StaticContext};

/// A map of variables
///
/// These are variables to be passed into an XPath evaluation.
///
/// The key is the name of a variable, and the value is an item.
pub type Variables = AHashMap<xot::xmlname::OwnedName, sequence::Sequence>;

// a dynamic context is created for each xpath evaluation
#[derive(Debug)]
pub struct DynamicContext<'a> {
    // we keep a reference to the program
    program: &'a Program,

    /// An optional context item
    context_item: Option<sequence::Item>,
    // we want to mutate documents during evaluation, and this happens in
    // multiple spots. We use RefCell to manage that during runtime so we don't
    // need to make the whole thing immutable.
    documents: DocumentsRef,
    variables: Variables,
    // TODO: we want to be able to control the creation of this outside,
    // as it needs to be the same for all evalutions of XSLT I believe
    current_datetime: chrono::DateTime<chrono::offset::FixedOffset>,
    // default collection
    default_collection: Option<sequence::Sequence>,
    // collections
    collections: HashMap<IriString, sequence::Sequence>,
    // default uri collection
    default_uri_collection: Option<sequence::Sequence>,
    // uri collections
    uri_collections: HashMap<IriString, sequence::Sequence>,
    // environment variables
    environment_variables: HashMap<String, String>,
    // XmlCraft patch: where unparsed-text and json-doc read from.
    pub(crate) text_resources: Option<super::TextResourcesRef>,
    // XmlCraft patch: the messages of `xsl:message` (XSLT), kept for the embedder: at most `MAX_MESSAGES`, and how many more.
    pub(crate) messages: std::cell::RefCell<(Vec<String>, usize)>,
    // XmlCraft patch: what `xsl:result-document` wrote, for the embedder.
    pub(crate) results: std::cell::RefCell<Vec<ResultDocument>>,
    // XmlCraft patch: `fn:transform` is refused.
    pub(crate) no_transforms: bool,
}

/// XmlCraft patch: one `xsl:result-document` of a run. Nothing is written by the engine: the embedder serializes it.
#[derive(Debug, Clone)]
pub struct ResultDocument {
    /// Where the stylesheet wants it, as written; empty for the principal result (then `items` is empty: the content is in it).
    pub href: String,
    /// The name of the output definition it asks for, as written; empty for none.
    pub format: String,
    /// The serialization attributes it has, by name.
    pub params: Vec<(String, String)>,
    /// The prefixes `format` and `params` are written with.
    pub namespaces: Vec<(String, String)>,
    pub items: sequence::Sequence,
}

/// XmlCraft patch: the most `xsl:result-document` results of a run.
pub const MAX_RESULT_DOCUMENTS: usize = 1000;

/// XmlCraft patch: the most `xsl:message` messages a run keeps (the rest are counted).
pub const MAX_MESSAGES: usize = 1000;
/// XmlCraft patch: the most bytes of one kept message.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

impl<'a> DynamicContext<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        program: &'a Program,
        context_item: Option<sequence::Item>,
        documents: DocumentsRef,
        variables: Variables,
        current_datetime: chrono::DateTime<chrono::offset::FixedOffset>,
        default_collection: Option<sequence::Sequence>,
        collections: HashMap<IriString, sequence::Sequence>,
        default_uri_collection: Option<sequence::Sequence>,
        uri_collections: HashMap<IriString, sequence::Sequence>,
        environment_variables: HashMap<String, String>,
    ) -> Self {
        Self {
            program,
            context_item,
            documents,
            variables,
            current_datetime,
            default_collection,
            collections,
            default_uri_collection,
            uri_collections,
            environment_variables,
            text_resources: None,
            messages: std::cell::RefCell::new((Vec::new(), 0)),
            results: std::cell::RefCell::new(Vec::new()),
            no_transforms: false,
        }
    }

    /// XmlCraft patch: the messages `xsl:message` gave so far (at most [`MAX_MESSAGES`], each cut at [`MAX_MESSAGE_BYTES`]), and how
    /// many more were not kept.
    pub fn messages(&self) -> (Vec<String>, usize) {
        self.messages.try_borrow().map(|m| m.clone()).unwrap_or_default()
    }

    /// XmlCraft patch: the results `xsl:result-document` gave, in order.
    pub fn result_documents(&self) -> Vec<ResultDocument> {
        self.results.try_borrow().map(|r| r.clone()).unwrap_or_default()
    }

    /// XmlCraft patch: how many there are, and going back to that many (`xsl:try` undoes what its content wrote).
    pub(crate) fn result_count(&self) -> usize {
        self.results.try_borrow().map(|r| r.len()).unwrap_or_default()
    }

    pub(crate) fn truncate_results(&self, len: usize) {
        if let Ok(mut results) = self.results.try_borrow_mut() {
            results.truncate(len);
        }
    }

    /// XmlCraft patch: keep one result. The error code and message when it cannot be kept.
    pub(crate) fn add_result(&self, result: ResultDocument) -> Result<(), (&'static str, String)> {
        let Ok(mut results) = self.results.try_borrow_mut() else { return Ok(()) };
        if !result.href.is_empty() && results.iter().any(|other| other.href == result.href) {
            return Err(("XTDE1490", format!("two xsl:result-document instructions write '{}'", result.href)));
        }
        if results.len() >= MAX_RESULT_DOCUMENTS {
            return Err(("XTDE1490", format!("more than {MAX_RESULT_DOCUMENTS} xsl:result-document instructions ran")));
        }
        results.push(result);
        Ok(())
    }

    pub(crate) fn add_message(&self, mut text: String) {
        let Ok(mut messages) = self.messages.try_borrow_mut() else { return };
        if messages.0.len() >= MAX_MESSAGES {
            messages.1 = messages.1.saturating_add(1);
            return;
        }
        if text.len() > MAX_MESSAGE_BYTES {
            let mut end = MAX_MESSAGE_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        messages.0.push(text);
    }

    /// XmlCraft patch: read a text resource through the embedder (`None`: there is nothing to read with).
    pub fn text_resource(&self, href: &str) -> Option<Result<Vec<u8>, String>> {
        self.text_resources.as_ref().map(|r| r.0.read(href))
    }

    /// The static context of the program.
    pub fn static_context(&self) -> &StaticContext {
        self.program.static_context()
    }

    /// Access the context item, if any.
    pub fn context_item(&self) -> Option<&sequence::Item> {
        self.context_item.as_ref()
    }

    /// The documents in this context.
    pub fn documents(&self) -> DocumentsRef {
        self.documents.clone()
    }

    /// The variables in this context.
    pub fn variables(&self) -> &Variables {
        &self.variables
    }

    /// Access the default collection
    pub fn default_collection(&self) -> Option<&sequence::Sequence> {
        self.default_collection.as_ref()
    }

    /// Access a collection by URI
    pub fn collection(&self, uri: &IriStr) -> Option<&sequence::Sequence> {
        self.collections.get(uri)
    }

    /// Access the default URI collection
    pub fn default_uri_collection(&self) -> Option<&sequence::Sequence> {
        self.default_uri_collection.as_ref()
    }

    /// Access a URI collection by URI
    ///
    /// Note that the URI does not have to be a proper URI as the specification
    /// defines it as an xs:string
    pub fn uri_collection(&self, uri: &IriStr) -> Option<&sequence::Sequence> {
        self.uri_collections.get(uri)
    }

    /// Access an environment variable by name
    pub fn environment_variable(&self, name: &str) -> Option<&str> {
        self.environment_variables.get(name).map(String::as_str)
    }

    /// Access all environment variable names
    pub fn environment_variable_names(&self) -> impl Iterator<Item = &str> {
        self.environment_variables.keys().map(String::as_str)
    }

    pub(crate) fn arguments(&self) -> Result<Vec<sequence::Sequence>, Error> {
        let mut arguments = Vec::new();
        for variable_name in self.static_context().variable_names() {
            let items = self.variables.get(variable_name).ok_or(Error::XPDY0002)?;
            arguments.push(items.clone());
        }
        Ok(arguments)
    }

    fn create_current_datetime() -> chrono::DateTime<chrono::offset::FixedOffset> {
        chrono::offset::Local::now().into()
    }

    pub(crate) fn current_datetime(&self) -> chrono::DateTime<chrono::offset::FixedOffset> {
        self.current_datetime
    }

    pub fn implicit_timezone(&self) -> chrono::FixedOffset {
        self.current_datetime.timezone()
    }

    /// Access information about a Function.
    pub fn function_info<'b>(&self, function: &'b Function) -> interpreter::FunctionInfo<'a, 'b> {
        self.program.function_info(function)
    }

    pub(crate) fn static_function_by_id(
        &self,
        id: function::StaticFunctionId,
    ) -> &function::StaticFunction {
        self.program.static_context().function_by_id(id)
    }

    pub(crate) fn inline_function_by_id(
        &self,
        id: function::InlineFunctionId,
    ) -> &function::InlineFunction {
        self.program.inline_function(id)
    }
}
