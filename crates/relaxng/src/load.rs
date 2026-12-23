//! Reading a schema and the documents it names: the loader, the limits, the cycles, and what `include` does with its overrides.

use std::collections::HashSet;

use crate::ast::{Item, Loc, Pat, PatKind};
use crate::{SchemaError, Syntax, compact, xml};

/// A schema is made of no more documents than this.
pub const MAX_DOCUMENTS: usize = 256;
/// The documents of a schema together are no longer than this.
pub const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Patterns, name classes and grammar items are no more deeply nested than this (which also keeps the recursions bounded).
pub(crate) const MAX_NESTING: usize = 400;
/// A schema has no more patterns and grammar items than this.
pub(crate) const MAX_NODES: usize = 300_000;
/// No more errors than this are listed.
pub(crate) const MAX_SCHEMA_ERRORS: usize = 100;

/// A document a schema names.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub text: String,
    /// Where it was read from: the base for what it names in turn.
    pub location: String,
}

/// Reads the documents that `externalRef` and `include` name.
pub trait Loader {
    /// The document named `href`, relative to `base`. The error says why there is none.
    fn load(&mut self, href: &str, base: &str) -> Result<Loaded, String>;

    /// Two locations of one document have one identity (cycles are found by it).
    fn identity(&self, location: &str) -> String {
        location.to_owned()
    }
}

/// A loader that reads nothing.
pub struct NoLoader;

impl Loader for NoLoader {
    fn load(&mut self, href: &str, _base: &str) -> Result<Loaded, String> {
        Err(format!("'{href}' cannot be read here"))
    }
}

pub(crate) struct Document {
    pub location: String,
}

pub(crate) struct Reading<'l> {
    loader: &'l mut dyn Loader,
    pub documents: Vec<Document>,
    /// The identities of the documents being read, the innermost last.
    stack: Vec<String>,
    bytes: usize,
    pub errors: Vec<SchemaError>,
    nodes: usize,
    elements: u32,
    full: bool,
    /// How deeply the pattern being read is nested, through all the documents that lead to it.
    depth: usize,
    /// Only the text is looked at: the documents it names are not read.
    pub syntax_only: bool,
}

impl<'l> Reading<'l> {
    pub(crate) fn new(loader: &'l mut dyn Loader) -> Self {
        Self {
            loader,
            documents: Vec::new(),
            stack: Vec::new(),
            bytes: 0,
            errors: Vec::new(),
            nodes: 0,
            elements: 0,
            full: false,
            depth: 0,
            syntax_only: false,
        }
    }

    pub(crate) fn error(&mut self, at: Loc, message: impl Into<String>) {
        if self.errors.len() >= MAX_SCHEMA_ERRORS {
            return;
        }
        let location = self.documents.get(at.doc as usize).map(|d| d.location.clone()).unwrap_or_default();
        self.errors.push(SchemaError { location, span: at.span(), message: message.into() });
    }

    /// Go one level deeper; `false` (with an error) past [`MAX_NESTING`]. Every `true` is followed by a [`Reading::leave`].
    pub(crate) fn enter(&mut self, at: Loc) -> bool {
        if self.depth >= MAX_NESTING {
            self.error(at, format!("the schema is nested more than {MAX_NESTING} patterns deep"));
            return false;
        }
        self.depth += 1;
        true
    }

    pub(crate) fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// A number that tells element patterns apart.
    pub(crate) fn element_id(&mut self) -> u32 {
        self.elements = self.elements.saturating_add(1);
        self.elements
    }

    /// Count one more pattern or item; `false` (with one error) when the schema has too many.
    pub(crate) fn count(&mut self, at: Loc) -> bool {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > MAX_NODES {
            if !self.full {
                self.full = true;
                self.error(at, format!("the schema is too large: more than {MAX_NODES} patterns"));
            }
            return false;
        }
        true
    }

    pub(crate) fn read_main(&mut self, text: &str, location: &str, syntax: Syntax) -> Option<Pat> {
        let identity = self.loader.identity(location);
        self.read_document(text, location, syntax, "", identity)
    }

    fn read_document(&mut self, text: &str, location: &str, syntax: Syntax, inherited_ns: &str, identity: String) -> Option<Pat> {
        let doc = u32::try_from(self.documents.len()).unwrap_or(u32::MAX);
        self.documents.push(Document { location: location.to_owned() });
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_TOTAL_BYTES {
            self.error(Loc::new(doc, 0..0), format!("the schema is too large: its documents are more than {} MB", MAX_TOTAL_BYTES / (1024 * 1024)));
            return None;
        }
        self.stack.push(identity);
        let read = match syntax {
            Syntax::Xml => xml::read(self, doc, text, location, inherited_ns),
            Syntax::Compact => compact::read(self, doc, text, location, inherited_ns),
        };
        self.stack.pop();
        read
    }

    /// Read what `href` (of an `externalRef` or `include` at `at`, whose base is `base`) names; `inherited_ns` is the `ns` it starts
    /// with.
    pub(crate) fn read_referenced(&mut self, href: &str, base: &str, inherited_ns: &str, at: Loc) -> Option<Pat> {
        if href.contains('#') {
            self.error(at, format!("'{href}' has a fragment identifier, which is not allowed"));
            return None;
        }
        if self.syntax_only {
            return Some(Pat { kind: PatKind::Empty, loc: at });
        }
        if self.documents.len() >= MAX_DOCUMENTS {
            self.error(at, format!("the schema has more than {MAX_DOCUMENTS} documents"));
            return None;
        }
        // The chain of documents is recursion too.
        if self.stack.len() >= 64 {
            self.error(at, "the schema's documents include each other too deeply");
            return None;
        }
        let loaded = match self.loader.load(href, base) {
            Ok(loaded) => loaded,
            Err(why) => {
                self.error(at, format!("'{href}' cannot be read: {why}"));
                return None;
            }
        };
        let identity = self.loader.identity(&loaded.location);
        if self.stack.contains(&identity) {
            self.error(at, format!("'{href}' includes itself"));
            return None;
        }
        let syntax = Syntax::of(&loaded.location, &loaded.text);
        self.read_document(&loaded.text, &loaded.location, syntax, inherited_ns, identity)
    }

    /// What `include` is: the grammar it names, without the `start` and the definitions that the `include` gives itself, and then the
    /// `include`'s own content.
    pub(crate) fn include(&mut self, href: &str, base: &str, inherited_ns: &str, overrides: Vec<Item>, at: Loc) -> Option<Item> {
        if self.syntax_only {
            return Some(Item::Div(overrides));
        }
        let found = self.read_referenced(href, base, inherited_ns, at)?;
        let PatKind::Grammar(mut items) = found.kind else {
            self.error(at, format!("'{href}' is not a grammar, so it cannot be included"));
            return None;
        };
        let mut start = false;
        let mut names = HashSet::new();
        components(&overrides, &mut start, &mut names);
        if start && !remove(&mut items, &|item| matches!(item, Item::Start { .. })) {
            self.error(at, format!("this include overrides start, but '{href}' has no start"));
        }
        let mut missing: Vec<&str> = Vec::new();
        for name in &names {
            if !remove(&mut items, &|item| matches!(item, Item::Define { name: n, .. } if n == name)) {
                missing.push(name);
            }
        }
        missing.sort_unstable();
        for name in missing {
            self.error(at, format!("this include overrides '{name}', but '{href}' does not define it"));
        }
        let mut all = vec![Item::Div(items)];
        all.extend(overrides);
        Some(Item::Div(all))
    }
}

/// Whether the items (and the `div`s in them) have a start, and the names they define.
fn components<'a>(items: &'a [Item], start: &mut bool, names: &mut HashSet<&'a str>) {
    for item in items {
        match item {
            Item::Start { .. } => *start = true,
            Item::Define { name, .. } => {
                names.insert(name.as_str());
            }
            Item::Div(inner) => components(inner, start, names),
        }
    }
}

/// Remove the items (and those in `div`s) that `matches`; whether there was one.
fn remove(items: &mut Vec<Item>, matches: &dyn Fn(&Item) -> bool) -> bool {
    let before = items.len();
    items.retain(|item| !matches(item));
    let mut found = items.len() != before;
    for item in items {
        if let Item::Div(inner) = item {
            found |= remove(inner, matches);
        }
    }
    found
}
