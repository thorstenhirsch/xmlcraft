//! The RELAX NG schema of a document, compiled in the background so that completion and Entry Helpers have it when asked.
//!
//! As for an XML Schema (see [`crate::xsd_schemas`]), it is asked for when the schema the document names, the place the document is
//! at, or the documents that are open change, and the answer says which request it is for.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use xmlcraft_resolve::{Consulted, normalized};
use xmlcraft_text::Buffer;

use crate::validation::{OpenDocuments, ResolverFactory};
use crate::worker::Worker;

/// The compiled schema.
pub type RngSchema = xmlcraft_relaxng::Schema;

/// The schema that helps with a document that names none, by the namespace of its root element: one that ships with the app. It is
/// for what is offered only; the document is not validated against a schema it does not name.
pub fn implicit_schema(namespace: &str) -> Option<&'static str> {
    match namespace {
        "http://docbook.org/ns/docbook" => Some("bundled:/docbook/docbook.rng"),
        "urn:oasis:names:tc:opendocument:xmlns:office:1.0" => Some("bundled:/opendocument/OpenDocument-v1.3-schema.rng"),
        "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" => Some("bundled:/opendocument/OpenDocument-v1.3-manifest-schema.rng"),
        _ => None,
    }
}

/// What came of a request to compile a schema.
#[derive(Clone)]
pub struct RngAnswer {
    /// Which request this answers ([`rng_key`]).
    pub key: u64,
    /// The schema, or why there is none.
    pub schema: Result<Arc<RngSchema>, String>,
    /// The files that were read, or looked for, to make it.
    pub consulted: Vec<Consulted>,
}

/// A number for a request, on the terms of [`crate::xsd_schemas::xsd_key`].
pub fn rng_key(href: &str, compact: bool, path: Option<&Path>, open: &[(String, u64)]) -> u64 {
    let mut hasher = DefaultHasher::new();
    href.hash(&mut hasher);
    compact.hash(&mut hasher);
    path.hash(&mut hasher);
    for (location, version) in open {
        normalized(location).hash(&mut hasher);
        version.hash(&mut hasher);
    }
    hasher.finish()
}

struct Request {
    key: u64,
    href: String,
    compact: bool,
    location: String,
    open: Vec<(String, Buffer)>,
}

/// Compiles schemas on a worker thread. `submit` returns at once; `poll` collects what has finished.
pub struct RngSchemas {
    worker: Worker<Request, RngAnswer>,
}

impl RngSchemas {
    /// A compiler whose requests find schema documents with the resolvers `resolvers` makes.
    pub fn new(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::new("rng-schema", move |request| run(&resolvers, request)) }
    }

    /// A compiler with no thread (what the web does, and handy for tests).
    pub fn inline(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::inline(move |request| run(&resolvers, request)) }
    }

    /// Called whenever a result is ready.
    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    /// Ask for the schema `href` (of the document with this id, saved at `path` if it is) as the request `key`. A request that has
    /// not started is replaced by a newer one for the same document.
    pub fn submit(&self, document: u64, key: u64, href: String, compact: bool, path: Option<&Path>, open: Vec<(String, Buffer)>) {
        let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.worker.submit(document, Request { key, href, compact, location, open });
    }

    /// The answers that arrived since the last call, oldest first.
    pub fn poll(&self) -> Vec<(u64, RngAnswer)> {
        self.worker.poll()
    }
}

fn run(resolvers: &ResolverFactory, request: Request) -> RngAnswer {
    let key = request.key;
    let compiled = crate::guard(|| {
        let resolver = resolvers(Arc::new(OpenDocuments::new(request.open)));
        let schema = crate::relaxng::schema(&request.href, request.compact, &request.location, &resolver).map(Arc::new);
        (schema, resolver.consulted())
    });
    let (schema, consulted) = compiled.unwrap_or_else(|message| {
        log::error!("compiling a RELAX NG schema failed: {message}");
        (Err("reading the schema failed; this is a bug".to_owned()), Vec::new())
    });
    RngAnswer { key, schema, consulted }
}

#[cfg(test)]
mod tests {
    use xmlcraft_resolve::{Buffers, Environment, FileAccess, FixedClock, Policy, Resolver};

    use super::*;

    struct NoFiles;

    impl FileAccess for NoFiles {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("{path}: no such file"))
        }
    }

    fn resolvers() -> ResolverFactory {
        Arc::new(|buffers: Arc<dyn Buffers>| {
            let env = Environment { buffers, files: Arc::new(NoFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
        })
    }

    #[test]
    fn the_schemas_that_ship_for_a_namespace_compile_from_the_bundle_alone() {
        let namespaces = [
            "http://docbook.org/ns/docbook",
            "urn:oasis:names:tc:opendocument:xmlns:office:1.0",
            "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0",
        ];
        let schemas = RngSchemas::inline(resolvers());
        for (document, namespace) in namespaces.iter().enumerate() {
            let href = implicit_schema(namespace).expect("one ships");
            schemas.submit(document as u64, 1, href.to_owned(), false, None, Vec::new());
        }
        let answers = schemas.poll();
        assert_eq!(answers.len(), namespaces.len());
        for (document, answer) in answers {
            assert!(answer.schema.is_ok(), "{}: {:?}", namespaces[document as usize], answer.schema.err());
        }
        assert_eq!(implicit_schema("urn:a"), None);
    }
}
