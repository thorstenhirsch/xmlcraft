//! The XML syntax (the specification's §3, with what §4.1 to §4.10 do while the text is read): annotations, white space, `name`
//! attributes, `ns`, QNames and `datatypeLibrary`, and the check of what each element may hold.

use std::ops::Range;
use std::sync::Arc;

use rowan::NodeOrToken;
use xmlcraft_syntax::{Code, Limits, Severity, SyntaxKind, SyntaxNode, XML_NAMESPACE, is_ncname, parse_with};

use crate::NAMESPACE;
use crate::ast::{Combine, Item, Loc, Pat, PatKind};
use crate::datatype::{Context, datatype, is_known_library};
use crate::entities::{Entities, normalize_line_ends};
use crate::load::{MAX_NESTING, MAX_TOTAL_BYTES, Reading};
use crate::name::NameClass;

/// How many well-formedness problems of one schema document are listed.
const MAX_SYNTAX_PROBLEMS: usize = 10;
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns";

/// The namespace declarations in scope.
#[derive(Default, Clone)]
struct Scope {
    prefixes: Vec<(String, String)>,
    default: String,
}

impl Scope {
    fn prefix(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some(XML_NAMESPACE);
        }
        self.prefixes.iter().rev().find(|(p, _)| p == prefix).map(|(_, uri)| uri.as_str()).filter(|uri| !uri.is_empty())
    }
}

struct Attr {
    ns: String,
    local: String,
    value: String,
    span: Range<usize>,
}

struct Elem {
    ns: String,
    local: String,
    name: String,
    /// The name in the start tag: where problems with the element are pointed at.
    span: Range<usize>,
    attrs: Vec<Attr>,
    children: Vec<Node>,
    scope: Arc<Scope>,
    base: String,
}

enum Node {
    Element(Elem),
    Text(String, Range<usize>),
}

impl Elem {
    fn attribute(&self, name: &str) -> Option<&Attr> {
        self.attrs.iter().find(|a| a.ns.is_empty() && a.local == name)
    }
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

/// Read the schema document `text` (document number `doc`, at `location`); `inherited_ns` is the `ns` of the `include` or
/// `externalRef` that names it.
pub(crate) fn read(reading: &mut Reading<'_>, doc: u32, text: &str, location: &str, inherited_ns: &str) -> Option<Pat> {
    let parsed = parse_with(text, &Limits { max_bytes: MAX_TOTAL_BYTES, max_depth: 1024, max_diagnostics: 100 });
    let problems: Vec<_> = parsed
        .diagnostics()
        .iter()
        .filter(|d| d.severity() == Severity::Error || matches!(d.code, Code::NestingTooDeep | Code::TooLarge))
        .take(MAX_SYNTAX_PROBLEMS)
        .collect();
    if !problems.is_empty() {
        for d in problems {
            reading.error(Loc::new(doc, d.span.clone()), format!("the schema document is not well-formed: {}", d.message()));
        }
        return None;
    }
    let root = parsed.syntax();
    let entities = Entities::of(&root);
    let Some(first) = root.children().find(|c| c.kind() == SyntaxKind::Element) else {
        reading.error(Loc::new(doc, 0..0), "the schema document has no root element");
        return None;
    };
    let mut builder = Builder { reading, doc, entities };
    let element = builder.element(&first, &Arc::new(Scope::default()), location, 0)?;
    let inherited = Inherited { ns: inherited_ns.to_owned(), library: String::new() };
    if element.ns != NAMESPACE {
        let what = if element.ns.is_empty() { "no namespace".to_owned() } else { format!("the namespace '{}'", element.ns) };
        builder.reading.error(
            Loc::new(doc, element.span.clone()),
            format!("this is not a RELAX NG schema: its root element '{}' is in {what}, not in '{NAMESPACE}'", element.name),
        );
        return None;
    }
    let mut reader = Reader { reading: builder.reading, doc };
    reader.pattern(&element, &inherited)
}

/// Builds the tree of elements and text from the syntax tree.
struct Builder<'r, 'l> {
    reading: &'r mut Reading<'l>,
    doc: u32,
    entities: Entities,
}

impl Builder<'_, '_> {
    fn element(&mut self, node: &SyntaxNode, scope: &Arc<Scope>, base: &str, depth: usize) -> Option<Elem> {
        let start = node.children().find(|c| c.kind() == SyntaxKind::StartTag)?;
        let name_token = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
        let name = name_token.text().to_owned();
        let span = usize::from(name_token.text_range().start())..usize::from(name_token.text_range().end());
        let at = Loc::new(self.doc, span.clone());
        if depth >= MAX_NESTING {
            self.reading.error(at, format!("the schema is nested more than {MAX_NESTING} elements deep"));
            return None;
        }
        let mut own = (**scope).clone();
        let mut declared = false;
        let mut written = Vec::new();
        for attribute in start.children().filter(|c| c.kind() == SyntaxKind::Attribute) {
            let Some(token) = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name) else {
                continue;
            };
            let raw = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue).map(|v| v.text().to_string()).unwrap_or_default();
            let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or_default();
            let Some(value) = self.entities.attribute_value(inner) else {
                self.reading.error(Loc::new(self.doc, range_of(&attribute)), "the value refers to an entity that is not known");
                continue;
            };
            match token.text() {
                "xmlns" => {
                    own.default = value;
                    declared = true;
                }
                other => match other.strip_prefix("xmlns:") {
                    Some(prefix) => {
                        own.prefixes.push((prefix.to_owned(), value));
                        declared = true;
                    }
                    None => written.push((other.to_owned(), value, range_of(&attribute))),
                },
            }
        }
        let scope = if declared { Arc::new(own) } else { Arc::clone(scope) };
        let (ns, local) = self.expand(&name, &scope, true, at)?;
        let mut attrs = Vec::new();
        for (written_name, value, range) in written {
            let at = Loc::new(self.doc, range.clone());
            let (ns, local) = self.expand(&written_name, &scope, false, at)?;
            attrs.push(Attr { ns, local, value, span: range });
        }
        let base = match attrs.iter().find(|a| a.ns == XML_NAMESPACE && a.local == "base") {
            Some(a) if !a.value.is_empty() => xmlcraft_resolve::join(base, &a.value),
            _ => base.to_owned(),
        };
        let mut children = Vec::new();
        let mut pending: Option<(String, Range<usize>)> = None;
        let push_text = |pending: &mut Option<(String, Range<usize>)>, text: &str, range: Range<usize>| match pending {
            Some((all, span)) => {
                all.push_str(text);
                span.end = range.end;
            }
            None => *pending = Some((text.to_owned(), range)),
        };
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Token(token) => {
                    let range = usize::from(token.text_range().start())..usize::from(token.text_range().end());
                    match token.kind() {
                        SyntaxKind::Text => push_text(&mut pending, &normalize_line_ends(token.text()), range),
                        SyntaxKind::CharRef | SyntaxKind::EntityRef => match self.entities.text_of(token.text()) {
                            Some(text) => push_text(&mut pending, &text, range),
                            None => self.reading.error(Loc::new(self.doc, range), format!("the entity '{}' is not known", token.text())),
                        },
                        _ => {}
                    }
                }
                NodeOrToken::Node(child) => match child.kind() {
                    SyntaxKind::Element => {
                        if let Some((text, range)) = pending.take() {
                            children.push(Node::Text(text, range));
                        }
                        children.extend(self.element(&child, &scope, &base, depth + 1).map(Node::Element));
                    }
                    SyntaxKind::CData => {
                        let text = child.text().to_string();
                        let inner = text.strip_prefix("<![CDATA[").map(|t| t.strip_suffix("]]>").unwrap_or(t)).unwrap_or(&text);
                        push_text(&mut pending, &normalize_line_ends(inner), range_of(&child));
                    }
                    _ => {}
                },
            }
        }
        if let Some((text, range)) = pending.take() {
            children.push(Node::Text(text, range));
        }
        Some(Elem { ns, local, name, span, attrs, children, scope, base })
    }

    fn expand(&mut self, written: &str, scope: &Scope, default: bool, at: Loc) -> Option<(String, String)> {
        match written.split_once(':') {
            Some((prefix, local)) => match scope.prefix(prefix) {
                Some(uri) => Some((uri.to_owned(), local.to_owned())),
                None => {
                    self.reading.error(at, format!("the namespace prefix '{prefix}' is not declared"));
                    None
                }
            },
            None => Some((if default { scope.default.clone() } else { String::new() }, written.to_owned())),
        }
    }
}

/// What an element gets from those around it.
#[derive(Clone, Default)]
struct Inherited {
    ns: String,
    library: String,
}

/// Where a name class is being read, which decides what names it may hold.
#[derive(Clone, Copy, Default)]
struct Within {
    attribute: bool,
    any_name_except: bool,
    ns_name_except: bool,
    depth: usize,
}

struct Reader<'r, 'l> {
    reading: &'r mut Reading<'l>,
    doc: u32,
}

/// Whether `value` can be a `datatypeLibrary`: empty, or an absolute URI reference without a fragment, whose escapes are whole.
fn is_library_uri(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    if value.contains('#') {
        return false;
    }
    let Some((scheme, rest)) = value.split_once(':') else { return false };
    let scheme_ok =
        scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let escapes_ok = value.split('%').skip(1).all(|after| {
        let mut chars = after.chars();
        chars.next().is_some_and(|c| c.is_ascii_hexdigit()) && chars.next().is_some_and(|c| c.is_ascii_hexdigit())
    });
    scheme_ok && !rest.is_empty() && escapes_ok
}

fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\r', '\n'])
}

fn is_blank(value: &str) -> bool {
    trim(value).is_empty()
}

impl Reader<'_, '_> {
    fn loc(&self, span: Range<usize>) -> Loc {
        Loc::new(self.doc, span)
    }

    fn fail(&mut self, e: &Elem, message: impl Into<String>) {
        let at = self.loc(e.span.clone());
        self.reading.error(at, message);
    }

    /// Check the attributes of `e`: `own` are the ones it has beside `ns` and `datatypeLibrary`. Gives what it inherits.
    fn inherit(&mut self, e: &Elem, inherited: &Inherited, own: &[&str]) -> Inherited {
        let mut out = inherited.clone();
        for a in &e.attrs {
            if a.ns.is_empty() {
                match a.local.as_str() {
                    "ns" => out.ns.clone_from(&a.value),
                    "datatypeLibrary" => {
                        if is_library_uri(&a.value) {
                            out.library.clone_from(&a.value);
                        } else {
                            let at = self.loc(a.span.clone());
                            self.reading
                                .error(at, format!("'{}' is not an absolute URI without a fragment, so it names no datatype library", a.value));
                        }
                    }
                    local if own.contains(&local) => {}
                    local => {
                        let at = self.loc(a.span.clone());
                        self.reading.error(at, format!("the element '{}' has no attribute '{local}'", e.name));
                    }
                }
            } else if a.ns == NAMESPACE {
                let at = self.loc(a.span.clone());
                self.reading.error(at, format!("attributes in the RELAX NG namespace are not allowed: '{}'", a.local));
            }
        }
        out
    }

    /// The RELAX NG elements among the children of `e`. Foreign elements are annotations; text other than white space is an error.
    fn elements<'e>(&mut self, e: &'e Elem) -> Vec<&'e Elem> {
        let mut out = Vec::new();
        for child in &e.children {
            match child {
                Node::Element(child) if child.ns == NAMESPACE => out.push(child),
                Node::Element(_) => {}
                Node::Text(text, range) if !is_blank(text) => {
                    let at = self.loc(range.clone());
                    self.reading.error(at, format!("text is not allowed in '{}'", e.name));
                }
                Node::Text(..) => {}
            }
        }
        out
    }

    /// The string content of `value`, `param` and `name`, which may hold no element.
    fn string(&mut self, e: &Elem) -> String {
        let mut out = String::new();
        for child in &e.children {
            match child {
                Node::Text(text, _) => out.push_str(text),
                Node::Element(child) => {
                    let at = self.loc(child.span.clone());
                    self.reading.error(at, format!("'{}' can hold text only", e.name));
                }
            }
        }
        out
    }

    fn no_children(&mut self, e: &Elem) {
        for child in self.elements(e) {
            let at = self.loc(child.span.clone());
            self.reading.error(at, format!("'{}' cannot have child elements", e.name));
        }
    }

    fn patterns(&mut self, elements: &[&Elem], inherited: &Inherited) -> Vec<Pat> {
        elements.iter().filter_map(|e| self.pattern(e, inherited)).collect()
    }

    /// One or more patterns: the children of a `group`, a `define`…
    fn some_patterns(&mut self, e: &Elem, inherited: &Inherited) -> Vec<Pat> {
        let children = self.elements(e);
        if children.is_empty() {
            self.fail(e, format!("'{}' needs at least one pattern", e.name));
        }
        self.patterns(&children, inherited)
    }

    fn ncname(&mut self, e: &Elem, attribute: &str) -> Option<String> {
        let Some(a) = e.attribute(attribute) else {
            self.fail(e, format!("'{}' needs the attribute '{attribute}'", e.name));
            return None;
        };
        let name = trim(&a.value);
        if !is_ncname(name) {
            let at = self.loc(a.span.clone());
            self.reading.error(at, format!("'{name}' is not a name (without a colon)"));
            return None;
        }
        Some(name.to_owned())
    }

    fn pattern(&mut self, e: &Elem, inherited: &Inherited) -> Option<Pat> {
        let at = self.loc(e.span.clone());
        if !self.reading.count(at) || !self.reading.enter(at) {
            return None;
        }
        let out = self.pattern_at(e, inherited, at);
        self.reading.leave();
        out
    }

    fn pattern_at(&mut self, e: &Elem, inherited: &Inherited, at: Loc) -> Option<Pat> {
        let kind = match e.local.as_str() {
            "element" => self.element_pattern(e, inherited)?,
            "attribute" => self.attribute_pattern(e, inherited)?,
            "group" | "interleave" | "choice" | "optional" | "zeroOrMore" | "oneOrMore" | "list" | "mixed" => {
                let inherited = self.inherit(e, inherited, &[]);
                let all = self.some_patterns(e, &inherited);
                match e.local.as_str() {
                    "group" => PatKind::Group(all),
                    "interleave" => PatKind::Interleave(all),
                    "choice" => PatKind::Choice(all),
                    "optional" => PatKind::Optional(all),
                    "zeroOrMore" => PatKind::ZeroOrMore(all),
                    "oneOrMore" => PatKind::OneOrMore(all),
                    "list" => PatKind::List(all),
                    _ => PatKind::Mixed(all),
                }
            }
            "ref" | "parentRef" => {
                self.inherit(e, inherited, &["name"]);
                self.no_children(e);
                let name = self.ncname(e, "name")?;
                if e.local == "ref" { PatKind::Ref(name) } else { PatKind::ParentRef(name) }
            }
            "empty" | "text" | "notAllowed" => {
                self.inherit(e, inherited, &[]);
                self.no_children(e);
                match e.local.as_str() {
                    "empty" => PatKind::Empty,
                    "text" => PatKind::Text,
                    _ => PatKind::NotAllowed,
                }
            }
            "value" => self.value_pattern(e, inherited)?,
            "data" => self.data_pattern(e, inherited)?,
            "externalRef" => return self.external_ref(e, inherited),
            "grammar" => {
                let inherited = self.inherit(e, inherited, &[]);
                PatKind::Grammar(self.grammar_content(e, &inherited, false))
            }
            "include" | "define" | "start" | "div" | "except" | "name" | "anyName" | "nsName" | "param" => {
                self.fail(e, format!("'{}' is not a pattern", e.name));
                return None;
            }
            other => {
                self.fail(e, format!("'{other}' is not a RELAX NG element"));
                return None;
            }
        };
        Some(Pat { kind, loc: at })
    }

    fn element_pattern(&mut self, e: &Elem, inherited: &Inherited) -> Option<PatKind> {
        let own = self.inherit(e, inherited, &["name"]);
        let children = self.elements(e);
        let (name, rest) = match e.attribute("name") {
            Some(a) => (self.qname(e, trim(&a.value), &own.ns, Within::default())?, children.as_slice()),
            None => match children.split_first() {
                Some((first, rest)) => (self.name_class(first, &own, Within::default())?, rest),
                None => {
                    self.fail(e, "'element' needs a name");
                    return None;
                }
            },
        };
        if rest.is_empty() {
            self.fail(e, "'element' needs a pattern for its content");
        }
        let id = self.reading.element_id();
        let content = self.patterns(rest, &own);
        Some(PatKind::Element { id, name, content })
    }

    fn attribute_pattern(&mut self, e: &Elem, inherited: &Inherited) -> Option<PatKind> {
        let own = self.inherit(e, inherited, &["name"]);
        let children = self.elements(e);
        let within = Within { attribute: true, ..Within::default() };
        let (name, rest) = match e.attribute("name") {
            Some(a) => {
                // An unprefixed attribute name is in no namespace unless the `attribute` element itself says `ns` (§4.8).
                let ns = e.attribute("ns").map_or("", |ns| ns.value.as_str());
                (self.qname(e, trim(&a.value), ns, within)?, children.as_slice())
            }
            None => match children.split_first() {
                Some((first, rest)) => (self.name_class(first, &own, within)?, rest),
                None => {
                    self.fail(e, "'attribute' needs a name");
                    return None;
                }
            },
        };
        if rest.len() > 1 {
            self.fail(e, "'attribute' has at most one pattern");
        }
        let content = self.patterns(rest, &own).into_iter().next().map(Box::new);
        Some(PatKind::Attribute { name, content })
    }

    fn context(&self, e: &Elem, ns: &str) -> Context {
        Context { prefixes: e.scope.prefixes.clone(), default: ns.to_owned() }
    }

    fn value_pattern(&mut self, e: &Elem, inherited: &Inherited) -> Option<PatKind> {
        let own = self.inherit(e, inherited, &["type"]);
        let literal = self.string(e);
        let (library, name) = match e.attribute("type") {
            Some(_) => (own.library.clone(), self.ncname(e, "type")?),
            None => (String::new(), "token".to_owned()),
        };
        let context = self.context(e, &own.ns);
        let found = datatype(&library, &name, &[], &context)
            .and_then(|d| d.literal(&literal, &context).map(|_| d).map_err(|why| format!("'{literal}' is not a value of the type '{name}': {why}")));
        match found {
            Ok(datatype) => Some(PatKind::Value { datatype: Arc::new(datatype), literal, context }),
            Err(why) => {
                self.fail(e, why);
                None
            }
        }
    }

    fn data_pattern(&mut self, e: &Elem, inherited: &Inherited) -> Option<PatKind> {
        let own = self.inherit(e, inherited, &["type"]);
        let name = self.ncname(e, "type")?;
        let mut params = Vec::new();
        let mut except: Option<Box<Pat>> = None;
        for child in self.elements(e) {
            match child.local.as_str() {
                "param" if except.is_none() => {
                    self.inherit(child, &own, &["name"]);
                    if let Some(param) = self.ncname(child, "name") {
                        params.push((param, self.string(child)));
                    }
                }
                "except" if except.is_none() => {
                    let inner = self.inherit(child, &own, &[]);
                    let all = self.some_patterns(child, &inner);
                    let loc = self.loc(child.span.clone());
                    // More than one pattern is a choice (§4.12).
                    except = Some(Box::new(Pat { kind: PatKind::Choice(all), loc }));
                }
                _ => {
                    let at = self.loc(child.span.clone());
                    self.reading.error(at, format!("'{}' is not allowed here in 'data'", child.name));
                }
            }
        }
        let context = self.context(e, &own.ns);
        match datatype(&own.library, &name, &params, &context) {
            Ok(datatype) => Some(PatKind::Data { datatype: Arc::new(datatype), except }),
            Err(why) => {
                if !is_known_library(&own.library) {
                    self.fail(e, format!("{why} (this checks only the built-in library, XML Schema datatypes and ID/IDREF/IDREFS)"));
                } else {
                    self.fail(e, why);
                }
                None
            }
        }
    }

    fn external_ref(&mut self, e: &Elem, inherited: &Inherited) -> Option<Pat> {
        let own = self.inherit(e, inherited, &["href"]);
        self.no_children(e);
        let Some(href) = e.attribute("href") else {
            self.fail(e, "'externalRef' needs the attribute 'href'");
            return None;
        };
        let at = self.loc(e.span.clone());
        // Only the `ns` of the `externalRef` itself, or one inherited from around it, is carried into what it names (§4.6).
        self.reading.read_referenced(&href.value, &e.base, &own.ns, at)
    }

    fn grammar_content(&mut self, e: &Elem, inherited: &Inherited, in_include: bool) -> Vec<Item> {
        let mut items = Vec::new();
        for child in self.elements(e) {
            let at = self.loc(child.span.clone());
            if !self.reading.count(at) {
                break;
            }
            match child.local.as_str() {
                "start" => {
                    let own = self.inherit(child, inherited, &["combine"]);
                    let combine = self.combine(child);
                    let mut patterns = self.some_patterns(child, &own);
                    if patterns.len() > 1 {
                        self.fail(child, "'start' has one pattern");
                    }
                    if let Some(pattern) = (!patterns.is_empty()).then(|| patterns.remove(0)) {
                        items.push(Item::Start { combine, pattern, loc: at });
                    }
                }
                "define" => {
                    let own = self.inherit(child, inherited, &["name", "combine"]);
                    let combine = self.combine(child);
                    let name = self.ncname(child, "name");
                    let patterns = self.some_patterns(child, &own);
                    if let Some(name) = name {
                        items.push(Item::Define { name, combine, patterns, loc: at });
                    }
                }
                "div" => {
                    let own = self.inherit(child, inherited, &[]);
                    if self.reading.enter(at) {
                        items.push(Item::Div(self.grammar_content(child, &own, in_include)));
                        self.reading.leave();
                    }
                }
                "include" if !in_include => {
                    let own = self.inherit(child, inherited, &["href"]);
                    let overrides = self.grammar_content(child, &own, true);
                    let Some(href) = child.attribute("href") else {
                        self.fail(child, "'include' needs the attribute 'href'");
                        continue;
                    };
                    items.extend(self.reading.include(&href.value, &child.base, &own.ns, overrides, at));
                }
                _ => {
                    let what = if in_include { "include" } else { "grammar" };
                    self.fail(child, format!("'{}' is not allowed in '{what}'", child.name));
                }
            }
        }
        items
    }

    fn combine(&mut self, e: &Elem) -> Option<Combine> {
        let a = e.attribute("combine")?;
        match trim(&a.value) {
            "choice" => Some(Combine::Choice),
            "interleave" => Some(Combine::Interleave),
            other => {
                let at = self.loc(a.span.clone());
                self.reading.error(at, format!("'combine' is 'choice' or 'interleave', not '{other}'"));
                None
            }
        }
    }

    /// A name written as a QName; an unprefixed one is in `default_ns`.
    fn qname(&mut self, e: &Elem, written: &str, default_ns: &str, within: Within) -> Option<NameClass> {
        let (prefix, local) = match written.split_once(':') {
            Some((prefix, local)) => (Some(prefix), local),
            None => (None, written),
        };
        if !is_ncname(local) || !prefix.is_none_or(is_ncname) {
            self.fail(e, format!("'{written}' is not a name"));
            return None;
        }
        let ns = match prefix {
            Some(prefix) => match e.scope.prefix(prefix) {
                Some(uri) => uri.to_owned(),
                None => {
                    self.fail(e, format!("the namespace prefix '{prefix}' is not declared"));
                    return None;
                }
            },
            None => default_ns.to_owned(),
        };
        if within.attribute {
            if ns.is_empty() && local == "xmlns" {
                self.fail(e, "an attribute cannot be named 'xmlns'");
                return None;
            }
            if ns.trim_end_matches('/') == XMLNS_NAMESPACE {
                self.fail(e, "an attribute cannot be in the namespace of namespace declarations");
                return None;
            }
        }
        Some(NameClass::Name { ns, local: local.to_owned() })
    }

    fn name_class(&mut self, e: &Elem, inherited: &Inherited, within: Within) -> Option<NameClass> {
        let at = self.loc(e.span.clone());
        if !self.reading.count(at) {
            return None;
        }
        if within.depth >= MAX_NESTING {
            self.fail(e, "the name class is nested too deeply");
            return None;
        }
        let deeper = Within { depth: within.depth + 1, ..within };
        match e.local.as_str() {
            "name" => {
                let own = self.inherit(e, inherited, &[]);
                let written = self.string(e);
                // A prefix takes the place of `ns` (§4.10).
                self.qname(e, trim(&written), &own.ns, within)
            }
            "anyName" => {
                if within.any_name_except || within.ns_name_except {
                    self.fail(e, "'anyName' is not allowed in an 'except' of 'anyName' or 'nsName'");
                    return None;
                }
                let own = self.inherit(e, inherited, &[]);
                let except = self.except(e, &own, Within { any_name_except: true, ..deeper })?;
                Some(NameClass::AnyName { except })
            }
            "nsName" => {
                if within.ns_name_except {
                    self.fail(e, "'nsName' is not allowed in an 'except' of 'nsName'");
                    return None;
                }
                let own = self.inherit(e, inherited, &[]);
                if within.attribute && own.ns.trim_end_matches('/') == XMLNS_NAMESPACE {
                    self.fail(e, "an attribute cannot be in the namespace of namespace declarations");
                    return None;
                }
                let except = self.except(e, &own, Within { ns_name_except: true, ..deeper })?;
                Some(NameClass::NsName { ns: own.ns, except })
            }
            "choice" => {
                let own = self.inherit(e, inherited, &[]);
                let children = self.elements(e);
                if children.is_empty() {
                    self.fail(e, "'choice' of names needs at least one");
                    return None;
                }
                let all: Vec<NameClass> = children.iter().filter_map(|c| self.name_class(c, &own, deeper)).collect();
                flat_choice(all)
            }
            _ => {
                self.fail(e, format!("'{}' is not a name class", e.name));
                None
            }
        }
    }

    fn except(&mut self, e: &Elem, inherited: &Inherited, within: Within) -> Option<Option<Box<NameClass>>> {
        let children = self.elements(e);
        let [except] = children.as_slice() else {
            if children.is_empty() {
                return Some(None);
            }
            self.fail(e, format!("'{}' has at most one 'except'", e.name));
            return None;
        };
        if except.local != "except" {
            self.fail(e, format!("'{}' is not allowed in '{}'", except.name, e.name));
            return None;
        }
        let own = self.inherit(except, inherited, &[]);
        let names = self.elements(except);
        if names.is_empty() {
            self.fail(except, "'except' needs at least one name");
            return None;
        }
        let all: Vec<NameClass> = names.iter().filter_map(|c| self.name_class(c, &own, within)).collect();
        Some(flat_choice(all).map(Box::new))
    }
}

/// A choice of name classes (one that is itself a choice is taken apart); none when there is none.
pub(crate) fn flat_choice(mut all: Vec<NameClass>) -> Option<NameClass> {
    if all.iter().any(|n| matches!(n, NameClass::Choice(_))) {
        all = all
            .into_iter()
            .flat_map(|n| match n {
                NameClass::Choice(inner) => inner,
                other => vec![other],
            })
            .collect();
    }
    match all.len() {
        0 => None,
        1 => all.pop(),
        _ => Some(NameClass::Choice(all)),
    }
}
