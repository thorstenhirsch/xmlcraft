//! The schema behind a document, as it is written: what the schema diagram and the schema documentation show.
//!
//! An XML Schema document is its own schema. For any other XML document it is the one the document names (or one that is chosen, or
//! the one the catalogs and the bundle know for its root element's namespace), found with the resolver the app uses for validation,
//! so open documents are read as they are being edited and nothing is downloaded unasked.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use xmlcraft_resolve::{Consulted, Resolver, normalized};
use xmlcraft_schema_view::{ComponentId, SchemaSet, ViewState, default_roots};
use xmlcraft_syntax::{Severity, SyntaxKind, SyntaxNode, parse};
use xmlcraft_text::Buffer;
use xmlcraft_validate::{SchemaHint, hinted_documents, root_namespace, schema_hints};
use xmlcraft_xsd::model::QName;
use xmlcraft_xsd::{Documents, ResolvingLoader, XSD_NAMESPACE, dom, load};

use crate::analysis::MAX_ANALYSED_BYTES;
use crate::validation::{OpenDocuments, ResolverFactory, implicit_schema};
use crate::worker::Worker;

/// The most problems of a schema that are kept.
const MAX_PROBLEMS: usize = 100;

/// A schema, as it is written.
#[derive(Debug)]
pub struct SchemaModel {
    pub set: SchemaSet,
    /// Where each schema document is (empty for a text with no location), by the index a place of a diagram gives.
    pub locations: Vec<String>,
    /// The text of each schema document, by the same index.
    pub texts: Vec<Arc<str>>,
    /// What is wrong with the schema documents, with the file.
    pub problems: Vec<String>,
    /// The document that was asked about is the schema (rather than a document that names one).
    pub own: bool,
}

/// Whether the document `root` is an XML Schema.
pub fn is_schema_document(root: &SyntaxNode) -> bool {
    let tree = root_element_name(root);
    tree.is_some_and(|name| name.local == "schema" && name.namespace.as_deref() == Some(XSD_NAMESPACE))
}

/// The expanded name of the root element.
pub fn root_element_name(root: &SyntaxNode) -> Option<QName> {
    let element = root.children().find(|c| c.kind() == SyntaxKind::Element)?;
    let written = element
        .children()
        .find(|c| c.kind() == SyntaxKind::StartTag)?
        .children_with_tokens()
        .filter_map(|c| c.into_token())
        .find(|t| t.kind() == SyntaxKind::Name)?;
    let local = written.text().rsplit(':').next().unwrap_or_default().to_owned();
    Some(QName { namespace: root_namespace(root), local })
}

const NO_SCHEMA: &str = "the document names no XML Schema: assign one (Assign Schema) or open the schema itself";

/// The schema of the document `text` at `location` (empty when it has none): the document itself when it is a schema and no
/// `explicit` one is given, else the schema `explicit` (a location relative to the document), else the one the document names.
pub fn load_model(text: &str, location: &str, explicit: Option<&str>, resolver: &Resolver) -> Result<SchemaModel, String> {
    if text.len() > MAX_ANALYSED_BYTES {
        return Err("the document is too large".to_owned());
    }
    let parsed = parse(text);
    let root = parsed.syntax();
    let mut loader = ResolvingLoader::new(resolver);
    let own = explicit.is_none() && is_schema_document(&root);
    let (documents, wrapper) = if own {
        (load(text, location, &mut loader), false)
    } else {
        let hints = hints_of(text, &root, explicit)?;
        let several = hints.len() > 1;
        // (A document that names nothing has its namespace looked up: when nothing is known for it, that is what is said.)
        let looked_up = explicit.is_none() && matches!(hints.as_slice(), [only] if only.location.is_empty());
        let documents = hinted_documents(&hints, location, &mut loader, None).map_err(|why| if looked_up { NO_SCHEMA.to_owned() } else { why })?;
        (documents, several)
    };
    model_of(documents, own.then_some(text), wrapper, &loader.read)
}

/// The schemas a document is described by.
fn hints_of(text: &str, root: &SyntaxNode, explicit: Option<&str>) -> Result<Vec<SchemaHint>, String> {
    if let Some(location) = explicit {
        return Ok(vec![SchemaHint { namespace: None, location: location.to_owned() }]);
    }
    let named = schema_hints(root);
    if !named.is_empty() {
        return Ok(named);
    }
    if root.children().any(|c| c.kind() == SyntaxKind::Doctype) {
        return Err("the document is described by a DTD; diagrams are drawn for XML Schemas".to_owned());
    }
    if let Some(bundled) = implicit_schema(text) {
        return Ok(vec![SchemaHint { namespace: root_namespace(root), location: bundled }]);
    }
    match root_namespace(root) {
        Some(namespace) => Ok(crate::xsd_schemas::implicit_hints(&namespace)),
        None => Err(NO_SCHEMA.to_owned()),
    }
}

/// The model of loaded documents. `own` is the text of the root document when it was not read by the loader; with `wrapper`, the
/// root document was made only to import the others.
fn model_of(documents: Documents, own: Option<&str>, wrapper: bool, read: &[(String, String)]) -> Result<SchemaModel, String> {
    let locations: Vec<String> = documents.list.iter().map(|d| d.location.clone()).collect();
    let texts: Vec<Arc<str>> = locations
        .iter()
        .enumerate()
        .map(|(index, location)| match own {
            Some(text) if index == 0 => Arc::from(text),
            _ => read.iter().find(|(l, _)| l == location).map_or_else(|| Arc::from(""), |(_, t)| Arc::from(t.as_str())),
        })
        .collect();
    let problems: Vec<String> = documents
        .diagnostics
        .iter()
        .filter(|d| d.diagnostic.severity() == Severity::Error)
        .take(MAX_PROBLEMS)
        .map(|d| match locations.get(d.source).filter(|l| !l.is_empty()) {
            Some(location) => format!("{location}: {}", d.diagnostic.message()),
            None => d.diagnostic.message(),
        })
        .collect();
    let mut set = SchemaSet::new(&documents);
    if wrapper {
        set.mark_wrapper();
    }
    if set.components().next().is_none() {
        let why = problems.first().cloned().unwrap_or_else(|| "it declares nothing".to_owned());
        return Err(format!("there is nothing to show of the schema: {why}"));
    }
    Ok(SchemaModel { set, locations, texts, problems, own: own.is_some() })
}

/// The names of the element of `text` at `offset` and of the elements around it, from the root: empty when the offset is in none.
pub fn element_path(text: &str, offset: usize) -> Vec<QName> {
    if text.len() > MAX_ANALYSED_BYTES {
        return Vec::new();
    }
    let tree = dom::build(&parse(text).syntax());
    let mut path = path_to(&tree, offset);
    if path.is_empty() {
        path.extend(tree.root());
    }
    path.into_iter().filter_map(|i| tree.elements.get(i)).map(|e| QName { namespace: e.namespace.clone(), local: e.local.clone() }).collect()
}

/// The elements from the root to the innermost one at `offset`: empty when the offset is in none.
pub(crate) fn path_to(tree: &dom::Dom, offset: usize) -> Vec<usize> {
    // The innermost element at the offset: the last one, in document order, whose range holds it.
    let mut at = tree.elements.iter().enumerate().rfind(|(_, e)| e.range.start <= offset && offset < e.range.end).map(|(i, _)| i);
    let mut path = Vec::new();
    while let Some(index) = at {
        path.push(index);
        at = tree.elements.get(index).and_then(|e| e.parent);
    }
    path.reverse();
    path
}

/// The component a diagram starts at when nothing else is chosen: the global element of a document's root element (`root`), else
/// the first of the schema's [`default_roots`].
pub fn starting_component(model: &SchemaModel, root: Option<&QName>) -> Option<ComponentId> {
    root.and_then(|name| model.set.find(xmlcraft_schema_view::Space::Element, name)).or_else(|| default_roots(&model.set, 1).into_iter().next())
}

/// The component of the document `document` of the model that is written around `offset`: the innermost global one.
pub fn component_at(model: &SchemaModel, document: usize, offset: usize) -> Option<ComponentId> {
    model
        .set
        .components()
        .filter(|(_, c)| c.document == document && c.span().start <= offset && offset < c.span().end)
        .min_by_key(|(_, c)| c.span().end.saturating_sub(c.span().start))
        .map(|(id, _)| id)
}

/// The path of elements `path` made visible in the diagram of `root`: the key of the node of the last one found.
pub fn reveal_path(model: &SchemaModel, root: ComponentId, state: &mut ViewState, path: &[QName]) -> Option<String> {
    xmlcraft_schema_view::reveal(&model.set, &[root], state, path)
}

/// What came of a request to load the schema of a document.
#[derive(Clone, Debug)]
pub struct ModelAnswer {
    /// Which request this answers ([`model_key`]).
    pub key: u64,
    pub model: Result<Arc<SchemaModel>, String>,
    /// The files that were read, or looked for.
    pub consulted: Vec<Consulted>,
}

/// A number for a request. `text_version` is the version of the document when it is the schema itself (else its text does not matter
/// beyond the schemas `hints` it names); `open` are the other open documents, which the schema may be made of.
pub fn model_key(
    text_version: Option<u64>,
    hints: &[(Option<String>, String)],
    explicit: Option<&str>,
    path: Option<&Path>,
    open: &[(String, u64)],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    text_version.hash(&mut hasher);
    hints.hash(&mut hasher);
    explicit.hash(&mut hasher);
    path.hash(&mut hasher);
    for (location, version) in open {
        normalized(location).hash(&mut hasher);
        version.hash(&mut hasher);
    }
    hasher.finish()
}

struct Request {
    key: u64,
    text: Buffer,
    location: String,
    explicit: Option<String>,
    open: Vec<(String, Buffer)>,
}

/// Loads schema models on a worker thread. `submit` returns at once; `poll` collects what has finished.
pub struct SchemaModels {
    worker: Worker<Request, ModelAnswer>,
}

impl SchemaModels {
    pub fn new(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::new("schema-view", move |request| run(&resolvers, request)) }
    }

    /// A loader with no thread (what the web does, and handy for tests).
    pub fn inline(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::inline(move |request| run(&resolvers, request)) }
    }

    /// Called whenever a result is ready.
    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    /// Ask for the model of the document `text` (the one with the id `document`, saved at `path` if it is) as the request `key`.
    pub fn submit(&self, document: u64, key: u64, text: &Buffer, path: Option<&Path>, explicit: Option<String>, open: Vec<(String, Buffer)>) {
        let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.worker.submit(document, Request { key, text: text.clone(), location, explicit, open });
    }

    /// The answers that arrived since the last call, oldest first.
    pub fn poll(&self) -> Vec<(u64, ModelAnswer)> {
        self.worker.poll()
    }
}

fn run(resolvers: &ResolverFactory, request: Request) -> ModelAnswer {
    let key = request.key;
    let loaded = crate::guard(|| {
        let resolver = resolvers(Arc::new(OpenDocuments::new(request.open)));
        let model = load_model(&request.text.text(), &request.location, request.explicit.as_deref(), &resolver);
        (model.map(Arc::new), resolver.consulted())
    });
    let (model, consulted) = loaded.unwrap_or_else(|message| {
        log::error!("loading a schema for the diagram failed: {message}");
        (Err("loading the schema failed; this is a bug".to_owned()), Vec::new())
    });
    ModelAnswer { key, model, consulted }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_to_the_element_at_the_caret_is_its_expanded_names() {
        let text = "<a:order xmlns:a='urn:o'><a:item><a:price/></a:item><note/></a:order>";
        let at = |needle: &str| text.find(needle).map_or(0, |i| i + 2);
        let names = |p: Vec<QName>| p.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(names(element_path(text, at("<a:price"))), ["{urn:o}order", "{urn:o}item", "{urn:o}price"]);
        assert_eq!(names(element_path(text, at("<note"))), ["{urn:o}order", "note"]);
        assert_eq!(names(element_path(text, 100_000)), ["{urn:o}order"]);
        assert!(element_path("", 0).is_empty());
        assert!(element_path("<<<", 1).is_empty());
    }

    #[test]
    fn a_schema_document_is_known_by_its_root() {
        let schema = parse("<x:schema xmlns:x='http://www.w3.org/2001/XMLSchema'/>");
        assert!(is_schema_document(&schema.syntax()));
        assert!(!is_schema_document(&parse("<schema/>").syntax()));
        assert!(!is_schema_document(&parse("").syntax()));
    }
}
