//! What would put a problem of an element's content right: the names it could have where it is, the elements that could be put in so
//! that its content fits its declaration, and the values its text may have. The content models are only read and stepped through.

use xmlcraft_grammar::{Automaton, Content, Grammar, Name, Term};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode};
use xmlcraft_xsd::schema::{ContentType, ElementId, Schema, TypeKind};
use xmlcraft_xsd::{ContentModel, ModelState, Symbol};

use crate::choices::{ElementChoice, name_of};
use crate::scope::{Declaration, Scope};
use crate::xsd::{element_choice, grammar_name, start_tag_of, type_chain, values_of};

/// The most children of an element that are read; content with more is left alone.
const MAX_CHILDREN: usize = 20_000;
/// The most elements put before a child, and the most put at the end of an element.
const MAX_BEFORE: usize = 4;
const MAX_AT_END: usize = 24;
/// The most sequences tried before giving up, and the most kept from one length to the next.
const MAX_TRIED: usize = 256;
const MAX_KEPT: usize = 64;
/// The most children read again, over all the sequences tried, to see whether the whole content fits with one put in.
const MAX_REREAD: usize = 100_000;
/// The most ways offered to fill in what is missing.
pub const MAX_WAYS: usize = 5;

/// The grammar a document is judged by.
#[derive(Clone, Copy, Debug)]
pub enum Rules<'a> {
    Dtd(&'a Grammar),
    Xsd(&'a Schema),
    RelaxNg(&'a xmlcraft_relaxng::Schema),
}

/// The ways to fill in what an element's content lacks: each is a sequence of elements, shortest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Insertions {
    pub ways: Vec<Vec<ElementChoice>>,
    /// The namespace declarations in scope in the element, which the elements are written with.
    pub scope: Vec<Declaration>,
}

#[derive(Clone, Copy)]
enum Model<'a> {
    Dtd(&'a Automaton),
    Xsd(&'a ContentModel, &'a Schema),
}

#[derive(Clone)]
enum State {
    Dtd(xmlcraft_grammar::State),
    Xsd(ModelState),
}

/// An element a model names (wildcards name none).
#[derive(Clone, PartialEq, Eq)]
struct Sym {
    name: Name,
    id: Option<usize>,
}

impl<'a> Model<'a> {
    fn start(self) -> State {
        match self {
            Model::Dtd(a) => State::Dtd(a.start()),
            Model::Xsd(m, _) => State::Xsd(m.start()),
        }
    }

    fn step(self, state: &State, name: &Name) -> Option<State> {
        match (self, state) {
            (Model::Dtd(a), State::Dtd(s)) => a.step(s, name).map(|step| State::Dtd(step.state)),
            (Model::Xsd(m, _), State::Xsd(s)) => m.step(s, name).map(|(next, _)| State::Xsd(next)),
            _ => None,
        }
    }

    /// The state after all of `names`, if they all fit.
    fn read<'n>(self, from: State, names: impl IntoIterator<Item = &'n Name>) -> Option<State> {
        names.into_iter().try_fold(from, |state, name| self.step(&state, name))
    }

    fn accepting(self, state: &State) -> bool {
        match (self, state) {
            (Model::Dtd(a), State::Dtd(s)) => a.is_accepting(s),
            (Model::Xsd(m, _), State::Xsd(s)) => m.is_accepting(s),
            _ => false,
        }
    }

    fn element(self, symbol: &Symbol) -> Option<Sym> {
        let (Model::Xsd(_, schema), Symbol::Element(id)) = (self, symbol) else { return None };
        let decl = schema.element(*id).filter(|d| !d.abstract_)?;
        Some(Sym { name: grammar_name(&decl.name), id: Some(id.0) })
    }

    fn expected(self, state: &State) -> Vec<Sym> {
        match (self, state) {
            (Model::Dtd(a), State::Dtd(s)) => a
                .expected(s)
                .iter()
                .filter_map(|e| match e.term {
                    Term::Element(name) => Some(Sym { name: name.clone(), id: None }),
                    Term::Wildcard(_) => None,
                })
                .collect(),
            (Model::Xsd(m, _), State::Xsd(s)) => m.expected(s).iter().filter_map(|next| self.element(next.symbol)).collect(),
            _ => Vec::new(),
        }
    }

    /// The shortest run of elements that completes what was read; none when that needs something a wildcard takes.
    fn completion(self, state: &State) -> Option<Vec<Sym>> {
        match (self, state) {
            (Model::Dtd(a), State::Dtd(s)) => a
                .shortest_completion(s)?
                .iter()
                .map(|symbol| match symbol.term {
                    Term::Element(name) => Some(Sym { name: name.clone(), id: None }),
                    Term::Wildcard(_) => None,
                })
                .collect(),
            (Model::Xsd(m, _), State::Xsd(s)) => m.shortest_completion(s)?.into_iter().map(|symbol| self.element(symbol)).collect(),
            _ => None,
        }
    }
}

/// The elements from the root element down to `element`.
fn chain_of(element: &SyntaxNode) -> Vec<SyntaxNode> {
    let mut chain: Vec<SyntaxNode> = element.ancestors().filter(|n| n.kind() == SyntaxKind::Element).collect();
    chain.reverse();
    chain
}

/// What an element's content is read by: its model, the namespaces in scope in it, and its child elements with their names.
struct ParentContent<'a> {
    model: Model<'a>,
    scope: Scope,
    children: Vec<SyntaxNode>,
    names: Vec<Name>,
}

fn content_of<'a>(parent: &SyntaxNode, rules: Rules<'a>) -> Option<ParentContent<'a>> {
    let (model, scope) = match rules {
        Rules::Dtd(grammar) => match &grammar.element(&Name::local(&name_of(parent)?))?.content {
            Content::Elements(content) => (Model::Dtd(&content.automaton), Scope::default()),
            _ => return None,
        },
        Rules::Xsd(schema) => {
            let typed = type_chain(&chain_of(parent), schema);
            (Model::Xsd(schema.content_model(typed.type_id?)?, schema), typed.scope)
        }
        // (RELAX NG is asked through the validator, not stepped through a model.)
        Rules::RelaxNg(_) => return None,
    };
    let children: Vec<SyntaxNode> = parent.children().filter(|c| c.kind() == SyntaxKind::Element).take(MAX_CHILDREN + 1).collect();
    if children.len() > MAX_CHILDREN {
        return None;
    }
    let names = children
        .iter()
        .map(|child| {
            let written = name_of(child).unwrap_or_default();
            match rules {
                Rules::Dtd(_) | Rules::RelaxNg(_) => Name::local(&written),
                Rules::Xsd(_) => {
                    let mut inside = scope.clone();
                    if let Some(start) = start_tag_of(child) {
                        inside.declare_in(&start);
                    }
                    grammar_name(&inside.expand(&written, true))
                }
            }
        })
        .collect();
    Some(ParentContent { model, scope, children, names })
}

/// The names `element` could have where it is: what the content of its parent allows after the elements before it (for the root
/// element, the elements a document may start with), written as `element` would write them. A name that would need a namespace
/// declaration is left out.
pub fn names_at(element: &SyntaxNode, rules: Rules<'_>) -> Vec<String> {
    if let Rules::RelaxNg(schema) = rules {
        let Some(root) = element.ancestors().last() else { return Vec::new() };
        let choices = crate::rng::rng_choices_at(&root, usize::from(element.text_range().start()), schema);
        return choices.elements.into_iter().filter(|e| e.declare.is_none()).map(|e| e.name).take(crate::xsd::MAX_ELEMENTS).collect();
    }
    // The namespaces in scope in `element`: those of its parent and its own.
    let inside = match rules {
        Rules::Dtd(_) | Rules::RelaxNg(_) => Scope::default(),
        Rules::Xsd(schema) => type_chain(&chain_of(element), schema).scope,
    };
    let written = |scope: &Scope, name: &Name| -> Option<String> {
        match rules {
            Rules::Dtd(_) | Rules::RelaxNg(_) => Some(name.local.clone()),
            Rules::Xsd(_) => {
                let written = scope.write(name.namespace.as_deref(), &name.local, false);
                written.declare.is_none().then_some(written.name)
            }
        }
    };
    let Some(parent) = element.parent().filter(|p| p.kind() == SyntaxKind::Element) else {
        return match rules {
            Rules::Dtd(grammar) => grammar.root.iter().filter(|name| grammar.element(name).is_some()).map(|name| name.local.clone()).collect(),
            Rules::Xsd(schema) => (0..schema.elements.len())
                .filter(|&i| schema.is_global(ElementId(i)))
                .filter_map(|i| schema.element(ElementId(i)).filter(|d| !d.abstract_))
                .filter_map(|d| written(&inside, &grammar_name(&d.name)))
                .take(crate::xsd::MAX_ELEMENTS)
                .collect(),
            // (Answered above.)
            Rules::RelaxNg(_) => Vec::new(),
        };
    };
    let Some(content) = content_of(&parent, rules) else { return Vec::new() };
    let at = content.children.iter().position(|c| c == element).unwrap_or_default();
    let Some(state) = content.model.read(content.model.start(), content.names.iter().take(at)) else { return Vec::new() };
    content.model.expected(&state).iter().filter_map(|sym| written(&inside, &sym.name)).take(crate::xsd::MAX_ELEMENTS).collect()
}

/// The ways to make the content of `parent` fit by putting elements before its child `before`, or, with no `before`, at its end.
pub fn insertions(parent: &SyntaxNode, before: Option<&SyntaxNode>, rules: Rules<'_>) -> Insertions {
    let none = Insertions::default;
    if let Rules::RelaxNg(schema) = rules {
        return crate::rng::insertions(parent, before, schema);
    }
    let Some(content) = content_of(parent, rules) else { return none() };
    let ways = match before {
        Some(child) => match content.children.iter().position(|c| c == child) {
            Some(at) => before_child(&content, at),
            None => return none(),
        },
        None => at_end(&content),
    };
    let choice = |sym: &Sym| -> Option<ElementChoice> {
        match rules {
            Rules::Dtd(grammar) => Some(ElementChoice {
                name: sym.name.local.clone(),
                mandatory: true,
                empty: grammar.element(&sym.name).is_some_and(|d| matches!(d.content, Content::Empty)),
                id: None,
                declare: None,
                blocked: false,
            }),
            Rules::Xsd(schema) => element_choice(schema, ElementId(sym.id?), true, &content.scope),
            Rules::RelaxNg(_) => None,
        }
    };
    let ways = ways.iter().filter_map(|way| way.iter().map(choice).collect::<Option<Vec<_>>>()).take(MAX_WAYS).collect();
    Insertions { ways, scope: content.scope.declarations().to_vec() }
}

/// The shortest sequences that, put before the child at `at`, let it be where it is. What is put in is not already written later,
/// unless the whole content fits then.
fn before_child(content: &ParentContent<'_>, at: usize) -> Vec<Vec<Sym>> {
    let model = content.model;
    let Some(state) = model.read(model.start(), content.names.iter().take(at)) else { return Vec::new() };
    let Some(target) = content.names.get(at) else { return Vec::new() };
    if model.step(&state, target).is_some() {
        return Vec::new();
    }
    let later = content.names.get(at..).unwrap_or_default();
    let mut level: Vec<(State, Vec<Sym>)> = vec![(state, Vec::new())];
    let mut tried = 0usize;
    let mut reread = MAX_REREAD;
    for _ in 0..MAX_BEFORE {
        let mut next = Vec::new();
        let mut found: Vec<Vec<Sym>> = Vec::new();
        for (state, sequence) in level {
            for sym in model.expected(&state) {
                tried += 1;
                if tried > MAX_TRIED {
                    return found;
                }
                let Some(after) = model.step(&state, &sym.name) else { continue };
                let mut longer = sequence.clone();
                longer.push(sym);
                if let Some(rest) = model.step(&after, target) {
                    let fits = reread.checked_sub(later.len()).is_some_and(|left| {
                        reread = left;
                        model.read(rest, later.iter().skip(1)).is_some()
                    });
                    if (fits || !longer.iter().any(|s| later.contains(&s.name))) && !found.contains(&longer) {
                        found.push(longer.clone());
                    }
                }
                if next.len() < MAX_KEPT {
                    next.push((after, longer));
                }
            }
        }
        if !found.is_empty() {
            return found;
        }
        level = next;
    }
    Vec::new()
}

/// The ways to finish content that is not complete: the shortest run that does, and the shortest that begins with each element that
/// may come next, leaving out those that only add to another.
fn at_end(content: &ParentContent<'_>) -> Vec<Vec<Sym>> {
    let model = content.model;
    let Some(state) = model.read(model.start(), &content.names) else { return Vec::new() };
    if model.accepting(&state) {
        return Vec::new();
    }
    let mut ways: Vec<Vec<Sym>> = model.completion(&state).into_iter().collect();
    for sym in model.expected(&state).into_iter().take(MAX_KEPT) {
        let Some(after) = model.step(&state, &sym.name) else { continue };
        let Some(rest) = model.completion(&after) else { continue };
        ways.push(std::iter::once(sym).chain(rest).collect());
    }
    ways.retain(|way| {
        !way.is_empty() && way.len() <= MAX_AT_END && model.read(state.clone(), way.iter().map(|s| &s.name)).is_some_and(|s| model.accepting(&s))
    });
    ways.sort_by_key(Vec::len);
    let mut kept: Vec<Vec<Sym>> = Vec::new();
    for way in ways {
        // (A shorter one, or the same, is kept already when this one only adds to it.)
        let adds_to = |short: &Vec<Sym>| {
            let mut rest = way.iter();
            short.iter().all(|s| rest.any(|w| w.name == s.name))
        };
        if !kept.iter().any(adds_to) {
            kept.push(way);
        }
    }
    kept
}

/// The values the text of `element` may have, wherever it is written (in `<a/>` too): an XML Schema enumeration, or a boolean. A DTD
/// lists none.
pub fn text_values(element: &SyntaxNode, rules: Rules<'_>) -> Vec<String> {
    if let Rules::RelaxNg(schema) = rules {
        return crate::rng::text_values(element, schema);
    }
    let Rules::Xsd(schema) = rules else { return Vec::new() };
    let Some(entry) = type_chain(&chain_of(element), schema).type_id.and_then(|id| schema.type_entry(id)) else { return Vec::new() };
    match &entry.kind {
        TypeKind::Simple(ty) => values_of(ty),
        TypeKind::Complex(complex) => match &complex.content {
            ContentType::Simple(ty) => values_of(ty),
            _ => Vec::new(),
        },
    }
}
