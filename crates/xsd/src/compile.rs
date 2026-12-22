//! The content models of the complex types, compiled for validation: an automaton over the child elements for a sequence, a choice or
//! a wildcard, a set of slots for an `xs:all` group. Substitution groups are expanded, so a member can take the place of its head.
//! The compilation also checks the two constraints that are about a whole content model: Unique Particle Attribution (no element can
//! be taken by two particles) and Element Declarations Consistent (elements of one name in a model have one type).

use std::collections::{HashMap, HashSet};

use std::sync::Arc;

use xmlcraft_datatypes::XsdVersion;
use xmlcraft_grammar::{Automaton, Competition, Name, NamespaceConstraint, Occurs, Particle as GParticle, State, Wildcard as GWildcard};
use xmlcraft_syntax::{Code, Diagnostic};

use crate::loader::SourcedDiagnostic;
use crate::model::OpenContentMode;
use crate::schema::{ContentType, ElementId, NamespaceSet, Particle, Schema, Term, TypeId, TypeKind, Wildcard};

/// What a particle of a compiled content model stands for: the token an automaton step gives back is an index into
/// [`ContentModel::symbols`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Symbol {
    Element(ElementId),
    Wildcard(Wildcard),
}

/// A content model, compiled.
#[derive(Debug)]
pub struct ContentModel {
    matcher: Matcher,
    symbols: Vec<Symbol>,
    /// XSD 1.1: the types of the elements the model declares, directly, in its groups or by substitution, by name (sorted): what an
    /// element of the name that a wildcard takes must be substitutable for (the ·locally declared type·, Structures 1.1 §3.4.4.2).
    declared: Vec<(Name, TypeId)>,
    /// XSD 1.1 open content: the mode, the wildcard as it matches, and its token.
    open: Option<(OpenContentMode, GWildcard, usize)>,
}

#[derive(Debug)]
enum Matcher {
    Automaton(Automaton),
    All(AllGroup),
}

/// Where a read of the children has got to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModelState {
    at: At,
    /// The suffix of an open content has begun: only its wildcard takes elements now.
    suffix: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum At {
    Automaton(State),
    All(AllState),
}

impl ModelState {
    /// Whether the state is exact: it is not once the counts of a large counted particle were given up (too many ways to have read
    /// the children so far), after which counts the model does not allow may be taken, but nothing it allows is refused.
    pub fn is_exact(&self) -> bool {
        match &self.at {
            At::Automaton(s) => s.is_exact(),
            At::All(_) => true,
        }
    }
}

/// What may come next in a content model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Next<'a> {
    pub symbol: &'a Symbol,
    /// The content cannot be finished without it.
    pub mandatory: bool,
}

impl ContentModel {
    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    /// The type the model declares for elements called `name` (XSD 1.1 only; `None` read as 1.0).
    pub fn declared_type(&self, name: &Name) -> Option<TypeId> {
        let at = self.declared.binary_search_by(|(n, _)| n.cmp(name)).ok()?;
        self.declared.get(at).map(|(_, t)| *t)
    }

    pub fn start(&self) -> ModelState {
        let at = match &self.matcher {
            Matcher::Automaton(a) => At::Automaton(a.start()),
            Matcher::All(a) => At::All(a.start()),
        };
        ModelState { at, suffix: false }
    }

    /// Read the child element `name`: the state after it and what took it, or `None` when it cannot come here. The particles take it
    /// if they can; otherwise the wildcard of the open content, if there is one and it lets the element in (Element Sequence Locally
    /// Valid (Complex Content), Structures 1.1 §3.4.4.3), and with the mode suffix the particles take no more after that.
    pub fn step(&self, state: &ModelState, name: &Name) -> Option<(ModelState, &Symbol)> {
        if !state.suffix {
            let taken = match (&self.matcher, &state.at) {
                (Matcher::Automaton(a), At::Automaton(s)) => a.step(s, name).map(|step| (At::Automaton(step.state), step.token)),
                (Matcher::All(a), At::All(s)) => a.step(s, name).map(|(next, token)| (At::All(next), token)),
                _ => None,
            };
            if let Some((at, token)) = taken {
                return Some((ModelState { at, suffix: false }, self.symbols.get(token)?));
            }
        }
        let (mode, wildcard, token) = self.open.as_ref()?;
        if !wildcard.allows(name) || !self.open_content_may_come(state) {
            return None;
        }
        let next = ModelState { at: state.at.clone(), suffix: state.suffix || *mode == OpenContentMode::Suffix };
        Some((next, self.symbols.get(*token)?))
    }

    /// May an element of the open content come here? Anywhere when it is interleaved; as a suffix, only once what was read is valid
    /// by the content model (the sequence splits into one the model takes and one the wildcard takes, §3.4.4.3).
    fn open_content_may_come(&self, state: &ModelState) -> bool {
        match &self.open {
            Some((OpenContentMode::Suffix, _, _)) => state.suffix || self.is_accepting(state),
            Some(_) => true,
            None => false,
        }
    }

    /// Can the content end here?
    pub fn is_accepting(&self, state: &ModelState) -> bool {
        match (&self.matcher, &state.at) {
            (Matcher::Automaton(a), At::Automaton(s)) => a.is_accepting(s),
            (Matcher::All(a), At::All(s)) => a.is_accepting(s),
            _ => false,
        }
    }

    /// The shortest run of elements that finishes what was read: empty when the content is complete, `None` when nothing finishes it.
    /// In an `xs:all` group it is the first option of each particle as often as it is still needed. (The open content is never needed.)
    pub fn shortest_completion(&self, state: &ModelState) -> Option<Vec<&Symbol>> {
        if state.suffix {
            return self.is_accepting(state).then(Vec::new);
        }
        match (&self.matcher, &state.at) {
            (Matcher::Automaton(a), At::Automaton(s)) => {
                Some(a.shortest_completion(s)?.into_iter().filter_map(|symbol| self.symbols.get(symbol.token)).collect())
            }
            (Matcher::All(a), At::All(s)) => Some(a.required_tokens(s)?.into_iter().filter_map(|token| self.symbols.get(token)).collect()),
            _ => None,
        }
    }

    /// What may come next: what the particles take, and the wildcard of the open content.
    pub fn expected(&self, state: &ModelState) -> Vec<Next<'_>> {
        let mut out: Vec<Next<'_>> = if state.suffix {
            Vec::new()
        } else {
            match (&self.matcher, &state.at) {
                (Matcher::Automaton(a), At::Automaton(s)) => {
                    a.expected(s).into_iter().filter_map(|e| Some(Next { symbol: self.symbols.get(e.token)?, mandatory: e.mandatory })).collect()
                }
                (Matcher::All(a), At::All(s)) => {
                    a.expected(s).into_iter().filter_map(|(token, mandatory)| Some(Next { symbol: self.symbols.get(token)?, mandatory })).collect()
                }
                _ => Vec::new(),
            }
        };
        if let Some(symbol) = self.open.as_ref().filter(|_| self.open_content_may_come(state)).and_then(|(_, _, token)| self.symbols.get(*token)) {
            out.push(Next { symbol, mandatory: false });
        }
        out
    }
}

/// An `xs:all` group: its particles are taken in any order, each as often as it may occur. A particle of elements (the element and its
/// substitutes) or a wildcard is a slot. XSD 1.0 has elements that occur at most once; XSD 1.1 lets them occur more often and adds
/// wildcards, which take an element only when no element slot that can still take it does (Structures 1.1 §3.8.4.1.3).
#[derive(Debug)]
struct AllGroup {
    slots: Vec<Slot>,
    /// The group may be left out altogether.
    optional: bool,
}

#[derive(Debug)]
struct Slot {
    min: u32,
    /// `None`: unbounded.
    max: Option<u32>,
    takes: Takes,
}

#[derive(Debug)]
enum Takes {
    /// The names it takes, each with its token.
    Elements(Vec<(Name, usize)>),
    Wildcard(GWildcard, usize),
}

impl Slot {
    /// Whether it may take one more element, having taken `count`.
    fn has_room(&self, count: u32) -> bool {
        self.max.is_none_or(|max| count < max)
    }

    /// The tokens it takes, the first one first.
    fn tokens(&self) -> Vec<usize> {
        match &self.takes {
            Takes::Elements(options) => options.iter().map(|(_, token)| *token).collect(),
            Takes::Wildcard(_, token) => vec![*token],
        }
    }
}

/// How often each particle of an `xs:all` group has been taken.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AllState {
    counts: Vec<u32>,
}

impl AllGroup {
    fn start(&self) -> AllState {
        AllState { counts: vec![0; self.slots.len()] }
    }

    fn count(state: &AllState, index: usize) -> u32 {
        state.counts.get(index).copied().unwrap_or(u32::MAX)
    }

    fn step(&self, state: &AllState, name: &Name) -> Option<(AllState, usize)> {
        let mut found = None;
        // An element slot with room first; a wildcard only when none takes it.
        for (index, slot) in self.slots.iter().enumerate() {
            if !slot.has_room(Self::count(state, index)) {
                continue;
            }
            if let Takes::Elements(options) = &slot.takes
                && let Some((_, token)) = options.iter().find(|(n, _)| n == name)
            {
                found = Some((index, *token));
                break;
            }
        }
        if found.is_none() {
            found = self.slots.iter().enumerate().find_map(|(index, slot)| match &slot.takes {
                Takes::Wildcard(w, token) if slot.has_room(Self::count(state, index)) && w.allows(name) => Some((index, *token)),
                _ => None,
            });
        }
        let (index, token) = found?;
        let mut counts = state.counts.clone();
        let count = counts.get_mut(index)?;
        *count = count.saturating_add(1);
        Some((AllState { counts }, token))
    }

    fn started(state: &AllState) -> bool {
        state.counts.iter().any(|c| *c > 0)
    }

    fn is_accepting(&self, state: &AllState) -> bool {
        if !Self::started(state) && self.optional {
            return true;
        }
        self.slots.iter().zip(&state.counts).all(|(slot, count)| *count >= slot.min)
    }

    /// What the group still needs: the first option of each slot as often as it is short of its minimum (none when the group may be
    /// left out and nothing was taken); `None` when that is more than an automaton would unroll.
    fn required_tokens(&self, state: &AllState) -> Option<Vec<usize>> {
        if !Self::started(state) && self.optional {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for (slot, count) in self.slots.iter().zip(&state.counts) {
            let short = slot.min.saturating_sub(*count) as usize;
            if short == 0 {
                continue;
            }
            if out.len().saturating_add(short) > xmlcraft_grammar::MAX_POSITIONS {
                return None;
            }
            if let Some(token) = slot.tokens().first() {
                out.extend(std::iter::repeat_n(*token, short));
            }
        }
        Some(out)
    }

    fn expected(&self, state: &AllState) -> Vec<(usize, bool)> {
        let started = Self::started(state);
        let mut out = Vec::new();
        for (slot, count) in self.slots.iter().zip(&state.counts) {
            if !slot.has_room(*count) {
                continue;
            }
            let mandatory = *count < slot.min && (started || !self.optional);
            out.extend(slot.tokens().into_iter().map(|token| (token, mandatory)));
        }
        out
    }

    /// Unique Particle Attribution in an `xs:all` group: two element slots that take the same name, or two wildcards that take
    /// the same names, compete. (An element slot and a wildcard may: the element slot wins.) What competes, for the message.
    fn competing(&self) -> Option<String> {
        let mut names: HashSet<&Name> = HashSet::new();
        let mut wildcards: Vec<&GWildcard> = Vec::new();
        for slot in &self.slots {
            match &slot.takes {
                Takes::Elements(options) => {
                    // The options of one slot are one particle (an element and its substitutes).
                    let mut own: HashSet<&Name> = HashSet::new();
                    for (name, _) in options {
                        if own.insert(name) && !names.insert(name) {
                            return Some(format!("two particles of the xs:all group take '{name}'"));
                        }
                    }
                }
                Takes::Wildcard(w, _) => {
                    if wildcards.iter().any(|other| other.overlaps(w)) {
                        return Some("two wildcards of the xs:all group take the same elements".to_owned());
                    }
                    wildcards.push(w);
                }
            }
        }
        None
    }
}

/// The content models of all the complex types of `schema`, compiled; what is wrong with them is reported.
pub(crate) fn compile(schema: &Schema) -> (Vec<Option<ContentModel>>, Vec<SourcedDiagnostic>) {
    let mut defined: Vec<Name> = schema.global_elements.keys().map(name_of).collect();
    defined.sort_unstable();
    let mut compiler = Compiler { schema, members: members_of(schema), defined: Arc::from(defined), diagnostics: Vec::new() };
    let models = (0..schema.types.len()).map(|index| compiler.model_of(TypeId(index))).collect();
    (models, compiler.diagnostics)
}

/// The elements that are directly in the substitution group of each element.
fn members_of(schema: &Schema) -> HashMap<ElementId, Vec<ElementId>> {
    let mut members: HashMap<ElementId, Vec<ElementId>> = HashMap::new();
    for (index, element) in schema.elements.iter().enumerate() {
        if let Some(head) = element.substitution_group {
            members.entry(head).or_default().push(ElementId(index));
        }
    }
    members
}

struct Compiler<'s> {
    schema: &'s Schema,
    members: HashMap<ElementId, Vec<ElementId>>,
    /// The names of the global elements, sorted: what `##defined` leaves out.
    defined: Arc<[Name]>,
    diagnostics: Vec<SourcedDiagnostic>,
}

/// The state of building one model.
struct Building {
    symbols: Vec<Symbol>,
    /// An `xs:all` group that is not the whole model was met.
    misplaced_all: bool,
    /// The names of the elements the model declares, with their substitutes, sorted: what `##definedSibling` leaves out (only
    /// when a wildcard of the model has it).
    siblings: Option<Vec<Name>>,
}

impl Building {
    fn symbol(&mut self, symbol: Symbol) -> usize {
        if let Some(index) = self.symbols.iter().position(|s| *s == symbol) {
            return index;
        }
        self.symbols.push(symbol);
        self.symbols.len() - 1
    }
}

impl Compiler<'_> {
    fn report(&mut self, type_id: TypeId, code: Code, args: &[&str]) {
        let Some(origin) = self.schema.types.get(type_id.0).and_then(|t| t.origin.as_ref()) else { return };
        self.diagnostics.push(SourcedDiagnostic {
            source: origin.document,
            diagnostic: Diagnostic::new(code, origin.range.clone(), args.iter().map(|a| (*a).to_owned()).collect()),
        });
    }

    fn model_of(&mut self, type_id: TypeId) -> Option<ContentModel> {
        let entry = self.schema.types.get(type_id.0)?;
        let TypeKind::Complex(complex) = &entry.kind else { return None };
        let content = match &complex.content {
            ContentType::ElementOnly(c) | ContentType::Mixed(c) => c,
            ContentType::Empty | ContentType::Simple(_) => return None,
        };
        let shown = entry.name.as_ref().map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
        let mut building = Building {
            symbols: Vec::new(),
            misplaced_all: false,
            siblings: self.sibling_names(&content.particle, content.open.as_ref().map(|o| &o.wildcard)),
        };
        let matcher = match &content.particle.term {
            Term::All(children) => Matcher::All(self.all_group(&mut building, children, content.particle.min == 0)),
            _ => {
                let particle = self.particle(&mut building, &content.particle);
                let competition = if self.schema.version == XsdVersion::V1_1 { Competition::ElementWins } else { Competition::Forbidden };
                match Automaton::compile_with(&particle, competition) {
                    Ok(automaton) => Matcher::Automaton(automaton),
                    Err(error) => {
                        self.report(type_id, Code::XsdLimit, &[&format!("the content model of '{shown}': {error}")]);
                        return None;
                    }
                }
            }
        };
        if building.misplaced_all {
            let why = match self.schema.version {
                XsdVersion::V1_0 => "an xs:all group can only be the whole content model in XML Schema 1.0",
                XsdVersion::V1_1 => "an xs:all group can only be the whole content model, or in another xs:all group by a reference to a group",
            };
            self.report(type_id, Code::XsdComponent, &[&shown, why]);
        }
        let declared = if self.schema.version == XsdVersion::V1_1 { self.declared(&building.symbols) } else { Vec::new() };
        let open = content.open.as_ref().map(|o| {
            let wildcard = self.grammar_wildcard(&building, &o.wildcard);
            (o.mode, wildcard, building.symbol(Symbol::Wildcard(o.wildcard.clone())))
        });
        let model = ContentModel { matcher, symbols: building.symbols, declared, open };
        self.check_model(type_id, &shown, &model);
        Some(model)
    }

    /// Unique Particle Attribution and Element Declarations Consistent.
    fn check_model(&mut self, type_id: TypeId, shown: &str, model: &ContentModel) {
        if let Matcher::Automaton(automaton) = &model.matcher
            && let Err(ambiguity) = automaton.check_deterministic()
        {
            let what = ambiguity.term.to_string();
            self.report(type_id, Code::XsdAmbiguous, &[shown, &format!("'{what}' can be taken by two particles")]);
        }
        if let Matcher::All(all) = &model.matcher
            && let Some(why) = all.competing()
        {
            self.report(type_id, Code::XsdAmbiguous, &[shown, &why]);
        }
        let mut seen: HashMap<Name, ElementId> = HashMap::new();
        let mut reported: HashSet<Name> = HashSet::new();
        for symbol in &model.symbols {
            let Symbol::Element(id) = symbol else { continue };
            let Some(element) = self.schema.elements.get(id.0) else { continue };
            let name = Name { namespace: element.name.namespace.clone(), local: element.name.local.clone() };
            let Some(&first) = seen.get(&name) else {
                seen.insert(name, *id);
                continue;
            };
            let Some(other) = self.schema.elements.get(first.0) else { continue };
            let why = if other.type_id != element.type_id {
                "do not all have the same type"
            } else if !same_type_tables(other.type_table.as_ref(), element.type_table.as_ref()) {
                // XSD 1.1 §3.8.6.3: their type tables are both absent or both present and equivalent.
                "do not all have the same type alternatives"
            } else {
                continue;
            };
            if reported.insert(name.clone()) {
                self.report(type_id, Code::XsdComponent, &[shown, &format!("the elements called '{name}' in its content model {why}")]);
            }
        }
    }

    fn all_group(&mut self, building: &mut Building, children: &[Particle], optional: bool) -> AllGroup {
        let mut slots = Vec::new();
        for child in children {
            if child.max == Some(0) {
                continue;
            }
            let takes = match &child.term {
                Term::Element(id) => {
                    let mut options = Vec::new();
                    for element in self.substitutes(*id) {
                        if let Some(decl) = self.schema.elements.get(element.0) {
                            options.push((name_of(&decl.name), building.symbol(Symbol::Element(element))));
                        }
                    }
                    Takes::Elements(options)
                }
                Term::Wildcard(w) => Takes::Wildcard(self.grammar_wildcard(building, w), building.symbol(Symbol::Wildcard(w.clone()))),
                // Anything else cannot be in an all group: the builder took in the particles of a referenced all group, and reported the rest.
                Term::Sequence(_) | Term::Choice(_) | Term::All(_) => continue,
            };
            slots.push(Slot { min: child.min, max: child.max, takes });
        }
        AllGroup { slots, optional }
    }

    /// A wildcard for matching: its namespaces, less the names it leaves out (`##defined` and `##definedSibling` spelt out).
    fn grammar_wildcard(&self, building: &Building, w: &Wildcard) -> GWildcard {
        let namespaces = match &w.constraint {
            NamespaceSet::Any => NamespaceConstraint::Any,
            NamespaceSet::Not(list) => NamespaceConstraint::Not(list.clone()),
            NamespaceSet::List(list) => NamespaceConstraint::Set(list.clone()),
        };
        let mut wildcard = GWildcard::new(namespaces).except(w.not_names.iter().map(name_of));
        if w.not_defined {
            wildcard = wildcard.except_shared(&self.defined);
        }
        if w.not_sibling
            && let Some(siblings) = &building.siblings
        {
            wildcard = wildcard.except(siblings.iter().cloned());
        }
        wildcard
    }

    fn particle(&mut self, building: &mut Building, p: &Particle) -> GParticle {
        let occurs = Occurs::new(p.min, p.max);
        let particle = match &p.term {
            Term::Element(id) => {
                let mut options: Vec<GParticle> = self
                    .substitutes(*id)
                    .into_iter()
                    .filter_map(|element| {
                        let decl = self.schema.elements.get(element.0)?;
                        let name = Name { namespace: decl.name.namespace.clone(), local: decl.name.local.clone() };
                        Some(GParticle::element(name, building.symbol(Symbol::Element(element))))
                    })
                    .collect();
                if options.len() == 1 { options.remove(0) } else { GParticle::choice(options) }
            }
            Term::Wildcard(w) => GParticle::wildcard(self.grammar_wildcard(building, w), building.symbol(Symbol::Wildcard(w.clone()))),
            Term::Sequence(children) => GParticle::sequence(self.present(building, children)),
            Term::Choice(children) => GParticle::choice(self.present(building, children)),
            Term::All(children) => {
                building.misplaced_all = true;
                GParticle::sequence(children.iter().map(|c| self.particle(building, c)).collect())
            }
        };
        particle.occurring(occurs)
    }

    /// The particles of a group. One that occurs no times is no particle at all (Structures §3.9.2): in a choice it is not an empty
    /// branch.
    fn present(&mut self, building: &mut Building, children: &[Particle]) -> Vec<GParticle> {
        children.iter().filter(|c| c.max != Some(0)).map(|c| self.particle(building, c)).collect()
    }

    /// The names of the elements of `symbols` with their types, sorted, the first of each name (Element Declarations Consistent
    /// makes them one).
    fn declared(&self, symbols: &[Symbol]) -> Vec<(Name, TypeId)> {
        let mut out: Vec<(Name, TypeId)> = symbols
            .iter()
            .filter_map(|s| match s {
                Symbol::Element(id) => self.schema.elements.get(id.0).map(|e| (name_of(&e.name), e.type_id)),
                Symbol::Wildcard(_) => None,
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// The names of the elements declared in the model `root`, directly, in its groups and by substitution (what `##definedSibling`
    /// leaves out, XSD 1.1 §3.10.4.1 clause 3), sorted; `None` when no wildcard of the model leaves them out.
    fn sibling_names(&self, root: &Particle, open: Option<&Wildcard>) -> Option<Vec<Name>> {
        let mut stack = vec![root];
        let mut elements: Vec<ElementId> = Vec::new();
        let mut wanted = open.is_some_and(|w| w.not_sibling);
        while let Some(p) = stack.pop() {
            match &p.term {
                Term::Element(id) => elements.push(*id),
                Term::Wildcard(w) => wanted |= w.not_sibling,
                Term::Sequence(children) | Term::Choice(children) | Term::All(children) => stack.extend(children.iter()),
            }
        }
        if !wanted {
            return None;
        }
        elements.sort_by_key(|e| e.0);
        elements.dedup();
        let mut names: Vec<Name> = Vec::new();
        for id in elements {
            for element in std::iter::once(id).chain(self.substitutes(id)) {
                if let Some(decl) = self.schema.elements.get(element.0) {
                    names.push(name_of(&decl.name));
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        Some(names)
    }

    /// The elements that can take the place of the declared element `id`: the element itself, unless it is abstract, and the members
    /// of its substitution group whose types are derived from its type in ways it does not block.
    fn substitutes(&self, id: ElementId) -> Vec<ElementId> {
        let Some(head) = self.schema.elements.get(id.0) else { return Vec::new() };
        let mut out = Vec::new();
        if !head.abstract_ {
            out.push(id);
        }
        if head.block.substitution {
            return out;
        }
        let mut seen: HashSet<ElementId> = HashSet::from([id]);
        let mut queue = vec![id];
        while let Some(at) = queue.pop() {
            for &member in self.members.get(&at).map(Vec::as_slice).unwrap_or_default() {
                if !seen.insert(member) {
                    continue;
                }
                queue.push(member);
                let Some(decl) = self.schema.elements.get(member.0) else { continue };
                if !decl.abstract_ && self.schema.derivation_allowed(decl.type_id, head.type_id, head.block) {
                    out.push(member);
                }
            }
        }
        out.sort_by_key(|e| e.0);
        out
    }
}

fn name_of(name: &crate::model::QName) -> Name {
    Name { namespace: name.namespace.clone(), local: name.local.clone() }
}

/// Are two type tables equivalent (XSD 1.1 §3.12.4, "equivalent type tables"): both absent, or the same alternatives in the same
/// order, each with the same test (the same expression in the same static context) and the same type?
pub(crate) fn same_type_tables(a: Option<&crate::schema::TypeTable>, b: Option<&crate::schema::TypeTable>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.alternatives.len() == b.alternatives.len()
                && a.alternatives.iter().zip(&b.alternatives).all(|(x, y)| {
                    x.type_id == y.type_id
                        && match (&x.test, &y.test) {
                            (None, None) => true,
                            (Some(p), Some(q)) => {
                                p.test == q.test && p.namespaces == q.namespaces && p.default_element_namespace == q.default_element_namespace
                            }
                            _ => false,
                        }
                })
        }
        _ => false,
    }
}
