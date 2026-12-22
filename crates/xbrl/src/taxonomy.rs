//! The taxonomy an instance names: the concepts its schema documents declare (name, type, substitution group, period type, abstract),
//! read from the `schemaRef`s and the schema documents they import and include, the calculation and definition linkbases they refer to
//! (the definition arcs of XBRL Dimensions 1.0 become [`crate::dims::Dimensions`]), and the checks of an instance that need them: does a
//! fact's concept exist, is it a number, does its period type fit its context, does it add up, is it dimensionally valid.
//!
//! Reading is bounded (documents, bytes, type chains) and never panics; what cannot be loaded is a warning, and what the instance uses
//! from a namespace that was not loaded is not judged.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;

use xmlcraft_syntax::{Severity, parse};
use xmlcraft_xsd::dom::{self, Dom, El};

use crate::dims::{self, DefArc, Dimensions};
use crate::present::{self, Label, Presentation};
use crate::{Finding, Instance, Kind, Level, Period, XBRLI};

const XS: &str = "http://www.w3.org/2001/XMLSchema";
const LINK: &str = "http://www.xbrl.org/2003/linkbase";
const XLINK: &str = "http://www.w3.org/1999/xlink";
/// The most arcs of linkbases kept, and the most label resources.
const MAX_ARCS: usize = 500_000;
/// The most characters of one label (documentation labels can be long).
const MAX_LABEL: usize = 4000;
const XML: &str = "http://www.w3.org/XML/1998/namespace";
/// The most schema documents read for one instance.
pub const MAX_DOCUMENTS: usize = 500;
/// The most bytes of schema documents read for one instance.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
/// How far a chain of types or substitution groups is followed.
const MAX_CHAIN: usize = 64;

/// Whether a concept is of an instant or of a duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeriodType {
    Instant,
    Duration,
}

/// A concept: a top-level element declaration of a taxonomy schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Concept {
    pub namespace: String,
    pub name: String,
    /// The type as `{namespace}local`, when it has one.
    pub type_name: Option<String>,
    /// The substitution group as `{namespace}local`.
    pub substitution_group: Option<String>,
    pub period_type: Option<PeriodType>,
    pub abstract_concept: bool,
    /// `xbrldt:typedDomainRef` as written (`file.xsd#id`): the domain of a typed dimension.
    pub typed_domain_ref: Option<String>,
}

/// One contributing concept of a calculation and the weight of its arc (a decimal as written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contribution {
    pub concept: String,
    pub weight: String,
}

/// The summation-item relationships from one concept in one extended link role: the concept (as `{namespace}local`) is the sum of
/// the contributing concepts, each times its weight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Calculation {
    pub role: String,
    pub parent: String,
    pub items: Vec<Contribution>,
}

/// Which relationships an extended link states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Calculation,
    Definition,
    Presentation,
    Label,
}

impl LinkKind {
    /// The kind of the link element `local` of the linkbase namespace, and the name of its arcs.
    fn of(local: &str) -> Option<(Self, &'static str)> {
        match local {
            "calculationLink" => Some((Self::Calculation, "calculationArc")),
            "definitionLink" => Some((Self::Definition, "definitionArc")),
            "presentationLink" => Some((Self::Presentation, "presentationArc")),
            "labelLink" => Some((Self::Label, "labelArc")),
            _ => None,
        }
    }
}

/// An extended link as read: locators by label, resources and arcs, before the locators are resolved to concepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawLink {
    pub(crate) kind: LinkKind,
    pub(crate) role: String,
    /// label, href
    pub(crate) locators: Vec<(String, String)>,
    /// label, what it says (the resources of a label link).
    pub(crate) resources: Vec<(String, Label)>,
    pub(crate) arcs: Vec<RawArc>,
}

/// The attributes that make two arcs between the same ends different relationships (XBRL 2.1 3.5.3.9.7.4): all but `use`, `priority`
/// and those of XLink. One that says what it would be anyway is left out, and what looks like a number or a boolean is compared by
/// what it comes to.
fn equivalence(arc: &El) -> String {
    let mut all: Vec<String> = arc
        .attrs
        .iter()
        .filter(|a| a.namespace.as_deref() != Some(XLINK) && !(a.namespace.is_none() && matches!(a.local.as_str(), "use" | "priority")))
        .filter_map(|a| {
            let value = crate::comparable(&a.value);
            let usual = matches!((a.local.as_str(), value.as_str()), ("order", "1") | ("closed", "0") | ("usable", "1"));
            (!usual).then(|| format!("{{{}}}{}={value:?}", a.namespace.as_deref().unwrap_or_default(), a.local))
        })
        .collect();
    all.sort_unstable();
    all.join(" ")
}

/// The arc that holds between two concepts in a role.
struct Winner {
    priority: i64,
    prohibited: bool,
    weight: String,
    order: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawArc {
    pub(crate) from: String,
    pub(crate) to: String,
    weight: String,
    pub(crate) order: String,
    pub(crate) priority: i64,
    pub(crate) prohibited: bool,
    /// What makes it the same relationship as another arc between the same ends, see [`equivalence`].
    pub(crate) equivalence: String,
    /// Its arcrole; the label role a presentation arc asks for; and the XBRL Dimensions attributes of a definition arc, as written.
    pub(crate) arcrole: String,
    pub(crate) preferred_label: Option<String>,
    context_element: Option<String>,
    closed: Option<String>,
    target_role: Option<String>,
    usable: Option<String>,
}

/// Finds a schema document: its resolved location and its text, or why not.
pub trait Loader {
    fn load(&mut self, location: &str, base: &str) -> Result<(String, String), String>;
}

/// What was read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Taxonomy {
    /// By `{namespace}local`.
    pub concepts: HashMap<String, Concept>,
    /// Named types by `{namespace}local` and the type each is derived from.
    types: HashMap<String, String>,
    /// The `decimals` and the `precision` a named type gives the facts that say neither (its attributes' `default` or `fixed`).
    accuracies: HashMap<String, (Option<String>, Option<String>)>,
    /// The target namespaces of the schema documents that were read.
    pub namespaces: HashSet<String>,
    /// The documents read, as they were found.
    pub documents: Vec<String>,
    /// The documents that could not be read and why: what was asked for and the reason.
    pub not_loaded: Vec<(String, String)>,
    /// The summation-item relationships of the calculation linkbases (and those in schema documents) that were read.
    pub calculations: Vec<Calculation>,
    /// The dimensional relationships of the definition linkbases (XBRL Dimensions 1.0).
    pub dimensions: Dimensions,
    /// The labels of each concept (by `{namespace}local`), from the label linkbases.
    pub labels: HashMap<String, Vec<Label>>,
    /// The trees of the presentation linkbases.
    pub presentations: Vec<Presentation>,
    /// The `definition` of each role type.
    roles: HashMap<String, String>,
    /// Label and presentation linkbases, read after everything the checks need.
    later: VecDeque<(String, String)>,
    /// The `id` of each element declaration, with the document and the concept it is in.
    ids: HashMap<String, Vec<(String, String)>>,
    links: Vec<RawLink>,
}

fn attr<'a>(el: &'a El, name: &str) -> Option<&'a str> {
    el.attrs.iter().find(|a| a.namespace.is_none() && a.local == name).map(|a| a.value.as_str())
}

fn attr_ns<'a>(el: &'a El, namespace: &str, name: &str) -> Option<&'a str> {
    el.attrs.iter().find(|a| a.namespace.as_deref() == Some(namespace) && a.local == name).map(|a| a.value.as_str())
}

/// `prefix:local` as `{namespace}local` with the declarations in scope at element `at`.
fn expand(tree: &Dom, at: usize, qname: &str) -> Option<String> {
    let (prefix, local) = match qname.trim().split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, qname.trim()),
    };
    let mut current = Some(at);
    let mut steps = 0;
    while let Some(i) = current {
        let el = tree.elements.get(i)?;
        if let Some((_, ns)) = el.declarations.iter().find(|(p, _)| p.as_deref() == prefix) {
            return Some(format!("{{{ns}}}{local}"));
        }
        steps += 1;
        if steps > 10_000 {
            return None;
        }
        current = el.parent;
    }
    // An unprefixed name with no default namespace is in none.
    prefix.is_none().then(|| format!("{{}}{local}"))
}

fn child<'a>(tree: &'a Dom, el: &El, local: &str) -> Option<(usize, &'a El)> {
    el.children.iter().filter_map(|i| Some((*i, tree.elements.get(*i)?))).find(|(_, c)| c.local == local && c.namespace.as_deref() == Some(XS))
}

impl Taxonomy {
    fn add_document(&mut self, location: &str, text: &str, queue: &mut VecDeque<(String, String)>) {
        let parsed = parse(text);
        if parsed.diagnostics().iter().any(|d| d.severity() == Severity::Error) {
            self.not_loaded.push((location.to_owned(), "it is not well-formed XML".to_owned()));
            return;
        }
        let tree = dom::build(&parsed.syntax());
        let Some(root) = tree.elements.first().filter(|r| {
            (r.local == "schema" && r.namespace.as_deref() == Some(XS)) || (r.local == "linkbase" && r.namespace.as_deref() == Some(LINK))
        }) else {
            self.not_loaded.push((location.to_owned(), "it is not an XML Schema or a linkbase document".to_owned()));
            return;
        };
        let target = attr(root, "targetNamespace").unwrap_or_default().to_owned();
        self.namespaces.insert(target.clone());
        self.documents.push(location.to_owned());
        self.read_links(&tree, location, queue);
        for &i in &root.children {
            let Some(el) = tree.elements.get(i) else { continue };
            if el.namespace.as_deref() != Some(XS) {
                continue;
            }
            match el.local.as_str() {
                "import" | "include" => {
                    if let Some(l) = attr(el, "schemaLocation").filter(|l| !l.trim().is_empty()) {
                        queue.push_back((l.trim().to_owned(), location.to_owned()));
                    }
                }
                "element" => {
                    let Some(name) = attr(el, "name") else { continue };
                    let period_type = match attr_ns(el, XBRLI, "periodType") {
                        Some("instant") => Some(PeriodType::Instant),
                        Some("duration") => Some(PeriodType::Duration),
                        _ => None,
                    };
                    let concept = Concept {
                        namespace: target.clone(),
                        name: name.to_owned(),
                        type_name: attr(el, "type").and_then(|t| expand(&tree, i, t)),
                        substitution_group: attr(el, "substitutionGroup").and_then(|t| expand(&tree, i, t)),
                        period_type,
                        abstract_concept: matches!(attr(el, "abstract").map(str::trim), Some("true" | "1")),
                        typed_domain_ref: attr_ns(el, dims::XBRLDT, "typedDomainRef").map(|r| r.trim().to_owned()),
                    };
                    if let Some(id) = attr(el, "id") {
                        self.ids.entry(id.to_owned()).or_default().push((location.to_owned(), format!("{{{target}}}{name}")));
                    }
                    self.concepts.insert(format!("{{{target}}}{name}"), concept);
                }
                "complexType" | "simpleType" => {
                    let Some(name) = attr(el, "name") else { continue };
                    // The type it is derived from: `simpleContent` / `restriction` / `extension`, or a simple type's `restriction`.
                    let derivation = match child(&tree, el, "simpleContent") {
                        Some((_, content)) => child(&tree, content, "restriction").or_else(|| child(&tree, content, "extension")),
                        None => child(&tree, el, "restriction"),
                    };
                    if let Some((at, d)) = derivation
                        && let Some(base) = attr(d, "base").and_then(|b| expand(&tree, at, b))
                    {
                        self.types.insert(format!("{{{target}}}{name}"), base);
                    }
                    if let Some((_, d)) = derivation {
                        let given = |which: &str| {
                            d.children
                                .iter()
                                .filter_map(|i| tree.elements.get(*i))
                                .filter(|a| a.local == "attribute" && a.namespace.as_deref() == Some(XS) && attr(a, "name") == Some(which))
                                .find_map(|a| attr(a, "fixed").or_else(|| attr(a, "default")))
                                .map(str::to_owned)
                        };
                        let accuracy = (given("decimals"), given("precision"));
                        if accuracy != (None, None) {
                            self.accuracies.insert(format!("{{{target}}}{name}"), accuracy);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The calculation and definition linkbases a schema document refers to are queued, and the calculation and definition links in the
    /// document (a linkbase, or one in the `appinfo` of a schema) are kept to be resolved once every schema has been read.
    fn read_links(&mut self, tree: &Dom, location: &str, queue: &mut VecDeque<(String, String)>) {
        for el in &tree.elements {
            if el.namespace.as_deref() != Some(LINK) {
                continue;
            }
            match el.local.as_str() {
                "linkbaseRef" => {
                    let role = attr_ns(el, XLINK, "role");
                    if let Some(href) = attr_ns(el, XLINK, "href").filter(|h| !h.trim().is_empty()) {
                        let entry = (href.trim().to_owned(), location.to_owned());
                        match role.map(|r| r.rsplit('/').next().unwrap_or(r)) {
                            None | Some("calculationLinkbaseRef" | "definitionLinkbaseRef") => queue.push_back(entry),
                            Some("labelLinkbaseRef" | "presentationLinkbaseRef") => self.later.push_back(entry),
                            _ => {}
                        }
                    }
                }
                "roleType" => {
                    let definition = el.children.iter().filter_map(|i| tree.elements.get(*i)).find(|c| c.local == "definition");
                    if let (Some(uri), Some(definition)) = (attr(el, "roleURI"), definition) {
                        let text = tree.all_text.get(definition.deep.clone()).unwrap_or_default().trim();
                        if !text.is_empty() {
                            self.roles.insert(uri.trim().to_owned(), text.chars().take(MAX_LABEL).collect());
                        }
                    }
                }
                local => {
                    let Some((kind, arc_name)) = LinkKind::of(local) else { continue };
                    let mut link = RawLink {
                        kind,
                        role: attr_ns(el, XLINK, "role").unwrap_or("http://www.xbrl.org/2003/role/link").to_owned(),
                        locators: Vec::new(),
                        resources: Vec::new(),
                        arcs: Vec::new(),
                    };
                    let language = attr_ns(el, XML, "lang").or_else(|| tree.elements.first().and_then(|r| attr_ns(r, XML, "lang")));
                    for c in el.children.iter().filter_map(|i| tree.elements.get(*i)) {
                        if c.namespace.as_deref() != Some(LINK) {
                            continue;
                        }
                        match c.local.as_str() {
                            "loc" => {
                                if let (Some(label), Some(href)) = (attr_ns(c, XLINK, "label"), attr_ns(c, XLINK, "href")) {
                                    link.locators.push((label.to_owned(), href.to_owned()));
                                }
                            }
                            "label" if kind == LinkKind::Label => {
                                if let Some(label) = attr_ns(c, XLINK, "label") {
                                    let text = tree.all_text.get(c.deep.clone()).unwrap_or_default();
                                    let says = Label {
                                        role: attr_ns(c, XLINK, "role").unwrap_or(present::STANDARD_LABEL).trim().to_owned(),
                                        lang: attr_ns(c, XML, "lang").or(language).unwrap_or_default().trim().to_owned(),
                                        text: text.trim().chars().take(MAX_LABEL).collect(),
                                    };
                                    link.resources.push((label.to_owned(), says));
                                }
                            }
                            local if local == arc_name => {
                                if let (Some(from), Some(to)) = (attr_ns(c, XLINK, "from"), attr_ns(c, XLINK, "to")) {
                                    let dim = |name: &str| attr_ns(c, dims::XBRLDT, name).map(|v| v.trim().to_owned());
                                    link.arcs.push(RawArc {
                                        from: from.to_owned(),
                                        to: to.to_owned(),
                                        weight: attr(c, "weight").unwrap_or("1").to_owned(),
                                        order: attr(c, "order").unwrap_or("1").to_owned(),
                                        priority: attr(c, "priority").and_then(|p| p.trim().parse().ok()).unwrap_or(0),
                                        prohibited: attr(c, "use").map(str::trim) == Some("prohibited"),
                                        equivalence: equivalence(c),
                                        arcrole: attr_ns(c, XLINK, "arcrole").unwrap_or_default().trim().to_owned(),
                                        preferred_label: attr(c, "preferredLabel").map(|p| p.trim().to_owned()),
                                        context_element: dim("contextElement"),
                                        closed: dim("closed"),
                                        target_role: dim("targetRole"),
                                        usable: dim("usable"),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    if self.links.iter().map(|l| l.arcs.len() + l.resources.len()).sum::<usize>() < MAX_ARCS {
                        self.links.push(link);
                    }
                }
            }
        }
    }

    /// The concept an `href` (`file.xsd#id`) of the linkbase in `document` points at: the element declaration with that `id`; when
    /// several documents use it, the one whose location ends with the file part of the `href`.
    fn concept_at(&self, href: &str) -> Option<&str> {
        let (file, id) = href.split_once('#')?;
        let candidates = self.ids.get(id.trim())?;
        match candidates.as_slice() {
            [only] => Some(only.1.as_str()),
            many => {
                let name = file.rsplit('/').next().filter(|n| !n.is_empty())?;
                many.iter().find(|(doc, _)| doc.rsplit('/').next() == Some(name)).map(|(_, key)| key.as_str())
            }
        }
    }

    /// Resolve the calculation links read to relationships between concepts. An arc is dropped when an equivalent one with a priority
    /// at least as high prohibits it.
    fn resolve_calculations(&mut self) {
        // (role, from, to, equivalence) -> the arc that wins (the highest priority; prohibiting wins a tie), with its weight and order.
        let mut best: HashMap<(String, String, String, String), Winner> = HashMap::new();
        for link in self.links.iter().filter(|l| l.kind == LinkKind::Calculation) {
            let at = |label: &str| -> Vec<&str> {
                link.locators.iter().filter(|(l, _)| l == label).filter_map(|(_, href)| self.concept_at(href)).collect()
            };
            for arc in &link.arcs {
                for from in at(&arc.from) {
                    for to in at(&arc.to) {
                        let key = (link.role.clone(), from.to_owned(), to.to_owned(), arc.equivalence.clone());
                        let entry =
                            Winner { priority: arc.priority, prohibited: arc.prohibited, weight: arc.weight.clone(), order: arc.order.clone() };
                        let wins = best
                            .get(&key)
                            .is_none_or(|w| arc.priority > w.priority || (arc.priority == w.priority && arc.prohibited && !w.prohibited));
                        if wins {
                            best.insert(key, entry);
                        }
                    }
                }
            }
        }
        // Of the relationships left between the same ends, the one with the highest priority counts (then the first as written).
        let mut kept: Vec<_> = best.into_iter().filter(|(_, winner)| !winner.prohibited).collect();
        kept.sort_by(|a, b| b.1.priority.cmp(&a.1.priority).then_with(|| a.0.cmp(&b.0)));
        let mut pairs = HashSet::new();
        let mut by_parent: HashMap<(String, String), Vec<(f64, Contribution)>> = HashMap::new();
        for ((role, from, to, _), Winner { weight, order, .. }) in kept {
            if pairs.insert((role.clone(), from.clone(), to.clone())) {
                by_parent.entry((role, from)).or_default().push((order.trim().parse().unwrap_or(1.0), Contribution { concept: to, weight }));
            }
        }
        let mut calculations: Vec<Calculation> = by_parent
            .into_iter()
            .map(|((role, parent), mut items)| {
                items.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.concept.cmp(&b.1.concept)));
                Calculation { role, parent, items: items.into_iter().map(|(_, c)| c).collect() }
            })
            .collect();
        calculations.sort_by(|a, b| (&a.role, &a.parent).cmp(&(&b.role, &b.parent)));
        self.calculations = calculations;
    }

    /// Resolve the definition links read to the dimensional relationships between concepts (an arc that a later one with the same ends,
    /// role and arcrole and a priority at least as high prohibits is dropped, as for calculation arcs), and build the dimensional model.
    fn resolve_definitions(&mut self) {
        // (role, arcrole, from, to, equivalence) -> the arc that wins: its priority, whether it prohibits, and the relationship.
        type Key = (String, String, String, String, String);
        let mut best: HashMap<Key, (i64, bool, DefArc)> = HashMap::new();
        let mut first_seen: HashMap<Key, usize> = HashMap::new();
        for link in self.links.iter().filter(|l| l.kind == LinkKind::Definition) {
            let at = |label: &str| -> Vec<&str> {
                link.locators.iter().filter(|(l, _)| l == label).filter_map(|(_, href)| self.concept_at(href)).collect()
            };
            for arc in &link.arcs {
                let Some(arcrole) = dims::Arcrole::from_uri(&arc.arcrole) else { continue };
                for from in at(&arc.from) {
                    for to in at(&arc.to) {
                        let key = (link.role.clone(), arc.arcrole.clone(), from.to_owned(), to.to_owned(), arc.equivalence.clone());
                        let wins = best.get(&key).is_none_or(|w| arc.priority > w.0 || (arc.priority == w.0 && arc.prohibited && !w.1));
                        if wins {
                            let def = DefArc {
                                role: link.role.clone(),
                                arcrole,
                                from: from.to_owned(),
                                to: to.to_owned(),
                                context_element: arc.context_element.clone(),
                                closed: arc.closed.clone(),
                                target_role: arc.target_role.clone().filter(|r| !r.is_empty()),
                                usable: arc.usable.clone(),
                            };
                            let n = first_seen.len();
                            first_seen.entry(key.clone()).or_insert(n);
                            best.insert(key, (arc.priority, arc.prohibited, def));
                        }
                    }
                }
            }
        }
        // Of the relationships left between the same ends the one with the highest priority counts, and they come in the order they
        // were first read, so that what the model says comes out the same each time.
        let mut kept: Vec<(i64, usize, DefArc)> = best
            .into_iter()
            .filter(|(_, (_, prohibited, _))| !prohibited)
            .map(|(key, (priority, _, arc))| (priority, first_seen.get(&key).copied().unwrap_or(usize::MAX), arc))
            .collect();
        kept.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut pairs = HashSet::new();
        kept.retain(|(_, _, a)| pairs.insert((a.role.clone(), a.arcrole, a.from.clone(), a.to.clone())));
        kept.sort_by_key(|(_, n, _)| *n);
        self.dimensions = dims::build(self, kept.into_iter().map(|(_, _, a)| a).collect());
    }

    /// Whether the substitution group chain of `concept` reaches `group` (`{namespace}local`), followed at most [`MAX_CHAIN`] steps.
    pub fn in_substitution_group(&self, concept: &Concept, group: &str) -> bool {
        let mut current = concept.substitution_group.as_deref();
        for _ in 0..MAX_CHAIN {
            let Some(g) = current else { return false };
            if g == group {
                return true;
            }
            current = self.concepts.get(g).and_then(|c| c.substitution_group.as_deref());
        }
        false
    }

    /// Whether the type `{namespace}local` is a number: `Some(true)` for the numeric types of XBRL and XML Schema (and what is derived
    /// from them), `Some(false)` for the others that the chain reaches, none when the chain ends at a type that was not read.
    pub fn is_numeric_type(&self, type_name: &str) -> Option<bool> {
        let mut current = type_name.to_owned();
        for _ in 0..MAX_CHAIN {
            if let Some(local) = current.strip_prefix(&format!("{{{XBRLI}}}")) {
                return Some(numeric_item_type(local));
            }
            if let Some(local) = current.strip_prefix(&format!("{{{XS}}}")) {
                return Some(numeric_xs_type(local));
            }
            current = self.types.get(&current)?.clone();
        }
        None
    }

    /// Whether the type is an amount of money (`xbrli:monetaryItemType` or derived from it).
    fn is_monetary_type(&self, type_name: &str) -> bool {
        let mut current = type_name;
        for _ in 0..MAX_CHAIN {
            if current.strip_prefix(&format!("{{{XBRLI}}}")) == Some("monetaryItemType") {
                return true;
            }
            let Some(base) = self.types.get(current) else { break };
            current = base;
        }
        false
    }

    /// The `decimals` and `precision` the type of `concept` gives a fact that says neither.
    pub(crate) fn accuracy(&self, concept: &str) -> (Option<&str>, Option<&str>) {
        let mut current = self.concepts.get(concept).and_then(|c| c.type_name.as_deref());
        for _ in 0..MAX_CHAIN {
            let Some(name) = current else { break };
            if let Some((decimals, precision)) = self.accuracies.get(name) {
                return (decimals.as_deref(), precision.as_deref());
            }
            current = self.types.get(name).map(String::as_str);
        }
        (None, None)
    }

    /// Whether the type is a floating point number, which may be written with an exponent or be infinite.
    fn is_float_type(&self, type_name: &str) -> bool {
        let mut current = type_name.to_owned();
        for _ in 0..MAX_CHAIN {
            if let Some(local) = current.strip_prefix(&format!("{{{XBRLI}}}")) {
                return matches!(local, "floatItemType" | "doubleItemType");
            }
            if let Some(local) = current.strip_prefix(&format!("{{{XS}}}")) {
                return matches!(local, "float" | "double");
            }
            let Some(base) = self.types.get(&current) else { break };
            current = base.clone();
        }
        false
    }

    /// Whether the concept is an item (not a tuple): its substitution group chain reaches `xbrli:item`; none when it does not end at one.
    pub fn is_item(&self, concept: &Concept) -> Option<bool> {
        let mut group = concept.substitution_group.clone();
        for _ in 0..MAX_CHAIN {
            let g = group?;
            if g == format!("{{{XBRLI}}}item") {
                return Some(true);
            }
            if g == format!("{{{XBRLI}}}tuple") {
                return Some(false);
            }
            group = self.concepts.get(&g)?.substitution_group.clone();
        }
        None
    }
}

fn numeric_item_type(local: &str) -> bool {
    matches!(
        local,
        "decimalItemType"
            | "floatItemType"
            | "doubleItemType"
            | "monetaryItemType"
            | "sharesItemType"
            | "pureItemType"
            | "integerItemType"
            | "nonPositiveIntegerItemType"
            | "negativeIntegerItemType"
            | "longItemType"
            | "intItemType"
            | "shortItemType"
            | "byteItemType"
            | "nonNegativeIntegerItemType"
            | "unsignedLongItemType"
            | "unsignedIntItemType"
            | "unsignedShortItemType"
            | "unsignedByteItemType"
            | "positiveIntegerItemType"
    )
}

fn numeric_xs_type(local: &str) -> bool {
    matches!(
        local,
        "decimal"
            | "float"
            | "double"
            | "integer"
            | "nonPositiveInteger"
            | "negativeInteger"
            | "long"
            | "int"
            | "short"
            | "byte"
            | "nonNegativeInteger"
            | "unsignedLong"
            | "unsignedInt"
            | "unsignedShort"
            | "unsignedByte"
            | "positiveInteger"
    )
}

/// Read the taxonomy the `schema_refs` of an instance (found at `base`) name, and the schema documents those import and include.
pub fn load(schema_refs: &[String], base: &str, loader: &mut dyn Loader) -> Taxonomy {
    let mut taxonomy = Taxonomy::default();
    let mut queue: VecDeque<(String, String)> = schema_refs.iter().map(|r| (r.clone(), base.to_owned())).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut bytes = 0usize;
    while let Some((location, from)) = queue.pop_front().or_else(|| taxonomy.later.pop_front()) {
        if taxonomy.documents.len() >= MAX_DOCUMENTS || bytes >= MAX_BYTES {
            taxonomy.not_loaded.push((location, "the taxonomy is too large to read here".to_owned()));
            break;
        }
        match loader.load(&location, &from) {
            Ok((found, text)) => {
                if !seen.insert(found.clone()) {
                    continue;
                }
                bytes = bytes.saturating_add(text.len());
                taxonomy.add_document(&found, &text, &mut queue);
            }
            Err(why) => taxonomy.not_loaded.push((location, why)),
        }
    }
    taxonomy.resolve_calculations();
    taxonomy.resolve_definitions();
    taxonomy.labels = present::labels(&taxonomy.links, |href| taxonomy.concept_at(href));
    taxonomy.presentations = present::presentations(&taxonomy.links, |href| taxonomy.concept_at(href), &taxonomy.roles);
    taxonomy.links.clear();
    taxonomy
}

fn namespace_of(concept_key: &str) -> &str {
    concept_key.strip_prefix('{').and_then(|r| r.split_once('}')).map_or("", |(ns, _)| ns)
}

/// What is wrong with the facts of `instance` that the `taxonomy` can say: a concept it does not declare, an abstract concept used for a
/// fact, a number with no unit (or a unit on what is not a number), an instant concept in a duration context (or the other way
/// round), a number with no `decimals` or `precision`; and what could not be read of the taxonomy.
pub fn check_taxonomy(instance: &Instance, taxonomy: &Taxonomy) -> Vec<Finding> {
    let mut found: Vec<Finding> = Vec::new();
    let mut add = |code: &'static str, level: Level, message: String, span: Range<usize>| found.push(Finding { code, level, message, span });
    for (location, why) in &taxonomy.not_loaded {
        add("xbrl.taxonomy-not-loaded", Level::Warning, format!("The taxonomy document {location} could not be read: {why}."), 0..0);
    }
    if instance.schema_refs.is_empty() && instance.kind == Kind::Instance {
        return found;
    }
    let contexts: HashMap<&str, &crate::Context> = instance.contexts.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut missing_namespaces: HashSet<String> = HashSet::new();
    for fact in &instance.facts {
        let ns = namespace_of(&fact.concept);
        if !taxonomy.namespaces.contains(ns) {
            // A namespace the taxonomy does not declare: not judged, but said once (the instance's own namespaces for XBRL itself are
            // not concepts).
            // (When no schema document could be read at all, the warning above says so: that is not repeated for every namespace.)
            if ns != XBRLI && !taxonomy.documents.is_empty() && missing_namespaces.insert(ns.to_owned()) {
                add(
                    "xbrl.taxonomy-namespace-missing",
                    Level::Warning,
                    format!("No schema document that was read declares the namespace {ns}: the concepts in it are not checked."),
                    fact.span.clone(),
                );
            }
            continue;
        }
        let Some(concept) = taxonomy.concepts.get(&fact.concept) else {
            add("xbrl.unknown-concept", Level::Error, format!("The taxonomy does not declare the concept {}.", fact.name), fact.span.clone());
            continue;
        };
        if concept.abstract_concept {
            add("xbrl.abstract-fact", Level::Error, format!("The concept {} is abstract: it cannot have a fact.", fact.name), fact.span.clone());
        }
        if taxonomy.is_item(concept) == Some(false) {
            continue;
        }
        let numeric = concept.type_name.as_deref().and_then(|t| taxonomy.is_numeric_type(t));
        if let Some(numeric) = numeric
            && !fact.nil
        {
            match (numeric, fact.unit_ref.is_some()) {
                (true, false) => {
                    add("xbrl.numeric-needs-unit", Level::Error, format!("The fact {} is a number and has no unitRef.", fact.name), fact.span.clone())
                }
                (false, true) => add(
                    "xbrl.unit-on-non-numeric",
                    Level::Error,
                    format!("The fact {} is not a number and has a unitRef.", fact.name),
                    fact.span.clone(),
                ),
                _ => {}
            }
            // (An exponent or an infinity is a number only for a float or a double; what is no number at all is already said.)
            let exponent = fact.value.contains(['e', 'E', 'N']);
            if numeric
                && exponent
                && fact.unit_ref.is_some()
                && fact.value_problem.is_none()
                && crate::is_number(&fact.value)
                && !concept.type_name.as_deref().is_some_and(|t| taxonomy.is_float_type(t))
            {
                add(
                    "xbrl.bad-number",
                    Level::Error,
                    format!("The value {:?} of {} is not a decimal number.", fact.value, fact.name),
                    fact.span.clone(),
                );
            }
            // (A measure of the ISO 4217 namespace is kept as its code alone, any other with its namespace.)
            let currency = |measure: &str| measure.len() == 3 && measure.bytes().all(|b| b.is_ascii_uppercase());
            if concept.type_name.as_deref().is_some_and(|t| taxonomy.is_monetary_type(t))
                && let Some(unit) = fact.unit_ref.as_deref().and_then(|id| instance.units.iter().find(|u| u.id == id))
                && !currency(&unit.measure)
            {
                add(
                    "xbrl.unit-not-currency",
                    Level::Error,
                    format!("{} is an amount of money: its unit is one ISO 4217 currency, not {}.", fact.name, unit.measure),
                    fact.span.clone(),
                );
            }
            if numeric && fact.decimals.is_none() && fact.precision.is_none() && taxonomy.accuracy(&fact.concept) == (None, None) {
                add(
                    "xbrl.numeric-needs-precision",
                    Level::Error,
                    format!("The fact {} is a number and has neither decimals nor precision.", fact.name),
                    fact.span.clone(),
                );
            }
        }
        if let (Some(period_type), Some(context)) = (concept.period_type, fact.context_ref.as_deref().and_then(|c| contexts.get(c))) {
            let fits = matches!(
                (&context.period, period_type),
                (Some(Period::Instant(_)), PeriodType::Instant) | (Some(Period::Duration(..) | Period::Forever), PeriodType::Duration) | (None, _)
            );
            if !fits {
                let wanted = if period_type == PeriodType::Instant { "an instant" } else { "a duration" };
                add(
                    "xbrl.period-type",
                    Level::Error,
                    format!(
                        "The concept {} is for {wanted}, and the context {} has the period {}.",
                        fact.name,
                        context.id,
                        context.period.as_ref().map_or_else(String::new, Period::label)
                    ),
                    fact.span.clone(),
                );
            }
        }
    }
    found.extend(crate::calc::check_calculations(instance, taxonomy));
    found.extend(crate::dims::check_dimensions(instance, taxonomy));
    found
}
