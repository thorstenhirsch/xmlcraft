//! Names, and the terms a content model is made of: an element, or a wildcard that lets in the elements of some namespaces.

use std::sync::Arc;

/// A qualified name: the namespace name (`None` for no namespace) and the local name.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name {
    pub namespace: Option<String>,
    pub local: String,
}

impl Name {
    pub fn new(namespace: Option<&str>, local: &str) -> Self {
        Self { namespace: namespace.map(str::to_owned), local: local.to_owned() }
    }

    /// A name in no namespace (all a DTD has).
    pub fn local(local: &str) -> Self {
        Self::new(None, local)
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.namespace {
            Some(ns) => write!(f, "{{{ns}}}{}", self.local),
            None => f.write_str(&self.local),
        }
    }
}

/// Which namespaces a wildcard lets in (XML Schema, "Wildcard Schema Component", its namespace constraint).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamespaceConstraint {
    /// `##any`: every namespace, and no namespace.
    Any,
    /// Every namespace but those listed; `None` in the list is no namespace. (`##other` is the target namespace of the schema and no
    /// namespace; XSD 1.1 `notNamespace` is any list.)
    Not(Vec<Option<String>>),
    /// A list of namespaces; `None` in it is no namespace (`##local`).
    Set(Vec<Option<String>>),
}

impl NamespaceConstraint {
    /// Whether an element in `namespace` is let in.
    pub fn allows(&self, namespace: Option<&str>) -> bool {
        match self {
            NamespaceConstraint::Any => true,
            NamespaceConstraint::Not(list) => !list.iter().any(|n| n.as_deref() == namespace),
            NamespaceConstraint::Set(list) => list.iter().any(|n| n.as_deref() == namespace),
        }
    }

    /// Whether some namespace is let in by both.
    pub fn overlaps(&self, other: &NamespaceConstraint) -> bool {
        use NamespaceConstraint::{Any, Not, Set};
        match (self, other) {
            (Any, Set(list)) | (Set(list), Any) => !list.is_empty(),
            (Any, _) | (_, Any) => true,
            // There are always namespaces besides the ones two finite lists name.
            (Not(_), Not(_)) => true,
            (Not(_), Set(list)) | (Set(list), Not(_)) => list.iter().any(|n| self.allows(n.as_deref()) && other.allows(n.as_deref())),
            (Set(a), Set(b)) => a.iter().any(|n| b.contains(n)),
        }
    }
}

/// A wildcard of a content model: the namespaces it lets in, less some names (XSD 1.1 `notQName`, with `##defined` and
/// `##definedSibling` spelt out as the names they stand for).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wildcard {
    pub namespaces: NamespaceConstraint,
    /// The names it does not let in, sorted and without repeats (see [`Wildcard::except`]). Shared: a schema's `##defined` is the same
    /// long list for every wildcard that has it.
    except: Arc<[Name]>,
}

impl Wildcard {
    pub fn new(namespaces: NamespaceConstraint) -> Self {
        Self { namespaces, except: Arc::from(Vec::new()) }
    }

    /// The same wildcard, not letting in `names` either.
    pub fn except(mut self, names: impl IntoIterator<Item = Name>) -> Self {
        let mut all: Vec<Name> = self.except.iter().cloned().chain(names).collect();
        all.sort_unstable();
        all.dedup();
        self.except = Arc::from(all);
        self
    }

    /// The same wildcard, not letting in `names` either: a list that is shared, and used as it is when the wildcard leaves out nothing
    /// else and the list is sorted without repeats.
    pub fn except_shared(self, names: &Arc<[Name]>) -> Self {
        if self.except.is_empty() && names.windows(2).all(|w| w.first() < w.get(1)) {
            return Self { except: Arc::clone(names), ..self };
        }
        self.except(names.iter().cloned())
    }

    /// The names it does not let in, sorted.
    pub fn excepted(&self) -> &[Name] {
        &self.except
    }

    /// Whether an element called `name` is let in.
    pub fn allows(&self, name: &Name) -> bool {
        self.namespaces.allows(name.namespace.as_deref()) && self.except.binary_search(name).is_err()
    }

    /// Whether some name is let in by both. The names taken out are finitely many, and a namespace has infinitely many names, so only
    /// the namespaces count.
    pub fn overlaps(&self, other: &Wildcard) -> bool {
        self.namespaces.overlaps(&other.namespaces)
    }
}

impl From<NamespaceConstraint> for Wildcard {
    fn from(namespaces: NamespaceConstraint) -> Self {
        Self::new(namespaces)
    }
}

/// What a particle of a content model stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// The element with this name.
    Element(Name),
    /// Any element the wildcard lets in.
    Wildcard(Wildcard),
}

impl Term {
    /// Whether an element called `name` is this term.
    pub fn matches(&self, name: &Name) -> bool {
        match self {
            Term::Element(n) => n == name,
            Term::Wildcard(w) => w.allows(name),
        }
    }

    /// Whether some element name is matched by both terms: two particles that can compete for the same element
    /// ("Unique Particle Attribution").
    pub fn overlaps(&self, other: &Term) -> bool {
        match (self, other) {
            (Term::Element(a), Term::Element(b)) => a == b,
            (Term::Element(n), Term::Wildcard(w)) | (Term::Wildcard(w), Term::Element(n)) => w.allows(n),
            (Term::Wildcard(a), Term::Wildcard(b)) => a.overlaps(b),
        }
    }
}

impl std::fmt::Display for Term {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |f: &mut std::fmt::Formatter<'_>, list: &[Option<String>]| -> std::fmt::Result {
            f.write_str("{")?;
            for (i, ns) in list.iter().enumerate() {
                if i > 0 {
                    f.write_str(" ")?;
                }
                f.write_str(ns.as_deref().unwrap_or("##local"))?;
            }
            f.write_str("}")
        };
        match self {
            Term::Element(name) => name.fmt(f),
            Term::Wildcard(w) => {
                match &w.namespaces {
                    NamespaceConstraint::Any => f.write_str("##any")?,
                    NamespaceConstraint::Not(l) => {
                        f.write_str("not ")?;
                        list(f, l)?;
                        f.write_str(":*")?;
                    }
                    NamespaceConstraint::Set(l) => {
                        list(f, l)?;
                        f.write_str(":*")?;
                    }
                }
                // The names it leaves out (`notQName`), the first few of them.
                const SHOWN: usize = 3;
                if !w.except.is_empty() {
                    f.write_str(" except ")?;
                    for (i, name) in w.except.iter().take(SHOWN).enumerate() {
                        if i > 0 {
                            f.write_str(" ")?;
                        }
                        name.fmt(f)?;
                    }
                    if w.except.len() > SHOWN {
                        write!(f, " and {} more", w.except.len() - SHOWN)?;
                    }
                }
                Ok(())
            }
        }
    }
}
