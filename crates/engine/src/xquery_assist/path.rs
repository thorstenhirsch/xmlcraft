//! Completion in a query field (an XPath expression or an XQuery query): the completion of the parent module, with the element and
//! attribute names that may come at that step of the path. The path before the caret is read backwards and followed through the
//! element tree of the queried document. Predicates are not evaluated (more names are offered rather than fewer), and where the
//! start of a path cannot be told (a function's result, an unknown variable) every element is taken for it.

use std::ops::Range;

use super::*;

/// The most elements of a document that are followed.
const MAX_ELEMENTS: usize = 200_000;
/// The most steps of a path read backwards.
const MAX_STEPS: usize = 64;
/// How many variables, predicates and brackets are followed to find where a path starts.
const MAX_FOLLOW: usize = 8;
/// Longer queries are not completed.
const MAX_QUERY: usize = 256 * 1024;
/// The keywords of XPath 3.1 among those the parent module offers.
const XPATH_KEYWORDS: &[&str] = &["for", "let", "if", "some", "every", "function", "return", "satisfies", "in", "then", "else"];

/// A name of the document: as a path writes it (`*:local` in a default namespace, or under a prefix the root does not declare), as
/// the document writes it, and its local part.
#[derive(Debug)]
struct Name {
    written: String,
    qname: String,
    local: String,
}

#[derive(Debug)]
struct Node {
    parent: Option<usize>,
    name: usize,
    attributes: Vec<usize>,
}

/// The element tree of a document, with what completion needs of it. Made once for a version of the document.
#[derive(Debug, Default)]
pub struct PathIndex {
    /// In document order: a parent comes before its children.
    nodes: Vec<Node>,
    elements: Vec<Name>,
    attributes: Vec<Name>,
}

/// The nodes a step leaves: the document node and elements, or the attributes of elements.
#[derive(Clone, Debug)]
struct Set {
    document: bool,
    elements: Vec<bool>,
    /// The nodes are attributes of these elements.
    attributes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Child,
    Descendant,
    DescendantOrSelf,
    Itself,
    Parent,
    Ancestor,
    AncestorOrSelf,
    FollowingSibling,
    PrecedingSibling,
    Following,
    Preceding,
    Attribute,
}

impl Axis {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "child" => Self::Child,
            "descendant" => Self::Descendant,
            "descendant-or-self" => Self::DescendantOrSelf,
            "self" => Self::Itself,
            "parent" => Self::Parent,
            "ancestor" => Self::Ancestor,
            "ancestor-or-self" => Self::AncestorOrSelf,
            "following-sibling" => Self::FollowingSibling,
            "preceding-sibling" => Self::PrecedingSibling,
            "following" => Self::Following,
            "preceding" => Self::Preceding,
            "attribute" => Self::Attribute,
            _ => return None,
        })
    }
}

/// What a step asks of a node's name.
#[derive(Clone, Debug)]
enum Test {
    Any,
    Name(String),
    Local(String),
    Prefix(String),
    /// A test no element passes (`text()`, `comment()`).
    Nothing,
}

impl Test {
    fn passes(&self, name: &Name) -> bool {
        match self {
            Self::Any => true,
            Self::Name(n) => name.qname == *n || name.written == *n,
            Self::Local(l) => name.local == *l,
            Self::Prefix(p) => name.qname.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with(':')),
            Self::Nothing => false,
        }
    }
}

/// Where the first step of a path starts.
enum Start {
    Document,
    /// A relative path: the context at this token.
    Around(usize),
    /// The variable at this token.
    Variable(usize),
    Unknown,
}

/// The index of `name` in `names`, adding it.
fn interned(names: &mut Vec<Name>, seen: &mut std::collections::HashMap<String, usize>, name: Name) -> usize {
    let key = format!("{}\u{0}{}", name.written, name.qname);
    *seen.entry(key).or_insert_with(|| {
        names.push(name);
        names.len() - 1
    })
}

impl PathIndex {
    pub fn new(text: &str) -> Self {
        if text.len() > MAX_TEXT {
            return Self::default();
        }
        let tree = xmlcraft_xsd::dom::build(&xmlcraft_syntax::parse(text).syntax());
        // The prefixes a query may use are those the root binds (as in the run).
        let bound: Vec<(String, String)> =
            tree.root().map(|r| tree.in_scope(r).into_iter().filter_map(|(p, uri)| p.map(|p| (p, uri))).collect()).unwrap_or_default();
        let written = |namespace: Option<&str>, qname: &str, local: &str| match namespace {
            None => local.to_owned(),
            Some("http://www.w3.org/XML/1998/namespace") => format!("xml:{local}"),
            Some(uri) => {
                let own = qname.split_once(':').map(|(p, _)| p);
                let same = |p: &str| bound.iter().any(|(b, u)| b == p && u == uri);
                match own.filter(|p| same(p)).or_else(|| bound.iter().find(|(_, u)| u == uri).map(|(p, _)| p.as_str())) {
                    Some(prefix) => format!("{prefix}:{local}"),
                    None => format!("*:{local}"),
                }
            }
        };
        let mut index = Self::default();
        let (mut element_names, mut attribute_names) = Default::default();
        for el in tree.elements.iter().take(MAX_ELEMENTS) {
            let name = Name { written: written(el.namespace.as_deref(), &el.qname, &el.local), qname: el.qname.clone(), local: el.local.clone() };
            let name = interned(&mut index.elements, &mut element_names, name);
            let mut attributes = Vec::new();
            for a in &el.attrs {
                if a.qname == "xmlns" || a.qname.starts_with("xmlns:") {
                    continue;
                }
                let name = Name { written: written(a.namespace.as_deref(), &a.qname, &a.local), qname: a.qname.clone(), local: a.local.clone() };
                attributes.push(interned(&mut index.attributes, &mut attribute_names, name));
            }
            // (A parent that does not come first would not be followed rightly: such a node is taken as a root.)
            let parent = el.parent.filter(|p| *p < index.nodes.len());
            index.nodes.push(Node { parent, name, attributes });
        }
        index
    }

    fn document(&self) -> Set {
        Set { document: true, elements: vec![false; self.nodes.len()], attributes: false }
    }

    /// Every node: what is taken for a context that cannot be told.
    fn everything(&self) -> Set {
        Set { document: true, elements: vec![true; self.nodes.len()], attributes: false }
    }

    fn step(&self, from: &Set, axis: Axis, test: &Test) -> Set {
        let n = self.nodes.len();
        let has = |v: &[bool], i: usize| v.get(i).copied().unwrap_or(false);
        let mut out = vec![false; n];
        let mut document = false;
        if from.attributes {
            // From an attribute only its element (or itself) is reached.
            return match axis {
                Axis::Parent => Set { document: false, elements: from.elements.clone(), attributes: false },
                Axis::Itself => from.clone(),
                _ => Set { document: false, elements: out, attributes: false },
            };
        }
        let set = &from.elements;
        let set_flag = |out: &mut Vec<bool>, i: usize| {
            if let Some(o) = out.get_mut(i) {
                *o = true;
            }
        };
        match axis {
            Axis::Attribute => {
                return Set { document: false, elements: set.clone(), attributes: true };
            }
            Axis::Child => {
                for (i, node) in self.nodes.iter().enumerate() {
                    if node.parent.map_or(from.document, |p| has(set, p)) {
                        set_flag(&mut out, i);
                    }
                }
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                for (i, node) in self.nodes.iter().enumerate() {
                    if node.parent.map_or(from.document, |p| has(set, p) || has(&out, p)) {
                        set_flag(&mut out, i);
                    }
                }
                if axis == Axis::DescendantOrSelf {
                    for (o, s) in out.iter_mut().zip(set) {
                        *o |= *s;
                    }
                    document = from.document;
                }
            }
            Axis::Itself => {
                out.clone_from(set);
                document = from.document;
            }
            Axis::Parent | Axis::Ancestor | Axis::AncestorOrSelf => {
                for (i, node) in self.nodes.iter().enumerate().rev() {
                    let below = has(set, i) || (axis != Axis::Parent && has(&out, i));
                    if below {
                        match node.parent {
                            Some(p) => set_flag(&mut out, p),
                            None => document = true,
                        }
                    }
                }
                if axis == Axis::AncestorOrSelf {
                    for (o, s) in out.iter_mut().zip(set) {
                        *o |= *s;
                    }
                    document |= from.document;
                }
            }
            Axis::FollowingSibling | Axis::PrecedingSibling => {
                let mut seen = vec![false; n];
                let mut visit = |i: usize| {
                    let Some(Some(p)) = self.nodes.get(i).map(|node| node.parent) else { return };
                    if has(&seen, p) {
                        set_flag(&mut out, i);
                    }
                    if has(set, i) {
                        set_flag(&mut seen, p);
                    }
                };
                if axis == Axis::FollowingSibling {
                    (0..n).for_each(&mut visit);
                } else {
                    (0..n).rev().for_each(&mut visit);
                }
            }
            // (Roughly: all that comes after the first, or before the last.)
            Axis::Following => {
                let first = set.iter().position(|s| *s).unwrap_or(n);
                out.iter_mut().skip(first.saturating_add(1)).for_each(|o| *o = true);
            }
            Axis::Preceding => {
                let last = set.iter().rposition(|s| *s).unwrap_or(0);
                out.iter_mut().take(last).for_each(|o| *o = true);
            }
        }
        for (o, node) in out.iter_mut().zip(&self.nodes) {
            *o = *o && self.elements.get(node.name).is_some_and(|name| test.passes(name));
        }
        document &= matches!(test, Test::Any);
        Set { document, elements: out, attributes: false }
    }

    /// The element and attribute names that may be written at `offset` of `query`: the elements along the axis of the step there, the
    /// attributes of the elements the path before it leads to. As a path writes them, each once, in document order.
    pub fn names_at(&self, query: &str, offset: usize) -> DocumentNames {
        let mut names = DocumentNames::default();
        if query.len() > MAX_QUERY {
            return names;
        }
        let Some((start, _, dollar)) = typed_at(query, offset) else { return names };
        if dollar {
            return names;
        }
        let toks = lex(query);
        let path = Path { index: self, text: query, toks: &toks };
        let mut k = toks.iter().take_while(|t| t.end <= start).count();
        let mut axis = Axis::Child;
        if path.punct(k, b'@') {
            axis = Axis::Attribute;
            k -= 1;
        } else if let Some(named) = path.axis_before(k) {
            axis = named;
            k = k.saturating_sub(3);
        }
        let context = path.context_before_step(k, 0);
        let along = self.step(&context, if axis == Axis::Attribute { Axis::Child } else { axis }, &Test::Any);
        let mut seen = vec![false; self.elements.len()];
        let mut seen_attributes = vec![false; self.attributes.len()];
        // (An attribute has no attributes of its own.)
        let owners = !context.attributes;
        for ((node, along), context) in self.nodes.iter().zip(&along.elements).zip(&context.elements) {
            if *along
                && axis != Axis::Attribute
                && names.elements.len() < MAX_NAMES
                && let (Some(seen), Some(name)) = (seen.get_mut(node.name), self.elements.get(node.name))
                && !std::mem::replace(seen, true)
                && !names.elements.contains(&name.written)
            {
                names.elements.push(name.written.clone());
            }
            if owners && *context {
                for &a in &node.attributes {
                    if names.attributes.len() < MAX_NAMES
                        && let (Some(seen), Some(name)) = (seen_attributes.get_mut(a), self.attributes.get(a))
                        && !std::mem::replace(seen, true)
                        && !names.attributes.contains(&name.written)
                    {
                        names.attributes.push(name.written.clone());
                    }
                }
            }
        }
        names
    }
}

/// The query read backwards, over the document it is for.
struct Path<'a> {
    index: &'a PathIndex,
    text: &'a str,
    toks: &'a [Tok],
}

impl Path<'_> {
    /// The token before place `k` (a count of tokens).
    fn before(&self, k: usize) -> Option<&Tok> {
        k.checked_sub(1).and_then(|n| self.toks.get(n))
    }

    fn punct(&self, k: usize, c: u8) -> bool {
        is_punct(self.before(k), c)
    }

    fn name(&self, k: usize) -> Option<&str> {
        self.before(k).filter(|t| t.k == K::Name).map(|t| word(self.text, t))
    }

    /// The axis written right before place `k` (`name::`).
    fn axis_before(&self, k: usize) -> Option<Axis> {
        if !self.punct(k, b':') || !self.punct(k.checked_sub(1)?, b':') {
            return None;
        }
        Axis::named(self.name(k.checked_sub(2)?)?)
    }

    /// The `/`, `//` or `!` right before place `k`: the place before it, and whether it is `//`.
    fn separator(&self, k: usize) -> Option<(usize, bool)> {
        if self.punct(k, b'!') {
            return Some((k - 1, false));
        }
        if !self.punct(k, b'/') {
            return None;
        }
        let double = self.punct(k - 1, b'/');
        Some((k - 1 - usize::from(double), double))
    }

    /// Whether a step (or a primary expression a path goes on from) ends at place `k`.
    fn step_ends(&self, k: usize) -> bool {
        let Some(t) = self.before(k) else { return false };
        match t.k {
            K::Var | K::Str | K::Num | K::Opaque => true,
            K::Punct(c) => matches!(c, b')' | b']' | b'}' | b'.' | b'*'),
            K::Name => {
                // (`… return /a`: a keyword after an operand is not a step; `a/return/b` names an element.)
                let prev = k - 1;
                let keyword = BEFORE_OPERAND.contains(&word(self.text, t))
                    && self.separator(prev).is_none()
                    && !self.punct(prev, b'@')
                    && !self.punct(prev, b':')
                    && self
                        .before(prev)
                        .is_some_and(|p| matches!(p.k, K::Var | K::Str | K::Num | K::Name | K::Punct(b')' | b']' | b'}' | b'.' | b'*')));
                !keyword
            }
        }
    }

    /// The place of the bracket that opens what the bracket at token `close` closes.
    fn opening(&self, close: usize) -> Option<usize> {
        let level = self.toks.get(close)?.depth;
        self.toks.get(..close)?.iter().rposition(|t| t.depth == level && matches!(t.k, K::Punct(b'(' | b'[' | b'{')))
    }

    /// The set of nodes the step at place `k` (after any axis) starts from.
    fn context_before_step(&self, k: usize, follow: usize) -> Set {
        match self.separator(k) {
            None => self.context_around(k, follow),
            Some((before, double)) => {
                let set = if self.step_ends(before) { self.path_to(before, follow) } else { self.index.document() };
                if double { self.index.step(&set, Axis::DescendantOrSelf, &Test::Any) } else { set }
            }
        }
    }

    /// The context item at place `k`: what the predicate it is in filters, what the step it is in the parentheses of starts from,
    /// else the document.
    fn context_around(&self, k: usize, follow: usize) -> Set {
        if follow > MAX_FOLLOW {
            return self.index.everything();
        }
        let mut closed = 0usize;
        let mut j = k;
        while let Some(t) = self.before(j) {
            j -= 1;
            match t.k {
                K::Punct(b')' | b']' | b'}') => closed += 1,
                K::Punct(c @ (b'(' | b'[' | b'{')) => {
                    if closed > 0 {
                        closed -= 1;
                    } else if c == b'[' && self.step_ends(j) {
                        return self.path_to(j, follow + 1);
                    } else {
                        // A function's arguments and parentheses keep the context of where they stand: after a `/`, that of the path.
                        let m = if c == b'(' && self.name(j).is_some_and(|w| !BEFORE_OPERAND.contains(&w)) { j - 1 } else { j };
                        return self.context_before_step(m, follow + 1);
                    }
                }
                K::Punct(b';') if closed == 0 => break,
                K::Punct(b'!') if closed == 0 && !self.toks.get(j + 1).is_some_and(|t| t.k == K::Punct(b'=')) => {
                    return self.path_to(j, follow + 1);
                }
                _ => {}
            }
        }
        self.index.document()
    }

    /// The nodes the path that ends at place `end` leads to.
    fn path_to(&self, end: usize, follow: usize) -> Set {
        if follow > MAX_FOLLOW {
            return self.index.everything();
        }
        let (start, steps) = self.steps_to(end);
        let mut set = match start {
            Start::Document => self.index.document(),
            Start::Around(k) => self.context_around(k, follow + 1),
            Start::Variable(at) => self.variable(at, follow + 1),
            Start::Unknown => self.index.everything(),
        };
        for (axis, test) in steps.iter().rev() {
            set = self.index.step(&set, *axis, test);
        }
        set
    }

    /// The steps of the path that ends at place `end`, last first, and where it starts.
    fn steps_to(&self, end: usize) -> (Start, Vec<(Axis, Test)>) {
        let mut steps = Vec::new();
        let mut k = end;
        while steps.len() < MAX_STEPS {
            // (Predicates are not evaluated.)
            while self.punct(k, b']') {
                let Some(open) = self.opening(k - 1) else { return (Start::Unknown, steps) };
                k = open;
            }
            let Some(t) = self.before(k) else { return (Start::Unknown, steps) };
            let mut axis = Axis::Child;
            let test = match t.k {
                K::Name => {
                    let name = word(self.text, t).to_owned();
                    if self.punct(k - 1, b':') && self.punct(k.saturating_sub(2), b'*') {
                        k -= 3;
                        Test::Local(name)
                    } else {
                        k -= 1;
                        Test::Name(name)
                    }
                }
                K::Punct(b'*') => {
                    let prefix = if self.punct(k - 1, b':') { self.name(k.saturating_sub(2)).map(str::to_owned) } else { None };
                    match prefix {
                        Some(p) => {
                            k -= 3;
                            Test::Prefix(p)
                        }
                        None => {
                            k -= 1;
                            Test::Any
                        }
                    }
                }
                K::Punct(b'.') => {
                    if self.punct(k - 1, b'.') {
                        axis = Axis::Parent;
                        k -= 2;
                    } else {
                        axis = Axis::Itself;
                        k -= 1;
                    }
                    Test::Any
                }
                K::Punct(b')') => {
                    let Some(open) = self.opening(k - 1) else { return (Start::Unknown, steps) };
                    let test = match self.name(open) {
                        Some("node" | "element") => Test::Any,
                        Some("attribute") => {
                            axis = Axis::Attribute;
                            Test::Any
                        }
                        Some("text" | "comment" | "processing-instruction") => Test::Nothing,
                        Some("root") => return (Start::Document, steps),
                        _ => return (Start::Unknown, steps),
                    };
                    k = open - 1;
                    test
                }
                K::Var => return (Start::Variable(k - 1), steps),
                _ => return (Start::Unknown, steps),
            };
            if self.punct(k, b'@') {
                axis = Axis::Attribute;
                k -= 1;
            } else if let Some(named) = self.axis_before(k) {
                axis = named;
                k = k.saturating_sub(3);
            }
            steps.push((axis, test));
            match self.separator(k) {
                None => return (Start::Around(k), steps),
                Some((before, double)) => {
                    if double {
                        steps.push((Axis::DescendantOrSelf, Test::Any));
                    }
                    if !self.step_ends(before) {
                        return (Start::Document, steps);
                    }
                    k = before;
                }
            }
        }
        (Start::Unknown, steps)
    }

    /// What the variable read at token `at` is bound to: the nodes its binding's path leads to.
    fn variable(&self, at: usize, follow: usize) -> Set {
        let Some(used) = self.toks.get(at) else { return self.index.everything() };
        let name = word(self.text, used);
        for (n, t) in self.toks.iter().enumerate().take(at).rev() {
            if t.k != K::Var || word(self.text, t) != name {
                continue;
            }
            let binding = self.name(n).is_some_and(|w| matches!(w, "for" | "let" | "some" | "every" | "variable")) || self.punct(n, b',');
            if !binding {
                continue;
            }
            // (`$x in E`, `$x := E`, with a type between.)
            let input = (n + 1..at.min(n + 12)).find_map(|i| {
                let t = self.toks.get(i)?;
                if t.k == K::Name && word(self.text, t) == "in" {
                    Some(i + 1)
                } else if t.k == K::Punct(b':') && is_punct(self.toks.get(i + 1), b'=') {
                    Some(i + 2)
                } else {
                    None
                }
            });
            let Some(from) = input else { continue };
            let end = (from..at)
                .find(|&i| {
                    let Some(x) = self.toks.get(i) else { return true };
                    if x.depth < t.depth {
                        return true;
                    }
                    let clause = x.k == K::Name
                        && matches!(word(self.text, x), "return" | "where" | "for" | "let" | "order" | "stable" | "group" | "count" | "satisfies")
                        && self.separator(i).is_none()
                        && !self.punct(i, b'@');
                    x.depth == t.depth && (clause || matches!(x.k, K::Punct(b',' | b';')))
                })
                .unwrap_or(at);
            return if end > from && self.step_ends(end) { self.path_to(end, follow) } else { self.index.everything() };
        }
        self.index.everything()
    }
}

/// Whether the caret at `offset` follows something that asks for a list before a letter is typed.
fn after_trigger(query: &str, offset: usize) -> bool {
    query.get(..offset).is_some_and(|b| ["/", "[", "@", "::", "$", "*:"].iter().any(|t| b.ends_with(t)))
}

/// The completion of a query field: [`complete`] with the names of the path, listed without being asked after a `/`, `[`, `@`, `::`
/// or `$`.
fn complete_field(query: &str, offset: usize, explicit: bool, modules: &[Imported], index: Option<&PathIndex>) -> Option<XQueryCompletion> {
    if query.len() > MAX_QUERY {
        return None;
    }
    let names = index.map(|i| i.names_at(query, offset));
    let mut found = complete(query, offset, explicit || after_trigger(query, offset), modules, names.as_ref())?;
    let replaced: Range<usize> = found.replace.clone();
    let typed = query.get(replaced)?;
    // (What is written whole comes first, so that accepting does not write a longer name instead.)
    found.items.sort_by_key(|i| i.insert.trim_end() != typed);
    // (`contains` before `contains-token`: of two names that begin alike, the shorter is the likelier one.)
    for n in 1..found.items.len() {
        let mut at = n;
        while let (Some(before), Some(item)) = (at.checked_sub(1).and_then(|b| found.items.get(b)), found.items.get(at))
            && before.label.len() > item.label.len()
            && before.label.starts_with(&item.label)
        {
            found.items.swap(at - 1, at);
            at -= 1;
        }
    }
    Some(found)
}

/// What may be written at `offset` of an XQuery query typed into a field. `modules` are those it imports, `index` the document it
/// runs on; `explicit` when completion was asked for.
pub fn complete_xquery_field(
    query: &str,
    offset: usize,
    explicit: bool,
    modules: &[Imported],
    index: Option<&PathIndex>,
) -> Option<XQueryCompletion> {
    finished(query, complete_field(query, offset, explicit, modules, index)?, explicit)
}

/// What may be written at `offset` of an XPath expression: the element and attribute names at that step of the path in the document
/// `index` was made from, functions with their signatures, the variables in scope, axes, node tests and XPath's keywords.
pub fn complete_xpath(expression: &str, offset: usize, explicit: bool, index: Option<&PathIndex>) -> Option<XQueryCompletion> {
    let mut found = complete_field(expression, offset, explicit, &[], index)?;
    found.items.retain(|i| match i.kind {
        XQueryKind::Keyword => {
            XPATH_KEYWORDS.contains(&i.label.as_str())
                || OPERATORS.contains(&i.label.as_str())
                || AXES.contains(&i.label.as_str())
                || NODE_TESTS.contains(&i.label.as_str())
        }
        XQueryKind::Prefix => !matches!(i.label.as_str(), "local:" | "err:" | "xsi:"),
        XQueryKind::Annotation => false,
        XQueryKind::Function | XQueryKind::Variable | XQueryKind::Element | XQueryKind::Attribute => true,
    });
    finished(expression, found, explicit)
}

/// Nothing when the list is empty, or when its first item would write what is there already and it was not asked for.
fn finished(query: &str, found: XQueryCompletion, explicit: bool) -> Option<XQueryCompletion> {
    let typed = query.get(found.replace.clone())?;
    let nothing_to_do = !explicit && found.items.first().is_some_and(|i| i.insert.trim_end() == typed);
    (!found.items.is_empty() && !nothing_to_do).then_some(found)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const DOC: &str = "<catalog xmlns:m='urn:m'><book id='1' lang='en'><title>A</title><author><name>N</name></author></book>\
                       <magazine issue='2'><title>B</title><m:price currency='EUR'>3</m:price></magazine></catalog>";

    /// The completion at the `|` of `query`: the labels of the names (elements and attributes) and of the rest.
    fn at(query: &str, doc: &str, xpath: bool) -> (Vec<String>, Vec<String>) {
        let offset = query.find('|').expect("a caret");
        let query = query.replacen('|', "", 1);
        let index = PathIndex::new(doc);
        let found =
            if xpath { complete_xpath(&query, offset, false, Some(&index)) } else { complete_xquery_field(&query, offset, false, &[], Some(&index)) };
        let (mut names, mut rest) = (Vec::new(), Vec::new());
        for i in found.into_iter().flat_map(|f| f.items) {
            if matches!(i.kind, XQueryKind::Element | XQueryKind::Attribute) {
                names.push(i.label);
            } else {
                rest.push(i.label);
            }
        }
        (names, rest)
    }

    fn names(query: &str) -> Vec<String> {
        at(query, DOC, true).0
    }

    #[test]
    fn the_names_offered_are_those_at_that_step_of_the_path() {
        for (query, expected) in [
            ("/|", &["catalog"][..]),
            ("/catalog/|", &["book", "magazine"]),
            ("//book/|", &["title", "author"]),
            ("//book//|", &["title", "author", "name"]),
            ("//magazine/|", &["title", "m:price"]),
            ("//book/author/../|", &["title", "author"]),
            ("//name/parent::|", &["author"]),
            ("//name/ancestor::|", &["catalog", "book", "author"]),
            ("//book/following-sibling::|", &["magazine"]),
            ("//book[|", &["title", "author"]),
            ("//book[title = 'A' and a|", &["author"]),
            ("//book[count(author/|", &["name"]),
            ("count(//magazine/|", &["title", "m:price"]),
            ("//book[@id = '1']/au|", &["author"]),
            ("//*:book/|", &["title", "author"]),
            ("//book/@|", &["id", "lang"]),
            ("//book/attribute::|", &["id", "lang"]),
            ("//magazine[@|", &["issue"]),
            ("//magazine/*/@|", &["currency"]),
            ("//book/@id/|", &[]),
            ("//book/title/text()/|", &[]),
            ("//nothing/|", &[]),
            ("//title | //name/|", &[]),
            ("for $b in //book return $b/|", &["title", "author"]),
            ("let $m := /catalog/magazine return $m/m:|", &["m:price"]),
            ("for $b in //book, $a in $b/author return $a/|", &["name"]),
            ("some $b in //book satisfies $b/|", &["title", "author"]),
            // Where the start of a path cannot be told, every element is taken for it.
            ("doc('a.xml')/book/|", &["title", "author"]),
        ] {
            assert_eq!(names(query), expected, "{query}");
        }
        assert_eq!(names("//book/ti|"), ["title"]);
        assert_eq!(names("//book[. = 'x/|"), Vec::<String>::new(), "nothing inside a string");
    }

    #[test]
    fn a_name_in_a_default_namespace_is_written_with_a_star_and_found_by_its_local_part() {
        let doc = "<r xmlns='urn:d'><item n='1'/><x:other xmlns:x='urn:x'/></r>";
        assert_eq!(at("/|", doc, true).0, ["*:r"]);
        assert_eq!(at("/*:r/|", doc, true).0, ["*:item", "*:other"], "a prefix the root does not bind cannot be used");
        assert_eq!(at("//it|", doc, true).0, ["*:item"]);
        assert_eq!(at("//*:it|", doc, true).0, ["*:item"]);
        let index = PathIndex::new(doc);
        let found = complete_xpath("//*:it", 6, false, Some(&index)).expect("found");
        assert_eq!(found.replace, 2..6, "the star is replaced with the name");
        assert_eq!(at("//*:item/@|", doc, true).0, ["n"]);
    }

    #[test]
    fn functions_variables_and_keywords_are_offered_and_xquery_only_ones_are_not() {
        let (_, rest) = at("//book[cont|", DOC, true);
        assert_eq!(rest.first().map(String::as_str), Some("contains"), "the shorter name first: {rest:?}");
        let (_, variables) = at("for $price in //m:price, $other in //book return $|", DOC, true);
        assert_eq!(variables, ["$other", "$price"]);
        let (_, rest) = at("|", DOC, true);
        assert!(rest.is_empty(), "nothing is listed before anything is typed: {rest:?}");
        let (_, xpath) = at("tr|", DOC, true);
        assert!(!xpath.contains(&"try".to_owned()) && !xpath.contains(&"typeswitch".to_owned()), "{xpath:?}");
        let (_, xquery) = at("tr|", DOC, false);
        assert!(xquery.contains(&"try".to_owned()), "{xquery:?}");
    }

    #[test]
    fn nothing_is_offered_when_what_is_typed_is_all_there_is() {
        assert_eq!(names("/catalog|"), Vec::<String>::new());
        let index = PathIndex::new(DOC);
        assert!(complete_xpath("/catalog", 8, true, Some(&index)).is_some(), "asked for, it is listed");
    }

    #[test]
    fn any_place_of_any_text_is_answered() {
        let index = PathIndex::new("<a><b c='é'/></a>");
        for query in ["//é[@|", "$x/(]})/[[", "for $x in $x return $x/", "a/b/c]]]]/", "::::@@//..", "(: / :)/ *:", "let $a := $a/b return $a//"] {
            for offset in 0..=query.len() + 1 {
                let _ = complete_xpath(query, offset, true, Some(&index));
                let _ = complete_xquery_field(query, offset, true, &[], Some(&index));
                let _ = index.names_at(query, offset);
            }
        }
        let deep = "(".repeat(2_000) + &"a[".repeat(2_000) + "x/";
        let _ = index.names_at(&deep, deep.len());
    }

    #[test]
    fn every_built_in_function_offered_is_one_the_engines_have() {
        let mut missing = Vec::new();
        for b in BUILTINS.iter().filter(|b| !NOT_IN_ENGINE.contains(&b.name)) {
            let call = format!("if (false()) then {}({}) else 1", b.name, vec!["()"; b.arity().0].join(", "));
            let unknown = |e: &xmlcraft_query::QueryError| e.phase == xmlcraft_query::Phase::Compile && e.code == "XPST0017";
            if xmlcraft_query::evaluate("<a/>", &call, &xmlcraft_query::Options::default()).is_err_and(|e| unknown(&e)) {
                missing.push(format!("XPath lacks {}", b.name));
            }
            if xmlcraft_xquery::evaluate(&call, None, &xmlcraft_xquery::Options::default()).is_err_and(|e| unknown(&e)) {
                missing.push(format!("XQuery lacks {}", b.name));
            }
        }
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    }
}
