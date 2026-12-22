//! What a taxonomy says for people: the label linkbases (XBRL 2.1 5.2.2: what a concept is called, per role and language) and the
//! presentation linkbases (5.2.4: the trees a report is laid out by), and the facts of an instance laid out by those trees.
//!
//! An arc is dropped when an equivalent one with a priority at least as high prohibits it. Trees are walked without recursion, a
//! concept is not entered again below itself, and the rows of all trees together are bounded.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;

use crate::taxonomy::{LinkKind, RawLink, Taxonomy};
use crate::{Context, Instance, Period};

/// The role of the standard label.
pub const STANDARD_LABEL: &str = "http://www.xbrl.org/2003/role/label";
const PERIOD_START: &str = "http://www.xbrl.org/2003/role/periodStartLabel";
const PERIOD_END: &str = "http://www.xbrl.org/2003/role/periodEndLabel";
const CONCEPT_LABEL: &str = "http://www.xbrl.org/2003/arcrole/concept-label";
const PARENT_CHILD: &str = "http://www.xbrl.org/2003/arcrole/parent-child";

/// The most rows of all presentation trees together (a concept with several parents is listed under each).
const MAX_ROWS: usize = 100_000;
/// The most periods shown beside each other.
pub const MAX_COLUMNS: usize = 8;

/// A label of a concept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub role: String,
    /// The `xml:lang`, empty when there is none.
    pub lang: String,
    pub text: String,
}

/// One concept at its place in a presentation tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentationRow {
    pub depth: usize,
    /// `{namespace}local`.
    pub concept: String,
    /// The label role the arc asks for.
    pub preferred_label: Option<String>,
}

/// The presentation tree of one extended link role, its rows in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub role: String,
    /// The `definition` of the role type, when the taxonomy declares one.
    pub title: Option<String>,
    pub rows: Vec<PresentationRow>,
}

/// The labels in `language` come first, then those of the same primary language, then English, then any.
fn language_rank(lang: &str, language: &str) -> u8 {
    let primary = |tag: &str| tag.split('-').next().unwrap_or_default().to_ascii_lowercase();
    if lang.eq_ignore_ascii_case(language) {
        0
    } else if primary(lang) == primary(language) {
        1
    } else if primary(lang) == "en" {
        2
    } else {
        3
    }
}

impl Taxonomy {
    /// What `concept` (`{namespace}local`) is called: its label of `role` (else the standard one) in `language` or the nearest to it.
    pub fn label(&self, concept: &str, role: Option<&str>, language: &str) -> Option<&str> {
        let labels = self.labels.get(concept)?;
        let of = |role: &str| labels.iter().filter(|l| l.role == role).min_by_key(|l| language_rank(&l.lang, language)).map(|l| l.text.as_str());
        role.and_then(of).or_else(|| of(STANDARD_LABEL))
    }
}

/// The relationships of the label linkbases.
pub(crate) fn labels<'a>(links: &[RawLink], concept_at: impl Fn(&str) -> Option<&'a str>) -> HashMap<String, Vec<Label>> {
    // What a label relationship is between: the concept, and the role, language and text of the label.
    type Says<'k> = (&'k str, &'k str, &'k str, &'k str);
    // When it was first seen, its priority and whether it prohibits.
    let mut best: HashMap<Says<'_>, (usize, i64, bool)> = HashMap::new();
    for link in links.iter().filter(|l| l.kind == LinkKind::Label) {
        let mut resources: HashMap<&str, Vec<&Label>> = HashMap::new();
        for (name, label) in &link.resources {
            resources.entry(name.as_str()).or_default().push(label);
        }
        let mut concepts: HashMap<&str, Vec<&str>> = HashMap::new();
        for (name, href) in &link.locators {
            if let Some(concept) = concept_at(href) {
                concepts.entry(name.as_str()).or_default().push(concept);
            }
        }
        for arc in link.arcs.iter().filter(|a| a.arcrole == CONCEPT_LABEL) {
            for concept in concepts.get(arc.from.as_str()).into_iter().flatten() {
                for label in resources.get(arc.to.as_str()).into_iter().flatten() {
                    let n = best.len();
                    let key = (*concept, label.role.as_str(), label.lang.as_str(), label.text.as_str());
                    let entry = best.entry(key).or_insert((n, arc.priority, arc.prohibited));
                    if arc.priority > entry.1 || (arc.priority == entry.1 && arc.prohibited) {
                        (entry.1, entry.2) = (arc.priority, arc.prohibited);
                    }
                }
            }
        }
    }
    let mut kept: Vec<_> = best.into_iter().filter(|(_, (_, _, prohibited))| !prohibited).collect();
    kept.sort_by_key(|(_, (n, _, _))| *n);
    let mut out: HashMap<String, Vec<Label>> = HashMap::new();
    for ((concept, role, lang, text), _) in kept {
        out.entry(concept.to_owned()).or_default().push(Label { role: role.to_owned(), lang: lang.to_owned(), text: text.to_owned() });
    }
    out
}

/// The trees of the presentation linkbases, one for each role, in the order of their titles.
pub(crate) fn presentations<'a>(
    links: &[RawLink],
    concept_at: impl Fn(&str) -> Option<&'a str>,
    titles: &HashMap<String, String>,
) -> Vec<Presentation> {
    // role -> (parent, child, preferred, equivalence) -> the arc that wins: when first seen, priority, prohibited, order.
    type Arcs<'k> = HashMap<(&'k str, &'k str, Option<&'k str>, &'k str), (usize, i64, bool, f64)>;
    let mut roles: HashMap<&str, Arcs<'_>> = HashMap::new();
    for link in links.iter().filter(|l| l.kind == LinkKind::Presentation) {
        let mut concepts: HashMap<&str, Vec<&str>> = HashMap::new();
        for (name, href) in &link.locators {
            if let Some(concept) = concept_at(href) {
                concepts.entry(name.as_str()).or_default().push(concept);
            }
        }
        let arcs = roles.entry(link.role.as_str()).or_default();
        for arc in link.arcs.iter().filter(|a| a.arcrole == PARENT_CHILD) {
            let order: f64 = arc.order.trim().parse().ok().filter(|o: &f64| o.is_finite()).unwrap_or(1.0);
            for parent in concepts.get(arc.from.as_str()).into_iter().flatten() {
                for child in concepts.get(arc.to.as_str()).into_iter().flatten() {
                    let n = arcs.len();
                    let key = (*parent, *child, arc.preferred_label.as_deref(), arc.equivalence.as_str());
                    let entry = arcs.entry(key).or_insert((n, arc.priority, arc.prohibited, order));
                    if arc.priority > entry.1 || (arc.priority == entry.1 && arc.prohibited && !entry.2) {
                        *entry = (entry.0, arc.priority, arc.prohibited, order);
                    }
                }
            }
        }
    }
    let mut left = MAX_ROWS;
    let mut roles: Vec<_> = roles.into_iter().collect();
    roles.sort_by_key(|(role, _)| (titles.get(*role), *role));
    let mut out = Vec::new();
    for (role, arcs) in roles {
        let mut arcs: Vec<_> = arcs.into_iter().filter(|(_, (_, _, prohibited, _))| !prohibited).collect();
        // A child is shown under its parent once (for a label): by the relationship with the highest priority.
        arcs.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.1.0.cmp(&b.1.0)));
        let mut pairs = HashSet::new();
        arcs.retain(|((parent, child, preferred, _), _)| pairs.insert((*parent, *child, *preferred)));
        arcs.sort_by(|a, b| a.1.3.total_cmp(&b.1.3).then(a.1.0.cmp(&b.1.0)));
        let mut children: HashMap<&str, Vec<(&str, Option<&str>)>> = HashMap::new();
        let below: HashSet<&str> = arcs.iter().map(|((_, child, _, _), _)| *child).collect();
        let mut roots: Vec<(usize, &str)> = Vec::new();
        for ((parent, child, preferred, _), (first, ..)) in &arcs {
            children.entry(parent).or_default().push((child, *preferred));
            if !below.contains(parent) {
                roots.push((*first, parent));
            }
        }
        // (Roots in the order they were first written; each once.)
        roots.sort_unstable();
        let mut seen = HashSet::new();
        roots.retain(|(_, r)| seen.insert(*r));
        let rows = walk(roots.iter().map(|(_, r)| *r), &children, &mut left);
        if !rows.is_empty() {
            out.push(Presentation { role: role.to_owned(), title: titles.get(role).cloned(), rows });
        }
    }
    out
}

/// The rows below `roots`, depth first, without entering a concept that is already above.
fn walk<'a>(
    roots: impl Iterator<Item = &'a str>,
    children: &HashMap<&'a str, Vec<(&'a str, Option<&'a str>)>>,
    left: &mut usize,
) -> Vec<PresentationRow> {
    let mut rows = Vec::new();
    let mut stack: Vec<(usize, &str, Option<&str>)> = roots.map(|r| (0, r, None)).collect();
    stack.reverse();
    // The concepts above the row being placed, by depth.
    let mut path: Vec<&str> = Vec::new();
    let mut above: HashSet<&str> = HashSet::new();
    while let Some((depth, concept, preferred)) = stack.pop() {
        if *left == 0 {
            break;
        }
        while path.len() > depth {
            if let Some(gone) = path.pop() {
                above.remove(gone);
            }
        }
        if !above.insert(concept) {
            continue;
        }
        path.push(concept);
        *left -= 1;
        rows.push(PresentationRow { depth, concept: concept.to_owned(), preferred_label: preferred.map(str::to_owned) });
        // (No more are put aside than can still be placed.)
        let below = children.get(concept).map(Vec::as_slice).unwrap_or_default();
        for (child, preferred) in below.iter().take(*left).rev() {
            stack.push((depth + 1, child, *preferred));
        }
    }
    rows
}

/// A column of a laid-out report: an entity and a period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub entity: String,
    pub period: String,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    duration: bool,
}

/// A row of a laid-out report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRow {
    pub depth: usize,
    pub concept: String,
    pub label: Option<String>,
    /// The fact (its index in the instance) in each column.
    pub values: Vec<Option<usize>>,
}

/// The facts of an instance laid out by one presentation tree: the facts of contexts without dimensions, by period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub role: String,
    pub title: Option<String>,
    pub columns: Vec<Column>,
    pub rows: Vec<TableRow>,
    /// The facts of the tree's concepts that are in no column (they have dimensions, or there are more periods than columns).
    pub left_out: usize,
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim().get(..10)?, "%Y-%m-%d").ok()
}

fn column_of(context: &Context) -> Option<Column> {
    let (start, end, duration) = match context.period.as_ref()? {
        Period::Instant(d) => (None, date(d), false),
        Period::Duration(a, b) => (date(a), date(b), true),
        Period::Forever => (None, None, true),
    };
    Some(Column { entity: context.entity.clone(), period: context.period.as_ref()?.label(), start, end, duration })
}

/// Whether a fact of the instant `at` belongs in the duration column `column` on a row asking for `preferred`: the closing balance at its
/// end, the opening balance at its start (the day before, or the first day).
fn stands_in(at: &Column, column: &Column, preferred: Option<&str>) -> bool {
    if at.duration || !column.duration || at.entity != column.entity {
        return false;
    }
    let Some(day) = at.end else { return false };
    match preferred {
        Some(PERIOD_START) => column.start.is_some_and(|s| s == day || s.pred_opt() == Some(day)),
        _ => column.end == Some(day),
    }
}

/// The facts of `instance` laid out by each presentation tree of `taxonomy` that has any, with labels in `language`.
pub fn tables(instance: &Instance, taxonomy: &Taxonomy, language: &str) -> Vec<Table> {
    let contexts: HashMap<&str, &Context> = instance.contexts.iter().map(|c| (c.id.as_str(), c)).collect();
    // The facts of each concept: the column it says (none: it has dimensions or no usable context).
    let mut facts: HashMap<&str, Vec<(usize, Option<Column>)>> = HashMap::new();
    for (i, fact) in instance.facts.iter().enumerate() {
        let context = fact.context_ref.as_deref().and_then(|id| contexts.get(id));
        let column = context.filter(|c| c.dimensions.is_empty() && c.content.is_empty()).and_then(|c| column_of(c));
        facts.entry(fact.concept.as_str()).or_default().push((i, column));
    }
    let mut out = Vec::new();
    for tree in &taxonomy.presentations {
        let of_tree = || tree.rows.iter().filter_map(|r| facts.get(r.concept.as_str())).flatten();
        if of_tree().next().is_none() {
            continue;
        }
        // The periods: the durations when there are any, and the instants that are not their ends or starts.
        let mut columns: Vec<Column> = Vec::new();
        let mut seen: HashSet<(&str, &str)> = HashSet::new();
        for column in of_tree().filter_map(|(_, c)| c.as_ref()).filter(|c| c.duration) {
            if seen.insert((&column.entity, &column.period)) {
                columns.push(column.clone());
            }
        }
        let durations = columns.len();
        for column in of_tree().filter_map(|(_, c)| c.as_ref()).filter(|c| !c.duration) {
            let held = columns.iter().take(durations).any(|d| stands_in(column, d, None) || stands_in(column, d, Some(PERIOD_START)));
            if !held && seen.insert((&column.entity, &column.period)) {
                columns.push(column.clone());
            }
        }
        // The newest first.
        columns.sort_by(|a, b| b.end.cmp(&a.end).then(b.start.cmp(&a.start)).then_with(|| a.entity.cmp(&b.entity)));
        columns.truncate(MAX_COLUMNS);
        let mut shown: HashSet<usize> = HashSet::new();
        let rows: Vec<TableRow> = tree
            .rows
            .iter()
            .map(|row| {
                let preferred = row.preferred_label.as_deref();
                let balance = matches!(preferred, Some(PERIOD_START | PERIOD_END));
                let of_concept = facts.get(row.concept.as_str());
                let values = columns
                    .iter()
                    .map(|column| {
                        let found = of_concept?.iter().find(|(_, c)| {
                            c.as_ref().is_some_and(|c| {
                                let same = c.entity == column.entity && c.period == column.period;
                                // (A row for an opening or closing balance leaves an instant's own column to the other rows.)
                                (same && (column.duration || !balance || durations == 0)) || stands_in(c, column, preferred)
                            })
                        });
                        found.map(|(i, _)| {
                            shown.insert(*i);
                            *i
                        })
                    })
                    .collect();
                TableRow {
                    depth: row.depth,
                    concept: row.concept.clone(),
                    label: taxonomy.label(&row.concept, preferred, language).map(str::to_owned),
                    values,
                }
            })
            .collect();
        let all: HashSet<usize> = of_tree().map(|(i, _)| *i).collect();
        out.push(Table { role: tree.role.clone(), title: tree.title.clone(), columns, rows, left_out: all.len().saturating_sub(shown.len()) });
    }
    out
}
