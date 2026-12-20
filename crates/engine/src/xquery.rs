//! Running an XQuery on a worker thread: what the Query tool's XQuery tab waits for, so that a long query never stops the window.
//! The run itself is [`xmlcraft_xquery::profile`] when a profile is asked for, otherwise [`xmlcraft_xquery::run`]: the query is
//! compiled once, and an updating one gives its changes as edits of the document's text (previewed before they are applied),
//! any other its result.
//!
//! **Library modules** (`import module`): a job's query finds them through the resolver ([`ResolverModules`]): the open documents
//! (as they are being edited), the catalogs (`uri` and `rewriteURI` entries; a namespace with no location hint is looked up among the
//! open documents and in the catalogs, never fetched), files, and the web only as the resolver allows it for grammars (AGENTS.md §4: XSLT imports and XQuery module
//! imports are read like the schemas a document names).

use std::sync::Arc;

use xmlcraft_resolve::{Budget, Request, Resolver};
use xmlcraft_text::Buffer;
use xmlcraft_xquery::{Limits, ModuleResolver, ModuleSource, Modules, Options, Outcome, QueryError, Ran, Update, XqueryProfile};

use crate::validation::{OpenDocuments, ResolverFactory};
use crate::worker::Worker;

/// Finds the library modules a query imports through a [`Resolver`]: each location hint relative to the importing module, and a
/// namespace with no hint that finds nothing in the catalogs.
///
/// `fn:unparsed-text` and `fn:json-doc` read through it too: a reference relative to the query, as a location hint is, with one
/// [`Budget`] for all the text resources of a run (a [`ResolverModules`] is made for each job).
pub struct ResolverModules {
    resolver: Resolver,
    text_budget: std::sync::Mutex<Budget>,
}

impl ResolverModules {
    pub fn new(resolver: Resolver) -> Self {
        Self { resolver, text_budget: std::sync::Mutex::new(Budget::default()) }
    }

    /// [`Options::modules`] for a query read through `resolver`.
    pub fn modules(resolver: Resolver) -> Modules {
        Modules(Arc::new(Self::new(resolver)))
    }
}

/// The text of a module file: UTF-8 (a byte order mark is left out). Another encoding is refused, not guessed.
fn module_text(bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".to_owned())?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

impl ModuleResolver for ResolverModules {
    fn resolve(&self, namespace: &str, at: &[String], base: &str) -> Result<Vec<ModuleSource>, String> {
        resolve_modules(&self.resolver, namespace, at, base)
    }

    fn text(&self, href: &str, base: &str) -> Result<Vec<u8>, String> {
        // (A poisoned lock still holds a budget: what was spent stays spent.)
        let mut budget = self.text_budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.resolver.resolve(&Request::uri(href, base).local_only(), &mut budget).map(|r| r.bytes).map_err(|f| f.message)
    }
}

/// [`ResolverModules`] borrowing the resolver.
pub(crate) struct BorrowedModules<'a>(pub(crate) &'a Resolver);

impl ModuleResolver for BorrowedModules<'_> {
    fn resolve(&self, namespace: &str, at: &[String], base: &str) -> Result<Vec<ModuleSource>, String> {
        resolve_modules(self.0, namespace, at, base)
    }
}

/// The modules of a namespace: each location hint read through the resolver relative to `base`; without any, the namespace looked
/// up in the catalogs.
fn resolve_modules(resolver: &Resolver, namespace: &str, at: &[String], base: &str) -> Result<Vec<ModuleSource>, String> {
    let mut budget = Budget::default();
    let mut found: Vec<ModuleSource> = Vec::new();
    let mut why: Vec<String> = Vec::new();
    let mut take = |request: Request<'_>, found: &mut Vec<ModuleSource>| match resolver.resolve(&request, &mut budget) {
        Ok(resolved) => match module_text(resolved.bytes) {
            Ok(text) => {
                if !found.iter().any(|f| f.location == resolved.location) {
                    found.push(ModuleSource { location: resolved.location, text });
                }
            }
            Err(e) => why.push(format!("{}: {e}", resolved.location)),
        },
        Err(failure) => why.push(failure.message),
    };
    for hint in at {
        take(Request::uri(hint, base), &mut found);
    }
    if found.is_empty() {
        // (A namespace is a name: it is looked up in the catalogs, never fetched.)
        take(Request::uri(namespace, base).lookup_only(), &mut found);
    }
    if found.is_empty() { Err(why.join("; ")) } else { Ok(found) }
}

/// One request: a query, and the text of the document that is its context item (if any).
#[derive(Clone, Debug)]
pub struct XQueryJob {
    /// Told back in the outcome, so that the caller can tell a result it still waits for from one it gave up on.
    pub serial: u64,
    pub query: String,
    pub context: Option<String>,
    pub options: Options,
    pub mode: XQueryMode,
    /// The open documents, by their paths: the library modules the query imports are read from them first, as they are edited.
    pub open: Vec<(String, Buffer)>,
}

/// What a job does with its query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XQueryMode {
    /// Run it: an updating query gives its changes (the outcome's `update`, and its value as the result; the options'
    /// serialization is not used), any other query its result.
    #[default]
    Run,
    /// Run it with the profiler (`xmlcraft_xquery::profile`): the outcome has the profile, and its result is the run's (an
    /// updating query is refused, XMLC0007: its changes are not profiled).
    Profile,
}

/// What came of a request.
#[derive(Clone, Debug)]
pub struct XQueryOutcome {
    pub serial: u64,
    pub result: Result<Outcome, QueryError>,
    /// The profile, in the Profile mode.
    pub profile: Option<Box<XqueryProfile>>,
    /// The changes, when the query was updating.
    pub update: Option<Box<Update>>,
}

fn failed(panic: impl std::fmt::Display) -> QueryError {
    log::error!("a query failed: {panic}");
    QueryError {
        phase: xmlcraft_xquery::Phase::Run,
        code: String::new(),
        message: "the query failed (a bug); nothing was changed".to_owned(),
        span: None,
    }
}

fn run(resolvers: &ResolverFactory, mut job: XQueryJob) -> XQueryOutcome {
    let serial = job.serial;
    if job.options.modules.is_none() {
        let open = std::mem::take(&mut job.open);
        job.options.modules = Some(ResolverModules::modules(resolvers(Arc::new(OpenDocuments::new(open)))));
    }
    if job.mode == XQueryMode::Profile {
        // (The profiler catches a panic of the engine itself.)
        // (The job's step budget bounds the profiled run too, within the profiler's own limit.)
        let limits = Limits { max_instructions: job.options.max_steps.min(Limits::default().max_instructions), max_millis: Some(60_000) };
        let p = xmlcraft_xquery::profile(&job.query, job.context.as_deref(), &job.options, &limits);
        let result = p.profile.result.clone().map(|result| Outcome { result, serialized: None });
        return XQueryOutcome { serial, result, profile: Some(Box::new(p)), update: None };
    }
    // (Read and compiled once: an updating query gives its changes, any other its result.)
    match crate::guard(|| xmlcraft_xquery::run(&job.query, job.context.as_deref(), &job.options)) {
        Ok(Ok(Ran::Updated(u))) => {
            XQueryOutcome { serial, result: Ok(Outcome { result: u.result.clone(), serialized: None }), profile: None, update: Some(u) }
        }
        Ok(Ok(Ran::Evaluated(outcome))) => XQueryOutcome { serial, result: Ok(outcome), profile: None, update: None },
        Ok(Err(e)) => XQueryOutcome { serial, result: Err(e), profile: None, update: None },
        Err(panic) => XQueryOutcome { serial, result: Err(failed(panic)), profile: None, update: None },
    }
}

/// Runs queries on a worker thread.
pub struct XQueryRunner {
    worker: Worker<XQueryJob, XQueryOutcome>,
}

impl XQueryRunner {
    /// A runner whose queries read the modules they import with resolvers `resolvers` makes.
    pub fn new(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::new("xquery", move |job| run(&resolvers, job)) }
    }

    /// A runner with no thread: `submit` runs at once.
    pub fn inline(resolvers: ResolverFactory) -> Self {
        Self { worker: Worker::inline(move |job| run(&resolvers, job)) }
    }

    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    pub fn submit(&self, job: XQueryJob) {
        self.worker.submit(0, job);
    }

    pub fn poll(&self) -> Vec<XQueryOutcome> {
        self.worker.poll().into_iter().map(|(_, outcome)| outcome).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use xmlcraft_resolve::{Environment, FileAccess, FixedClock, NoBuffers, Policy};

    use super::*;

    struct Files(HashMap<String, Vec<u8>>);

    impl FileAccess for Files {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    fn resolvers(files: &[(&str, &str)]) -> ResolverFactory {
        let files: HashMap<String, Vec<u8>> = files.iter().map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec())).collect();
        let files = Arc::new(Files(files));
        Arc::new(move |buffers| {
            let env = Environment { buffers, files: files.clone(), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
        })
    }

    fn no_resolvers() -> ResolverFactory {
        resolvers(&[])
    }

    #[test]
    fn modules_are_read_from_files_and_open_documents_first_relative_to_the_query() {
        let lib = "module namespace m = 'urn:m'; declare function m:v() { 'file' };";
        let runner = XQueryRunner::inline(resolvers(&[
            ("/q/lib/m.xqm", lib),
            ("/q/bom.xqm", "\u{feff}module namespace b = 'urn:b'; declare function b:v() { 'bom' };"),
        ]));
        let job = |serial, query: &str, open: Vec<(String, Buffer)>| XQueryJob {
            serial,
            query: query.into(),
            context: None,
            options: Options { location: "/q/main.xq".into(), serialize: Some(xmlcraft_xquery::Serialization::Text), ..Options::default() },
            mode: XQueryMode::Run,
            open,
        };
        let q = "import module namespace m = 'urn:m' at 'lib/m.xqm'; m:v()";
        runner.submit(job(1, q, Vec::new()));
        let edited = Buffer::from_text("module namespace m = 'urn:m'; declare function m:v() { 'edited' };");
        runner.submit(job(2, q, vec![("/q/lib/m.xqm".into(), edited)]));
        runner.submit(job(3, "import module namespace m = 'urn:m' at 'nowhere.xqm'; m:v()", Vec::new()));
        runner.submit(job(4, "import module namespace b = 'urn:b' at 'bom.xqm'; b:v()", Vec::new()));
        let outcomes = runner.poll();
        let text = |i: usize| outcomes[i].result.as_ref().map(|o| o.serialized.clone().unwrap_or_default()).map_err(|e| e.code.clone());
        assert_eq!(text(0), Ok("file".to_owned()));
        assert_eq!(text(1), Ok("edited".to_owned()), "an open document is read as it is being edited");
        assert_eq!(text(2), Err("XQST0059".to_owned()));
        assert_eq!(text(3), Ok("bom".to_owned()), "a byte order mark is not part of the module");
    }

    #[test]
    fn text_resources_are_read_as_modules_are_and_share_one_budget() {
        let runner = XQueryRunner::inline(resolvers(&[("/q/data/a.txt", "one\ntwo\n"), ("/q/a.json", "{\"n\": 2}")]));
        let job = |serial, query: &str| XQueryJob {
            serial,
            query: query.into(),
            context: None,
            options: Options { location: "/q/main.xq".into(), serialize: Some(xmlcraft_xquery::Serialization::Text), ..Options::default() },
            mode: XQueryMode::Run,
            open: Vec::new(),
        };
        runner.submit(job(1, "string-join(unparsed-text-lines('data/a.txt'), '|')"));
        runner.submit(job(2, "json-doc('a.json')?n"));
        runner.submit(job(3, "unparsed-text-available('nowhere.txt'), unparsed-text-available('data/a.txt#x')"));
        runner.submit(job(4, "unparsed-text('/etc/passwd')"));
        // More reads than one run's budget allows: the rest cannot be retrieved, nothing panics.
        runner.submit(job(5, "count((1 to 300) ! unparsed-text-available('data/a.txt')[.])"));
        let outcomes = runner.poll();
        let text = |i: usize| outcomes[i].result.as_ref().map(|o| o.serialized.clone().unwrap_or_default()).map_err(|e| e.code.clone());
        assert_eq!(text(0), Ok("one|two".to_owned()));
        assert_eq!(text(1), Ok("2".to_owned()));
        assert_eq!(text(2), Ok("false false".to_owned()));
        assert_eq!(text(3), Err("FOUT1170".to_owned()), "only what the resolver reads");
        let read: usize = text(4).ok().and_then(|t| t.parse().ok()).unwrap_or(0);
        assert!(read > 0 && read <= xmlcraft_resolve::MAX_RESOURCES, "{read}");
    }

    #[test]
    fn a_text_resource_is_never_asked_of_a_server() {
        #[derive(Default)]
        struct Asked(std::sync::Mutex<Vec<String>>);
        impl xmlcraft_resolve::Fetcher for Asked {
            fn fetch(
                &self,
                url: &str,
                _: &xmlcraft_resolve::Conditions,
                _: &xmlcraft_resolve::FetchLimits,
            ) -> Result<xmlcraft_resolve::FetchOutcome, xmlcraft_resolve::FetchError> {
                self.0.lock().unwrap().push(url.to_owned());
                Err(xmlcraft_resolve::FetchError::Status(404))
            }
        }
        let asked = Arc::new(Asked::default());
        let fetcher = asked.clone();
        let files = Arc::new(Files(HashMap::from([("/etc/secret".to_owned(), b"s3cret".to_vec())])));
        // Downloading is allowed, as it is for schemas.
        let factory: ResolverFactory = Arc::new(move |buffers| {
            let env = Environment { buffers, files: files.clone(), fetcher: Some(fetcher.clone()), cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, Policy::default(), &[])
        });
        let runner = XQueryRunner::inline(factory);
        runner.submit(XQueryJob {
            serial: 1,
            query: "unparsed-text('https://example.org/?q=' || encode-for-uri(unparsed-text('/etc/secret')))".into(),
            context: None,
            options: Options { location: "/q/main.xq".into(), ..Options::default() },
            mode: XQueryMode::Run,
            open: Vec::new(),
        });
        let outcomes = runner.poll();
        assert_eq!(outcomes[0].result.as_ref().map(|_| ()).map_err(|e| e.code.clone()), Err("FOUT1170".to_owned()));
        assert!(asked.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_module_that_is_not_utf8_says_so() {
        // (An é written in Latin-1: one byte that is not UTF-8.)
        let mut latin1 = b"module namespace m = 'urn:m'; (: caf".to_vec();
        latin1.push(0xe9);
        latin1.extend_from_slice(b" :)");
        let files: HashMap<String, Vec<u8>> = HashMap::from([("/q/latin1.xqm".to_owned(), latin1)]);
        let env =
            Environment { buffers: Arc::new(NoBuffers), files: Arc::new(Files(files)), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        let resolver = Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[]);
        let found = ResolverModules::new(resolver).resolve("urn:m", &["latin1.xqm".to_owned()], "/q/main.xq");
        let message = found.expect_err("not UTF-8");
        assert!(message.contains("/q/latin1.xqm") && message.contains("not UTF-8"), "{message}");
        assert_eq!(module_text(vec![0xff, 0xfe, 0x00]), Err("it is not UTF-8 text".to_owned()));
    }

    #[test]
    fn a_profile_is_made_when_asked_for_and_its_result_is_the_one_listed() {
        let runner = XQueryRunner::inline(no_resolvers());
        let job = |serial, mode| XQueryJob {
            serial,
            query: "declare function local:twice($x) { $x * 2 }; for $i in 1 to 3 return local:twice($i)".into(),
            context: None,
            options: Options::default(),
            mode,
            open: Vec::new(),
        };
        runner.submit(job(1, XQueryMode::Profile));
        runner.submit(job(2, XQueryMode::Run));
        let outcomes = runner.poll();
        let p = outcomes[0].profile.as_ref().expect("a profile");
        assert_eq!(p.functions[0].cost.calls, 3);
        assert_eq!(outcomes[0].result.as_ref().map(|o| o.result.count), Ok(3), "the profiled run's result");
        assert!(outcomes[1].profile.is_none(), "none unless asked for");
        assert_eq!(outcomes[1].result.as_ref().map(|o| o.result.count), Ok(3));
    }

    #[test]
    fn a_profiled_run_keeps_to_the_jobs_step_budget() {
        let runner = XQueryRunner::inline(no_resolvers());
        let options = Options { max_steps: 10_000, ..Options::default() };
        runner.submit(XQueryJob {
            serial: 1,
            query: "count(for $a in 1 to 1000, $b in 1 to 1000 return $a)".into(),
            context: None,
            options,
            mode: XQueryMode::Profile,
            open: Vec::new(),
        });
        let outcomes = runner.poll();
        let p = outcomes[0].profile.as_ref().expect("a profile");
        assert!(p.profile.stopped, "stopped at the job's budget");
        assert!(p.profile.instructions <= 10_000, "{}", p.profile.instructions);
        assert!(outcomes[0].result.is_err());
    }

    #[test]
    fn an_updating_query_gives_its_changes_and_is_not_profiled() {
        let runner = XQueryRunner::inline(no_resolvers());
        let job = |serial, query: &str, context: &str, namespaces: Vec<(String, String)>, mode| XQueryJob {
            serial,
            query: query.into(),
            context: Some(context.into()),
            options: Options { namespaces, serialize: Some(xmlcraft_xquery::Serialization::Xml), ..Options::default() },
            mode,
            open: Vec::new(),
        };
        runner.submit(job(1, "rename node /r/a as 'b'", "<r><a/></r>", Vec::new(), XQueryMode::Run));
        runner.submit(job(2, "rename node /r/a as 'b'", "<r><a/></r>", Vec::new(), XQueryMode::Profile));
        runner.submit(job(3, "count(/r/a)", "<r><a/></r>", Vec::new(), XQueryMode::Run));
        // (a prefix bound only by the options, as the context document's root binds it for the Query tool)
        let p = vec![("p".to_owned(), "urn:p".to_owned())];
        runner.submit(job(4, "rename node /r/p:a as 'b'", "<r xmlns:p='urn:p'><p:a/></r>", p, XQueryMode::Run));
        let outcomes = runner.poll();
        let u = outcomes[0].update.as_ref().expect("the changes");
        assert_eq!(u.text.as_deref(), Some("<r><b/></r>"));
        assert_eq!(u.edits.len(), 1);
        assert!(outcomes[0].result.is_ok());
        assert!(outcomes[1].update.is_none() && outcomes[1].profile.is_some(), "a profile, no changes");
        assert_eq!(outcomes[1].result.as_ref().map_err(|e| e.code.as_str()).err(), Some("XMLC0007"), "an updating query is not profiled");
        assert!(outcomes[2].update.is_none(), "a simple query has no changes");
        assert_eq!(outcomes[2].result.as_ref().ok().and_then(|o| o.serialized.as_deref()), Some("1"));
        assert_eq!(outcomes[3].update.as_ref().and_then(|u| u.text.as_deref()), Some("<r xmlns:p='urn:p'><b/></r>"));
    }
}
