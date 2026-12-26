//! The resolution chain: what text does this reference name?
//!
//! In order, for a reference with an optional public identifier, an optional system identifier (relative to the document that has it) or
//! a URI/namespace:
//! 1. the documents that are open, by the location the reference makes (so an unsaved schema is used as it is);
//! 2. the user's catalogs;
//! 3. the bundled catalogs (which lead to the schemas that ship with the app);
//! 4. the location itself: a bundled file, a file, or, for `http` and `https`, the cache and then the network.
//!
//! A location a catalog maps to is read the same way as one a document names. Downloading happens only when the policy allows it, and an
//! `http` URL is tried as `https` first. Every place that was looked in is recorded in the [`Trail`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use xmlcraft_catalog::{Catalog, Catalogs, Loader};

use crate::budget::{Budget, MAX_DOWNLOAD_BYTES};
use crate::cache::{CacheEntry, ResourceCache};
use crate::env::{Buffers, Clock, Conditions, FetchError, FetchLimits, FetchOutcome, Fetcher, FileAccess};
use crate::location::{file_path, https_of, join, network_share, normalized, scheme_of};
use crate::trail::{Outcome, Stage, Trail};

/// What kind of name a reference is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An external identifier of a DTD part: a public identifier, a system identifier, or both.
    Identifier,
    /// A URI or a namespace (an `xs:import`, an `xs:include`, a schema location): looked up in the catalogs' `uri` entries.
    Uri,
}

/// A reference to resolve.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub kind: Kind,
    pub public: Option<&'a str>,
    /// The system identifier or URI as written; relative to `base` when it is a relative reference. For a [`Kind::Uri`] reference that
    /// has only a namespace, the namespace.
    pub system: Option<&'a str>,
    /// The location of the document that has the reference (a URI or a path; empty when it has none).
    pub base: &'a str,
    /// Look in the open documents and the catalogs only, never at the address itself (not as a file and not on the web). A namespace is
    /// asked for so: it names a schema, and is not where one is.
    pub lookup_only: bool,
    /// Read what this computer has (open documents, catalogs, the bundle, files, the download cache) and ask no server: not the web
    /// and not another machine's file share. For a reference a program makes up while it runs (`fn:unparsed-text`), whose address
    /// could carry what was read to whoever answers it.
    pub local_only: bool,
}

impl<'a> Request<'a> {
    /// A DTD's external subset or parameter entity.
    pub fn external_id(public: Option<&'a str>, system: Option<&'a str>, base: &'a str) -> Self {
        Self { kind: Kind::Identifier, public, system, base, lookup_only: false, local_only: false }
    }

    /// A schema import, include or location.
    pub fn uri(uri: &'a str, base: &'a str) -> Self {
        Self { kind: Kind::Uri, public: None, system: Some(uri), base, lookup_only: false, local_only: false }
    }

    /// The same reference, looked for in the open documents and the catalogs only (see [`Request::lookup_only`]).
    #[must_use]
    pub fn lookup_only(mut self) -> Self {
        self.lookup_only = true;
        self
    }

    /// The same reference, read from this computer or not at all (see [`Request::local_only`]).
    #[must_use]
    pub fn local_only(mut self) -> Self {
        self.local_only = true;
        self
    }

    fn describe(&self) -> String {
        match (self.kind, self.public, self.system) {
            (Kind::Uri, _, system) => format!("uri {}", system.unwrap_or_default()),
            (Kind::Identifier, Some(public), Some(system)) => format!("public \"{public}\" system \"{system}\""),
            (Kind::Identifier, Some(public), None) => format!("public \"{public}\""),
            (Kind::Identifier, None, system) => format!("system \"{}\"", system.unwrap_or_default()),
        }
    }
}

/// Where the text came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A document that is open.
    Buffer,
    /// A schema that ships with the app.
    Bundle,
    /// A file.
    File,
    /// The cache; `stale` when it was past its time and could not be refreshed (downloading is not done here, or the server did not answer).
    Cache { stale: bool },
    /// Just downloaded.
    Network,
}

/// A resolved reference.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// Where the text was read from, after redirects: what relative references inside it are resolved against.
    pub location: String,
    pub bytes: Vec<u8>,
    pub origin: Origin,
    pub trail: Trail,
}

/// A reference that could not be resolved.
#[derive(Clone, Debug)]
pub struct Failure {
    pub message: String,
    pub trail: Trail,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

/// What the user has allowed.
#[derive(Clone, Debug)]
pub struct Policy {
    /// Download what is referenced and not found anywhere else (on by default). A resolver that must only use the bundled schemas and
    /// local files turns it off; a copy already in the cache is then still served, even past its time.
    pub auto_download: bool,
    /// Use the schemas that ship with the app.
    pub use_bundled: bool,
    /// How long a downloaded copy is current without asking the server, in seconds (30 days).
    pub fresh_for_secs: i64,
}

impl Default for Policy {
    fn default() -> Self {
        Self { auto_download: true, use_bundled: true, fresh_for_secs: 30 * 24 * 60 * 60 }
    }
}

/// What the resolver reads and asks.
#[derive(Clone)]
pub struct Environment {
    pub buffers: Arc<dyn Buffers>,
    pub files: Arc<dyn FileAccess>,
    /// None: nothing is downloaded.
    pub fetcher: Option<Arc<dyn Fetcher>>,
    /// None: nothing is kept.
    pub cache: Option<Arc<dyn ResourceCache>>,
    pub clock: Arc<dyn Clock>,
}

/// One reference that was asked for, and what came of it.
#[derive(Clone, Debug)]
pub struct Lookup {
    /// What was asked for, as written: an address or a namespace, or a public and a system identifier.
    pub what: String,
    /// Where it was found and in which place, or why it was not.
    pub result: Result<(String, Origin), String>,
    pub trail: Trail,
}

/// The most references [`Resolver::lookups`] lists.
pub const MAX_LOOKUPS: usize = 200;

/// The most files [`Resolver::consulted`] lists (one load is bounded to far fewer resources; catalogs may name many more).
pub const MAX_CONSULTED: usize = 4096;

/// A file that was read, or looked for, in resolving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consulted {
    /// Its path, spelled as [`normalized`] spells it.
    pub path: String,
    /// What it looked like just before it was read ([`FileAccess::fingerprint`]): `None` when there was no such file, or it cannot be
    /// told.
    pub fingerprint: Option<u64>,
    /// An open document at this path is read instead of the file, saved or not. (False for a catalog, which is always read from the file.)
    pub open_documents: bool,
}

/// The files consulted, by path.
type Seen = Mutex<BTreeMap<String, (Option<u64>, bool)>>;

/// Remember that the file at `path` is about to be read (or looked for). The first look is the one that counts: it is the oldest.
fn note(seen: &Seen, files: &dyn FileAccess, path: &str, open_documents: bool) {
    let path = normalized(path);
    let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(entry) = seen.get_mut(&path) {
        entry.1 |= open_documents;
    } else if seen.len() < MAX_CONSULTED {
        let fingerprint = files.fingerprint(&path);
        seen.insert(path, (fingerprint, open_documents));
    }
}

/// Catalogs named but not given are read from the bundle or from files.
struct CatalogLoader<'a> {
    files: &'a dyn FileAccess,
    seen: &'a Seen,
}

impl Loader for CatalogLoader<'_> {
    fn load(&mut self, location: &str) -> Option<String> {
        if let Some(path) = xmlcraft_schemas::path_of(location) {
            return xmlcraft_schemas::get_text(path);
        }
        let path = file_path(location)?;
        note(self.seen, self.files, &path, false);
        String::from_utf8(self.files.read(&path).ok()?).ok()
    }
}

struct Found {
    location: String,
    bytes: Vec<u8>,
    origin: Origin,
}

/// Finds the text that references name.
pub struct Resolver {
    env: Environment,
    policy: Policy,
    user: Catalogs,
    bundled: Catalogs,
    warnings: Vec<String>,
    seen: Seen,
    log: Mutex<Vec<Lookup>>,
}

impl Resolver {
    /// A resolver over `env`. `user_catalogs` are the locations of the catalogs the user named, consulted before the bundled ones; one
    /// that cannot be read is skipped and noted in [`Resolver::warnings`].
    pub fn new(env: Environment, policy: Policy, user_catalogs: &[String]) -> Self {
        let mut warnings = Vec::new();
        let mut user = Catalogs::new();
        let seen = Seen::default();
        for location in user_catalogs {
            let read = file_path(location)
                .ok_or_else(|| "it is not a file".to_owned())
                .and_then(|path| {
                    note(&seen, &*env.files, &path, false);
                    env.files.read(&path)
                })
                .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_owned()))
                .and_then(|text| Catalog::parse(&text, location).map_err(|e| e.to_string()));
            match read {
                Ok(catalog) => {
                    warnings.extend(catalog.warnings().iter().map(|w| format!("{location}: {w}")));
                    user.push(catalog);
                }
                Err(why) => warnings.push(format!("{location}: the catalog is not used: {why}")),
            }
        }
        let mut bundled = Catalogs::new();
        let root = xmlcraft_schemas::uri_of(xmlcraft_schemas::ROOT_CATALOG);
        match xmlcraft_schemas::root_catalog().map(|text| Catalog::parse(&text, &root)) {
            Some(Ok(catalog)) => bundled.push(catalog),
            Some(Err(why)) => warnings.push(format!("{root}: the bundled catalog is not used: {why}")),
            None => warnings.push(format!("{root}: there is no bundled catalog")),
        }
        Self { env, policy, user, bundled, warnings, seen, log: Mutex::default() }
    }

    /// What was wrong with the catalogs given to [`Resolver::new`].
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The files this resolver read, or looked for and did not find, since it was made (its catalogs among them), in order of path. What
    /// was made of them is out of date when one of their fingerprints changed, or, where [`Consulted::open_documents`] is set, when an
    /// open document at that path did. Copies in the download cache are not files of the person's and are not listed.
    pub fn consulted(&self) -> Vec<Consulted> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.iter().map(|(path, &(fingerprint, open_documents))| Consulted { path: path.clone(), fingerprint, open_documents }).collect()
    }

    /// The references this resolver was asked for since it was made, in the order they were first asked, each once for each answer:
    /// for the person who asks what was read to check a document.
    pub fn lookups(&self) -> Vec<Lookup> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Resolve `request`, spending `budget`.
    pub fn resolve(&self, request: &Request<'_>, budget: &mut Budget) -> Result<Resolved, Failure> {
        let answer = self.look(request, budget);
        self.remember(request, &answer);
        answer
    }

    fn remember(&self, request: &Request<'_>, answer: &Result<Resolved, Failure>) {
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.len() >= MAX_LOOKUPS {
            return;
        }
        let what = match request.kind {
            Kind::Uri => request.system.unwrap_or_default().to_owned(),
            Kind::Identifier => request.describe(),
        };
        let (result, trail) = match answer {
            Ok(found) => (Ok((found.location.clone(), found.origin)), &found.trail),
            Err(failure) => (Err(failure.message.clone()), &failure.trail),
        };
        if !log.iter().any(|seen| seen.what == what && seen.result == result) {
            log.push(Lookup { what, result, trail: trail.clone() });
        }
    }

    fn look(&self, request: &Request<'_>, budget: &mut Budget) -> Result<Resolved, Failure> {
        let mut trail = Trail::default();
        let written = request.system.filter(|s| !s.is_empty());
        let absolute = written.map(|s| join(request.base, s));
        let fail = |message: String, trail: Trail| Failure { message, trail };
        // Another machine's file share is a server too (and reading it says who is reading): only the one the referring file is on.
        if request.local_only
            && let Some(share) = absolute.as_deref().and_then(file_path).as_deref().and_then(network_share)
            && file_path(request.base).as_deref().and_then(network_share).as_deref() != Some(share.as_str())
        {
            return Err(fail(format!("{}: it is on another computer", request.describe()), trail));
        }
        // 1. The open documents come before everything else.
        if let Some(location) = &absolute
            && !self.is_remote(location)
            && let Some(text) = self.env.buffers.text(location)
        {
            trail.push(Stage::Buffer, location.clone(), Outcome::Found);
            self.note_open(location);
            return self.finish(Found { location: location.clone(), bytes: text.as_bytes().to_vec(), origin: Origin::Buffer }, budget, trail);
        }
        // 2 and 3. The catalogs. A catalog that finds something we cannot read does not stop the search: the next one may do better.
        let catalogs = [(Stage::UserCatalog, &self.user, true), (Stage::BundledCatalog, &self.bundled, self.policy.use_bundled)];
        for (stage, catalogs, enabled) in catalogs {
            if !enabled {
                continue;
            }
            let Some(target) = self.through(stage, catalogs, request, absolute.as_deref(), &mut trail) else { continue };
            match self.load(&target, request.local_only, &mut trail) {
                Ok(found) => return self.finish(found, budget, trail),
                Err(_) => continue,
            }
        }
        // 4. The location itself.
        match absolute {
            Some(_) if request.lookup_only => {
                trail.push(Stage::File, request.describe(), Outcome::Skipped("it is looked up in the catalogs only".to_owned()));
                Err(fail(format!("no catalog knows {}", request.describe()), trail))
            }
            Some(location) => match self.load(&location, request.local_only, &mut trail) {
                Ok(found) => self.finish(found, budget, trail),
                Err(why) => Err(fail(why, trail)),
            },
            None => Err(fail(format!("nothing names {}: no system identifier, and no catalog knows it", request.describe()), trail)),
        }
    }

    /// What the document at `location` is, so that two locations of one document are told to be one: for a file (a path, or a `file:` URI)
    /// what the files say it is (see [`FileAccess::identity`]), for anything else (the address of a resource, which is case-sensitive) the
    /// location itself.
    pub fn identity(&self, location: &str) -> String {
        match file_path(location) {
            Some(path) => self.env.files.identity(&path),
            None => location.to_owned(),
        }
    }

    /// Note a file that is read, or taken from the open document at its place.
    fn note_open(&self, location: &str) {
        if let Some(path) = file_path(location) {
            note(&self.seen, &*self.env.files, &path, true);
        }
    }

    fn is_remote(&self, location: &str) -> bool {
        matches!(scheme_of(location).as_deref(), Some("http" | "https"))
    }

    /// What `catalogs` map the request to, written as it is or made absolute.
    fn through(&self, stage: Stage, catalogs: &Catalogs, request: &Request<'_>, absolute: Option<&str>, trail: &mut Trail) -> Option<String> {
        if catalogs.is_empty() {
            return None;
        }
        let mut loader = CatalogLoader { files: &*self.env.files, seen: &self.seen };
        let written = request.system.filter(|s| !s.is_empty());
        let mut ask = |system: Option<&str>| match request.kind {
            Kind::Identifier => catalogs.resolve(request.public, system, &mut loader),
            Kind::Uri => system.and_then(|s| catalogs.resolve_uri(s, &mut loader)),
        };
        let found = ask(written).or_else(|| absolute.filter(|a| Some(*a) != written).and_then(|a| ask(Some(a))));
        match &found {
            Some(target) => trail.push(stage, format!("{} → {target}", request.describe()), Outcome::Found),
            None => trail.push(stage, request.describe(), Outcome::Missed),
        }
        found
    }

    /// Spend the budget on what was found.
    fn finish(&self, found: Found, budget: &mut Budget, mut trail: Trail) -> Result<Resolved, Failure> {
        match budget.charge(found.bytes.len()) {
            Ok(()) => Ok(Resolved { location: found.location, bytes: found.bytes, origin: found.origin, trail }),
            Err(why) => {
                trail.push(Stage::File, found.location, Outcome::Failed(why.clone()));
                Err(Failure { message: why, trail })
            }
        }
    }

    /// Read what `target` names (not through the catalogs). Open documents are asked for a file-like `target`.
    fn load(&self, target: &str, local_only: bool, trail: &mut Trail) -> Result<Found, String> {
        match scheme_of(target).as_deref() {
            Some("bundled") => {
                let bytes = xmlcraft_schemas::path_of(target).and_then(xmlcraft_schemas::get);
                match bytes {
                    Some(bytes) => {
                        trail.push(Stage::Bundle, target, Outcome::Found);
                        Ok(Found { location: target.to_owned(), bytes, origin: Origin::Bundle })
                    }
                    None => {
                        let why = format!("{target}: there is no such bundled schema");
                        trail.push(Stage::Bundle, target, Outcome::Failed(why.clone()));
                        Err(why)
                    }
                }
            }
            None | Some("file") => {
                // Noted before it is read: a write made while it is read is then seen as a change.
                self.note_open(target);
                if let Some(text) = self.env.buffers.text(target) {
                    trail.push(Stage::Buffer, target, Outcome::Found);
                    return Ok(Found { location: target.to_owned(), bytes: text.as_bytes().to_vec(), origin: Origin::Buffer });
                }
                let Some(path) = file_path(target) else {
                    let why = format!("{target}: not a file this computer can read");
                    trail.push(Stage::File, target, Outcome::Failed(why.clone()));
                    return Err(why);
                };
                match self.env.files.read(&path) {
                    Ok(bytes) => {
                        trail.push(Stage::File, target, Outcome::Found);
                        Ok(Found { location: target.to_owned(), bytes, origin: Origin::File })
                    }
                    Err(why) => {
                        trail.push(Stage::File, target, Outcome::Failed(why.clone()));
                        Err(why)
                    }
                }
            }
            Some("http" | "https") => self.network(target, local_only, trail),
            Some(other) => {
                let why = format!("{target}: the scheme {other}: is not read (only files, http and https)");
                trail.push(Stage::File, target, Outcome::Failed(why.clone()));
                Err(why)
            }
        }
    }

    /// The cache first, then, when allowed, the network.
    fn network(&self, url: &str, local_only: bool, trail: &mut Trail) -> Result<Found, String> {
        let now = self.env.clock.now();
        let cached = self.env.cache.as_ref().and_then(|c| c.get(url));
        let from_cache =
            |entry: &CacheEntry, stale: bool| Found { location: entry.final_url.clone(), bytes: entry.body.clone(), origin: Origin::Cache { stale } };
        if let Some(entry) = &cached
            && entry.is_fresh(now, self.policy.fresh_for_secs)
        {
            trail.push(Stage::Cache, url, Outcome::Found);
            return Ok(from_cache(entry, false));
        }
        let refusal = if local_only {
            Some("it is read from this computer only")
        } else if !self.policy.auto_download {
            Some("downloading is not done here")
        } else if self.env.fetcher.is_none() {
            Some("this build cannot download")
        } else {
            None
        };
        let fetcher = match (&self.env.fetcher, refusal) {
            (Some(fetcher), None) => fetcher,
            (_, why) => {
                let why = why.unwrap_or("this build cannot download");
                trail.push(Stage::Network, url, Outcome::Skipped(why.to_owned()));
                return match &cached {
                    Some(entry) => {
                        trail.push(Stage::Cache, url, Outcome::Found);
                        Ok(from_cache(entry, true))
                    }
                    None => {
                        trail.push(Stage::Cache, url, Outcome::Missed);
                        Err(format!("{url} is not in the cache and {why}"))
                    }
                };
            }
        };
        if let Some(status) = self.env.cache.as_ref().and_then(|c| c.refused(url, now)) {
            trail.push(Stage::Network, url, Outcome::Skipped(format!("the server answered {status} a moment ago: not asked again yet")));
            return match &cached {
                Some(entry) => {
                    trail.push(Stage::Cache, url, Outcome::Found);
                    Ok(from_cache(entry, true))
                }
                None => Err(format!("{url}: the server answered {status}")),
            };
        }
        let conditions = cached.as_ref().map(|e| Conditions { etag: e.etag.clone(), last_modified: e.last_modified.clone() }).unwrap_or_default();
        let limits = FetchLimits { max_bytes: MAX_DOWNLOAD_BYTES };
        // https is tried first for an http URL, then the URL as written.
        let candidates: Vec<String> = https_of(url).into_iter().chain(std::iter::once(url.to_owned())).collect();
        let mut last = String::new();
        // The status a server said no with (not a fault of its own, and not a connection that failed).
        let mut refused = None;
        for candidate in &candidates {
            match fetcher.fetch(candidate, &conditions, &limits) {
                Ok(FetchOutcome::NotModified) => match &cached {
                    Some(entry) => {
                        trail.push(Stage::Network, candidate.clone(), Outcome::Found);
                        let renewed = CacheEntry { fetched_at: now, ..entry.clone() };
                        if let Some(cache) = &self.env.cache {
                            cache.put(renewed.clone());
                        }
                        return Ok(from_cache(&renewed, false));
                    }
                    None => {
                        last = format!("{candidate}: the server said the copy is current, but there is none");
                        trail.push(Stage::Network, candidate.clone(), Outcome::Failed(last.clone()));
                    }
                },
                Ok(FetchOutcome::Fresh(fetched)) => {
                    if fetched.body.len() > limits.max_bytes {
                        last = format!("{candidate}: the resource is larger than the {} bytes a download may have", limits.max_bytes);
                        trail.push(Stage::Network, candidate.clone(), Outcome::Failed(last.clone()));
                        continue;
                    }
                    trail.push(Stage::Network, candidate.clone(), Outcome::Found);
                    let entry = CacheEntry {
                        url: url.to_owned(),
                        final_url: fetched.final_url,
                        body: fetched.body,
                        etag: fetched.etag,
                        last_modified: fetched.last_modified,
                        fetched_at: now,
                    };
                    if let Some(cache) = &self.env.cache {
                        cache.put(entry.clone());
                    }
                    return Ok(Found { location: entry.final_url, bytes: entry.body, origin: Origin::Network });
                }
                Err(error) => {
                    if let FetchError::Status(status @ 400..=499) = error
                        && status != 408
                    {
                        refused = Some(status);
                    }
                    last = format!("{candidate}: {error}");
                    trail.push(Stage::Network, candidate.clone(), Outcome::Failed(error.to_string()));
                }
            }
        }
        if let (Some(status), Some(cache)) = (refused, &self.env.cache) {
            cache.refuse(url, status, now);
        }
        // The server could not be asked: a copy past its time is better than none.
        match &cached {
            Some(entry) => {
                trail.push(Stage::Cache, url, Outcome::Found);
                Ok(from_cache(entry, true))
            }
            None => Err(last),
        }
    }
}
