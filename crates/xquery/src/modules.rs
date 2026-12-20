//! Library modules and module import (XQuery 3.1 §4.12 Module Import, §5 Modules and Prologs).
//!
//! A main module's `import module namespace p = "uri" at "loc", …;` names a target namespace and location hints. This crate does no
//! I/O: the caller gives a [`ModuleResolver`] ([`crate::Options::modules`]) that finds the text of the library modules for a namespace
//! and its hints, relative to the location of the module that imports (the base). The modules are read here, each once (by its
//! location), with their own imports in turn, bounded by [`MAX_MODULES`], [`MAX_IMPORT_DEPTH`] and [`MAX_MODULE_BYTES`], so a cycle
//! of imports or a module that imports itself ends.
//!
//! XQST0059 is checked here: no module was found for an import, or what was found is not a library module of the namespace
//! imported (the parser checks XQST0047, XQST0048 and XQST0088 within one module). Modules may import each other in a cycle, and
//! their functions may call each other across it: XQuery 3.0 dropped the module-level XQST0093 of the 1.0 errata (the QT3 cases
//! `errata8-002a` and `modules-28a` expect no static error); what remains an error is a global variable whose initialization
//! depends on itself, XQDY0054, which the compiler reports when it orders the initializations.

use std::sync::Arc;

use crate::ast::{Decl, Module, Span};
use crate::compile::INTERNAL_NS;
use crate::{Options, QueryError, compile_error};

/// The most library modules one query may load.
pub const MAX_MODULES: usize = 64;
/// The longest chain of imports followed (main module → library → library …).
pub const MAX_IMPORT_DEPTH: usize = 16;
/// The most bytes of library module text one query may load in all.
pub const MAX_MODULE_BYTES: usize = 32 * 1024 * 1024;

/// The text of a library module that was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleSource {
    /// Where it was read from (a path or a URI): what its own location hints are resolved against, and what tells two imports of
    /// one module apart from two modules.
    pub location: String,
    pub text: String,
}

/// Finds library modules. Implemented by the caller (the engine reads them through its resolver: open documents, catalogs,
/// files).
pub trait ModuleResolver: Send + Sync {
    /// The library modules for the target namespace `namespace`, with the location hints `at` as written in the module at `base`
    /// (a path or a URI; empty when it has none). An empty list or an error: no module was found (the error says why).
    fn resolve(&self, namespace: &str, at: &[String], base: &str) -> Result<Vec<ModuleSource>, String>;

    /// The bytes of the text resource `href` (as `fn:unparsed-text` or `fn:json-doc` wrote it) relative to `base` (the query's
    /// location), read as library modules are; by default nothing is read.
    fn text(&self, href: &str, base: &str) -> Result<Vec<u8>, String> {
        let _ = base;
        Err(format!("'{href}' cannot be read here"))
    }
}

/// A [`ModuleResolver`] for [`crate::Options`] (cloned with them).
#[derive(Clone)]
pub struct Modules(pub Arc<dyn ModuleResolver>);

impl std::fmt::Debug for Modules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Modules(…)")
    }
}

/// Library modules given as text: a location hint is resolved against the importing module's location (a relative hint from its
/// folder, `..` going up) and matched with [`ModuleSource::location`]; an import whose hints match none, or that has no hints, gets
/// the modules given for its namespace in [`MemoryModules::by_namespace`]. For tests, the web, and the W3C test suite.
#[derive(Clone, Debug, Default)]
pub struct MemoryModules {
    pub modules: Vec<ModuleSource>,
    /// `(namespace, location)`: the modules (of [`MemoryModules::modules`]) that a namespace names.
    pub by_namespace: Vec<(String, String)>,
    /// Text resources (`fn:unparsed-text`, `fn:json-doc`): `(location, bytes)`, matched as module locations are.
    pub resources: Vec<(String, Vec<u8>)>,
}

impl ModuleResolver for MemoryModules {
    fn resolve(&self, namespace: &str, at: &[String], base: &str) -> Result<Vec<ModuleSource>, String> {
        let mut found: Vec<ModuleSource> = Vec::new();
        for hint in at {
            let location = join(base, hint);
            if let Some(m) = self.modules.iter().find(|m| m.location == location)
                && !found.iter().any(|f| f.location == m.location)
            {
                found.push(m.clone());
            }
        }
        if found.is_empty() {
            for (_, location) in self.by_namespace.iter().filter(|(ns, _)| ns == namespace) {
                if let Some(m) = self.modules.iter().find(|m| &m.location == location)
                    && !found.iter().any(|f| f.location == m.location)
                {
                    found.push(m.clone());
                }
            }
        }
        if found.is_empty() { Err(format!("no module is known for '{namespace}'")) } else { Ok(found) }
    }

    fn text(&self, href: &str, base: &str) -> Result<Vec<u8>, String> {
        let location = join(base, href);
        self.resources
            .iter()
            .find(|(l, _)| *l == location || l == href)
            .map(|(_, bytes)| bytes.clone())
            .ok_or_else(|| format!("no resource is known for '{href}'"))
    }
}

/// `reference` resolved against `base`: against a URI as RFC 3986 §5.2 says (merge, dot segments, query and fragment, a network-path
/// reference keeps the scheme); against a path as a path (`/` as the separator; an absolute reference stands; a `..` above the start
/// is dropped).
pub fn join(base: &str, reference: &str) -> String {
    // (One resolution for the whole app: RFC 3986 §5.2 for a URI base, the same arithmetic on paths for a path base.)
    xmlcraft_resolve::join(base, reference)
}

/// A library module read for a query.
#[derive(Clone, Debug)]
pub(crate) struct Library {
    pub location: String,
    pub text: String,
    pub module: Module,
    /// The target namespace.
    pub namespace: String,
    /// Where in the main module the chain of imports that read it starts (the place its errors are reported at).
    pub origin: Span,
}

/// The modules a main module reads: its libraries, in an order where a module's imports come before it as far as the imports are
/// not cyclic (their global variables are bound in this order).
#[derive(Clone, Debug, Default)]
pub(crate) struct Loaded {
    pub libraries: Vec<Library>,
}

/// Line and column (from 1, the column in characters) of a byte offset of `text`.
pub(crate) fn line_column(text: &str, at: usize) -> (usize, usize) {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = text.get(..at).unwrap_or("");
    let line = before.matches('\n').count().saturating_add(1);
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()).saturating_add(1);
    (line, column)
}

/// An error found in the library module `location` (text `text`), reported at `origin` in the main module.
pub(crate) fn in_library(code: &str, message: &str, location: &str, text: &str, span: Option<&Span>, origin: &Span) -> QueryError {
    let place = match span {
        Some(s) if !(s.start == 0 && s.end == 0) => {
            let (line, column) = line_column(text, s.start);
            format!(" (in the module {location}, line {line}, column {column})")
        }
        _ => format!(" (in the module {location})"),
    };
    compile_error(code, format!("{message}{place}"), Some(origin.clone()))
}

fn imports(module: &Module) -> impl Iterator<Item = (&String, &Vec<String>, &Span)> {
    module.prolog.iter().filter_map(|d| match &d.value {
        Decl::ModuleImport { uri, at, .. } => Some((uri, at, &d.span)),
        _ => None,
    })
}

/// Read the library modules `main` imports, and theirs. `main_location` is the main module's location (the base of its hints).
pub(crate) fn load(main: &Module, options: &Options) -> Result<Loaded, QueryError> {
    let mut loaded = Loaded::default();
    if imports(main).next().is_none() {
        return Ok(loaded);
    }
    let mut total = 0usize;
    // (module index or none for the main module, depth): the modules whose imports are still to be read.
    let mut work: Vec<(Option<usize>, usize)> = vec![(None, 0)];
    while let Some((at, depth)) = work.pop() {
        let (module, base, origin_of_main) = match at {
            None => (main, options.location.clone(), None),
            Some(i) => {
                let Some(l) = loaded.libraries.get(i) else { continue };
                (&l.module, l.location.clone(), Some(l.origin.clone()))
            }
        };
        let mut found_here: Vec<(Span, String, Vec<ModuleSource>)> = Vec::new();
        for (namespace, hints, span) in imports(module) {
            let origin = origin_of_main.clone().unwrap_or_else(|| span.clone());
            let here = |code: &str, message: String| match at.and_then(|i| loaded.libraries.get(i)) {
                Some(l) => in_library(code, &message, &l.location, &l.text, Some(span), &origin),
                None => compile_error(code, message, Some(span.clone())),
            };
            if namespace == INTERNAL_NS {
                return Err(here("XQST0059", format!("the namespace '{namespace}' is reserved: no module can be imported for it")));
            }
            if depth >= MAX_IMPORT_DEPTH {
                return Err(here("XMLC0010", format!("the modules import each other more than {MAX_IMPORT_DEPTH} deep")));
            }
            let Some(resolver) = &options.modules else {
                return Err(here("XQST0059", format!("the module '{namespace}' cannot be loaded: there is no place to look for modules here")));
            };
            let sources = match resolver.0.resolve(namespace, hints, &base) {
                Ok(s) if !s.is_empty() => s,
                Ok(_) => return Err(here("XQST0059", format!("no module was found for '{namespace}'"))),
                Err(why) => return Err(here("XQST0059", format!("the module '{namespace}' cannot be loaded: {why}"))),
            };
            found_here.push((origin, namespace.clone(), sources));
        }
        for (origin, namespace, sources) in found_here {
            for source in sources {
                if let Some(existing) = loaded.libraries.iter().find(|l| l.location == source.location) {
                    if existing.namespace != namespace {
                        return Err(compile_error(
                            "XQST0059",
                            format!("{} is the module of '{}', not of '{namespace}'", source.location, existing.namespace),
                            Some(origin),
                        ));
                    }
                    continue;
                }
                if loaded.libraries.len() >= MAX_MODULES {
                    return Err(compile_error("XMLC0010", format!("the query imports more than {MAX_MODULES} modules"), Some(origin)));
                }
                total = total.saturating_add(source.text.len());
                if total > MAX_MODULE_BYTES {
                    return Err(compile_error(
                        "XMLC0010",
                        format!("the modules the query imports are larger than {MAX_MODULE_BYTES} bytes"),
                        Some(origin),
                    ));
                }
                let module = crate::parse::parse(&source.text, &[])
                    .map_err(|e| in_library(e.code, &e.message, &source.location, &source.text, Some(&e.span), &origin))?;
                let Some((_, target)) = module.library.clone() else {
                    return Err(compile_error(
                        "XQST0059",
                        format!("{} is a main module, not a library module of '{namespace}'", source.location),
                        Some(origin),
                    ));
                };
                if target != namespace {
                    return Err(compile_error(
                        "XQST0059",
                        format!("{} is the module of '{target}', not of '{namespace}'", source.location),
                        Some(origin),
                    ));
                }
                loaded.libraries.push(Library {
                    location: source.location,
                    text: source.text,
                    module,
                    namespace: namespace.clone(),
                    origin: origin.clone(),
                });
                work.push((Some(loaded.libraries.len().saturating_sub(1)), depth.saturating_add(1)));
            }
        }
    }
    loaded.libraries = post_order(main, loaded.libraries);
    Ok(loaded)
}

/// The libraries in the order of a depth-first walk of the imports from the main module, each after what it imports (as far as
/// the imports are not cyclic).
fn post_order(main: &Module, libraries: Vec<Library>) -> Vec<Library> {
    let n = libraries.len();
    let imported = |m: &Module| -> Vec<usize> {
        let mut out = Vec::new();
        for (ns, _, _) in imports(m) {
            for (i, l) in libraries.iter().enumerate() {
                if &l.namespace == ns && !out.contains(&i) {
                    out.push(i);
                }
            }
        }
        out
    };
    let edges: Vec<Vec<usize>> = libraries.iter().map(|l| imported(&l.module)).collect();
    let mut order: Vec<usize> = Vec::new();
    let mut seen = vec![false; n];
    // (A walk with an explicit stack: node, and how many of its edges were followed.)
    for root in imported(main).into_iter().chain(0..n) {
        if seen.get(root).copied().unwrap_or(true) {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        if let Some(s) = seen.get_mut(root) {
            *s = true;
        }
        while let Some((node, next)) = stack.last().copied() {
            match edges.get(node).and_then(|e| e.get(next)).copied() {
                Some(child) => {
                    if let Some(top) = stack.last_mut() {
                        top.1 = next.saturating_add(1);
                    }
                    if !seen.get(child).copied().unwrap_or(true) {
                        if let Some(s) = seen.get_mut(child) {
                            *s = true;
                        }
                        stack.push((child, 0));
                    }
                }
                None => {
                    order.push(node);
                    stack.pop();
                }
            }
        }
    }
    let mut slots: Vec<Option<Library>> = libraries.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots.get_mut(i).and_then(Option::take)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uri_base_resolves_as_rfc_3986_says() {
        // RFC 3986 §5.4.1, the normal examples (all but the empty reference: an empty `at` names no module).
        let base = "http://a/b/c/d;p?q";
        for (reference, target) in [
            ("g:h", "g:h"),
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
        ] {
            assert_eq!(join(base, reference), target, "{reference}");
        }
    }

    #[test]
    fn hints_are_joined_to_the_folder_of_the_base() {
        assert_eq!(join("/q/main.xq", "lib/m.xqm"), "/q/lib/m.xqm");
        assert_eq!(join("/q/a/main.xq", "../m.xqm"), "/q/m.xqm");
        assert_eq!(join("/q/main.xq", "../../../m.xqm"), "/m.xqm");
        assert_eq!(join("main.xq", "m.xqm"), "m.xqm");
        assert_eq!(join("", "m.xqm"), "m.xqm");
        assert_eq!(join("/q/main.xq", "/abs/m.xqm"), "/abs/m.xqm");
        assert_eq!(join("/q/main.xq", "http://x.org/m.xqm"), "http://x.org/m.xqm");
        assert_eq!(join("http://x.org/a/b.xq", "../m.xqm"), "http://x.org/m.xqm");
        assert_eq!(join("C:/q/main.xq", "m.xqm"), "C:/q/m.xqm");
        // A base with no path, or with a query: its authority stays, the reference goes at its root.
        assert_eq!(join("http://x.org", "m.xqm"), "http://x.org/m.xqm");
        assert_eq!(join("http://host?token=1", "m.xqm"), "http://host/m.xqm");
        assert_eq!(join("http://host#top", "lib/m.xqm"), "http://host/lib/m.xqm");
        // A network-path reference keeps the base's scheme and replaces its authority.
        assert_eq!(join("https://x.org/q/main.xq", "//other.example/m.xqm"), "https://other.example/m.xqm");
        assert_eq!(join("http://x.org", "../m.xqm"), "http://x.org/m.xqm");
        assert_eq!(join("http://x.org/a/b.xq", "/m.xqm"), "http://x.org/m.xqm");
        assert_eq!(join("http://x.org", "/lib/m.xqm"), "http://x.org/lib/m.xqm");
    }

    #[test]
    fn a_place_is_a_line_and_a_column_even_inside_a_character() {
        assert_eq!(line_column("ab\ncd", 4), (2, 2));
        assert_eq!(line_column("é", 1), (1, 1));
        assert_eq!(line_column("x", 99), (1, 2));
    }
}
