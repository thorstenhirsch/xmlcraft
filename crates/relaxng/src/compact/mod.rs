//! The compact syntax (the OASIS specification of 2002), read into the same patterns as the XML syntax. Annotations are checked for
//! their form and left out, as simplification removes foreign elements and attributes.

mod lexer;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use xmlcraft_syntax::{XML_NAMESPACE, XMLNS_NAMESPACE};

use crate::ast::{Combine, Item, Loc, Pat, PatKind};
use crate::datatype::{Context, datatype};
use crate::load::Reading;
use crate::name::NameClass;
use crate::xml::{flat_choice, is_library_uri};
use crate::{NAMESPACE, XSD_DATATYPES};

use lexer::{Spanned, Token, lex};

/// Annotations nest no deeper than this.
const MAX_ANNOTATION_DEPTH: usize = 64;

const KEYWORDS: &[&str] = &[
    "attribute",
    "default",
    "datatypes",
    "div",
    "element",
    "empty",
    "external",
    "grammar",
    "include",
    "inherit",
    "list",
    "mixed",
    "namespace",
    "notAllowed",
    "parent",
    "start",
    "string",
    "text",
    "token",
];

/// What a namespace prefix stands for.
#[derive(Clone, PartialEq, Eq)]
enum Uri {
    Inherit,
    Is(String),
}

/// One operand of `|`, `,` or `&`.
struct Particle {
    pattern: Pat,
    /// Annotations follow it, so it is more than one element of the XML syntax.
    followed: bool,
    /// A `data` with an `except`, which cannot be combined without parentheses.
    except: bool,
}

struct Parser<'r, 'l> {
    reading: &'r mut Reading<'l>,
    doc: u32,
    tokens: Vec<Spanned>,
    at: usize,
    base: String,
    /// The namespace that `inherit` stands for.
    inherited: String,
    namespaces: HashMap<String, Uri>,
    default: Uri,
    datatypes: HashMap<String, String>,
    /// What has been declared, so that it is declared once.
    declared: HashSet<String>,
}

pub(crate) fn read(reading: &mut Reading<'_>, doc: u32, text: &str, location: &str, inherited_ns: &str) -> Option<Pat> {
    let tokens = match lex(text) {
        Ok(tokens) => tokens,
        Err((span, message)) => {
            reading.error(Loc::new(doc, span), message);
            return None;
        }
    };
    let mut parser = Parser {
        reading,
        doc,
        tokens,
        at: 0,
        base: location.to_owned(),
        inherited: inherited_ns.to_owned(),
        namespaces: HashMap::from([("xml".to_owned(), Uri::Is(XML_NAMESPACE.to_owned()))]),
        default: Uri::Inherit,
        datatypes: HashMap::from([("xsd".to_owned(), XSD_DATATYPES.to_owned())]),
        declared: HashSet::new(),
    };
    parser.top()
}

fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

impl Parser<'_, '_> {
    fn peek(&self) -> &Token {
        self.peek_at(0)
    }

    fn peek_at(&self, ahead: usize) -> &Token {
        self.tokens.get(self.at.saturating_add(ahead)).map_or(&Token::End, |t| &t.token)
    }

    fn span(&self) -> Range<usize> {
        self.tokens.get(self.at).or_else(|| self.tokens.last()).map_or(0..0, |t| t.span.clone())
    }

    fn loc(&self) -> Loc {
        Loc::new(self.doc, self.span())
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if self.at + 1 < self.tokens.len() {
            self.at += 1;
        }
        token
    }

    fn is_punct(&self, punct: &str) -> bool {
        matches!(self.peek(), Token::Punct(p) if *p == punct)
    }

    fn is_name(&self, name: &str) -> bool {
        matches!(self.peek(), Token::Name(n) if n == name)
    }

    fn fail<T>(&mut self, message: impl Into<String>) -> Option<T> {
        let at = self.loc();
        self.reading.error(at, message);
        None
    }

    fn expect(&mut self, punct: &str) -> Option<()> {
        if self.is_punct(punct) {
            self.advance();
            Some(())
        } else {
            let found = self.peek().shown();
            self.fail(format!("expected '{punct}', not {found}"))
        }
    }

    /// An identifier or a keyword: the name of a prefix, a parameter, an element or an attribute.
    fn name_or_keyword(&mut self, what: &str) -> Option<String> {
        match self.peek() {
            Token::Name(n) | Token::Quoted(n) => {
                let n = n.clone();
                self.advance();
                Some(n)
            }
            other => {
                let found = other.shown();
                self.fail(format!("expected {what}, not {found}"))
            }
        }
    }

    /// An identifier that is not a keyword (or a quoted one).
    fn identifier(&mut self, what: &str) -> Option<String> {
        if let Token::Name(n) = self.peek()
            && is_keyword(n)
        {
            let n = n.clone();
            return self.fail(format!("'{n}' is a keyword: write '\\{n}' to use it as {what}"));
        }
        self.name_or_keyword(what)
    }

    fn literal(&mut self) -> Option<String> {
        let mut out = String::new();
        loop {
            match self.peek() {
                Token::Literal(s) => out.push_str(s),
                other => {
                    let found = other.shown();
                    return self.fail(format!("expected a quoted string, not {found}"));
                }
            }
            self.advance();
            if !self.is_punct("~") {
                return Some(out);
            }
            self.advance();
        }
    }

    fn prefix_uri(&mut self, prefix: &str) -> Option<Uri> {
        match self.namespaces.get(prefix) {
            Some(uri) => Some(uri.clone()),
            None => self.fail(format!("the namespace prefix '{prefix}' is not declared")),
        }
    }

    fn resolved(&self, uri: &Uri) -> String {
        match uri {
            Uri::Inherit => self.inherited.clone(),
            Uri::Is(uri) => uri.clone(),
        }
    }

    fn declare_once(&mut self, what: String) -> Option<()> {
        if self.declared.insert(what.clone()) { Some(()) } else { self.fail(format!("{what} is declared twice")) }
    }

    fn namespace_value(&mut self) -> Option<Uri> {
        if self.is_name("inherit") {
            self.advance();
            return Some(Uri::Inherit);
        }
        self.literal().map(Uri::Is)
    }

    /// A namespace for `prefix` (with the constraints of the specification).
    fn bind(&mut self, prefix: &str, uri: Uri) -> Option<()> {
        if prefix == "xmlns" {
            return self.fail("the prefix 'xmlns' cannot be declared");
        }
        let is_xml = matches!(&uri, Uri::Is(u) if u == XML_NAMESPACE);
        if prefix == "xml" && !is_xml {
            return self.fail(format!("the prefix 'xml' can only stand for '{XML_NAMESPACE}'"));
        }
        if prefix != "xml" && is_xml {
            return self.fail(format!("only the prefix 'xml' can stand for '{XML_NAMESPACE}'"));
        }
        self.declare_once(format!("the namespace prefix '{prefix}'"))?;
        self.namespaces.insert(prefix.to_owned(), uri);
        Some(())
    }

    fn declarations(&mut self) -> Option<()> {
        loop {
            if self.is_name("namespace") {
                self.advance();
                let prefix = self.name_or_keyword("a prefix")?;
                self.expect("=")?;
                let uri = self.namespace_value()?;
                self.bind(&prefix, uri)?;
            } else if self.is_name("default") {
                self.advance();
                if !self.is_name("namespace") {
                    return self.fail("expected 'namespace' after 'default'");
                }
                self.advance();
                let prefix = if self.is_punct("=") { None } else { Some(self.name_or_keyword("a prefix")?) };
                self.expect("=")?;
                let uri = self.namespace_value()?;
                if matches!(&uri, Uri::Is(u) if u == XML_NAMESPACE) {
                    return self.fail("the XML namespace cannot be the default namespace");
                }
                self.declare_once("the default namespace".to_owned())?;
                if let Some(prefix) = prefix {
                    self.bind(&prefix, uri.clone())?;
                }
                self.default = uri;
            } else if self.is_name("datatypes") {
                self.advance();
                let prefix = self.name_or_keyword("a prefix")?;
                self.expect("=")?;
                let uri = self.literal()?;
                if prefix == "xsd" && uri != XSD_DATATYPES {
                    return self.fail(format!("the prefix 'xsd' can only stand for '{XSD_DATATYPES}'"));
                }
                if !is_library_uri(&uri) {
                    return self.fail(format!("'{uri}' is not an absolute URI without a fragment, so it names no datatype library"));
                }
                self.declare_once(format!("the datatypes prefix '{prefix}'"))?;
                self.datatypes.insert(prefix, uri);
            } else {
                return Some(());
            }
        }
    }

    fn top(&mut self) -> Option<Pat> {
        self.declarations()?;
        let at = self.loc();
        if self.starts_grammar()? {
            let items = self.grammar_content(false)?;
            if *self.peek() != Token::End {
                let found = self.peek().shown();
                return self.fail(format!("expected a definition, not {found}"));
            }
            return Some(Pat { kind: PatKind::Grammar(items), loc: at });
        }
        let (pattern, followed) = self.pattern()?;
        if followed {
            return self.fail("the pattern of a whole schema cannot be followed by an annotation");
        }
        if *self.peek() != Token::End {
            let found = self.peek().shown();
            return self.fail(format!("expected the end of the schema, not {found}"));
        }
        Some(pattern)
    }

    /// Whether what follows the declarations is grammar content rather than a pattern.
    fn starts_grammar(&mut self) -> Option<bool> {
        let save = self.at;
        self.annotations()?;
        let out = match self.peek() {
            Token::End => true,
            Token::Name(n) if matches!(n.as_str(), "start" | "include" | "div") => true,
            Token::Name(n) if is_keyword(n) => false,
            Token::Name(_) | Token::Quoted(_) => matches!(self.peek_at(1), Token::Punct("=" | "|=" | "&=" | "[")),
            Token::CName(..) => matches!(self.peek_at(1), Token::Punct("[")),
            _ => false,
        };
        self.at = save;
        Some(out)
    }

    /// `## …` comments and `[ … ]` before something; whether there were any.
    fn annotations(&mut self) -> Option<bool> {
        let mut any = false;
        while *self.peek() == Token::Documentation {
            self.advance();
            any = true;
        }
        if !self.is_punct("[") {
            return Some(any);
        }
        self.advance();
        let mut attributes: HashSet<(String, String)> = HashSet::new();
        // Attributes first, then elements.
        while matches!(self.peek(), Token::CName(..) | Token::Name(_) | Token::Quoted(_)) && matches!(self.peek_at(1), Token::Punct("=")) {
            let Token::CName(prefix, local) = self.peek().clone() else {
                return self.fail("an annotation attribute outside 'name [...]' needs a namespace prefix");
            };
            let uri = self.annotation_uri(&prefix)?;
            if uri.is_empty() {
                return self.fail("an annotation attribute needs a namespace");
            }
            if uri == NAMESPACE {
                return self.fail("an annotation attribute cannot be in the RELAX NG namespace");
            }
            if uri.trim_end_matches('/') == XMLNS_NAMESPACE.trim_end_matches('/') {
                return self.fail("an annotation attribute cannot be a namespace declaration");
            }
            if !attributes.insert((uri, local)) {
                return self.fail("the annotation has an attribute twice");
            }
            self.advance();
            self.advance();
            self.literal()?;
        }
        while !self.is_punct("]") {
            self.annotation_element(true, 0)?;
        }
        self.advance();
        Some(true)
    }

    fn annotation_uri(&mut self, prefix: &str) -> Option<String> {
        match self.prefix_uri(prefix)? {
            Uri::Is(uri) => Some(uri),
            Uri::Inherit => self.fail(format!("an annotation cannot use '{prefix}', whose namespace is inherited")),
        }
    }

    /// `name [ … ]`: at the outer level, not an element of RELAX NG.
    fn annotation_element(&mut self, outer: bool, depth: usize) -> Option<()> {
        if depth > MAX_ANNOTATION_DEPTH {
            return self.fail("annotations are nested too deeply");
        }
        match self.peek().clone() {
            Token::CName(prefix, _) => {
                let uri = self.annotation_uri(&prefix)?;
                if outer && uri == NAMESPACE {
                    return self.fail("an annotation element cannot be in the RELAX NG namespace");
                }
            }
            Token::Name(_) | Token::Quoted(_) => {}
            other => {
                let found = other.shown();
                return self.fail(format!("expected an annotation element, not {found}"));
            }
        }
        self.advance();
        self.expect("[")?;
        let mut attributes: HashSet<(String, String)> = HashSet::new();
        while matches!(self.peek(), Token::CName(..) | Token::Name(_) | Token::Quoted(_)) && matches!(self.peek_at(1), Token::Punct("=")) {
            let key = match self.peek().clone() {
                Token::CName(prefix, local) => {
                    let uri = self.annotation_uri(&prefix)?;
                    if uri.trim_end_matches('/') == XMLNS_NAMESPACE.trim_end_matches('/') {
                        return self.fail("an annotation attribute cannot be a namespace declaration");
                    }
                    (uri, local)
                }
                Token::Name(n) | Token::Quoted(n) if n != "xmlns" => (String::new(), n),
                _ => return self.fail("an annotation attribute cannot be a namespace declaration"),
            };
            if !attributes.insert(key) {
                return self.fail("the annotation has an attribute twice");
            }
            self.advance();
            self.advance();
            self.literal()?;
        }
        while !self.is_punct("]") {
            if matches!(self.peek(), Token::Literal(_)) {
                self.literal()?;
            } else {
                self.annotation_element(false, depth + 1)?;
            }
        }
        self.advance();
        Some(())
    }

    /// `>> name [ … ]`; whether there were any.
    fn following(&mut self) -> Option<bool> {
        let mut any = false;
        while self.is_punct(">>") {
            self.advance();
            self.annotation_element(true, 0)?;
            any = true;
        }
        Some(any)
    }

    fn grammar_content(&mut self, in_include: bool) -> Option<Vec<Item>> {
        let mut items = Vec::new();
        loop {
            if *self.peek() == Token::End || self.is_punct("}") {
                return Some(items);
            }
            // An annotation element between definitions.
            let element_name = match self.peek() {
                Token::Name(n) => !is_keyword(n),
                Token::Quoted(_) | Token::CName(..) => true,
                _ => false,
            };
            if element_name && matches!(self.peek_at(1), Token::Punct("[")) {
                self.annotation_element(true, 0)?;
                continue;
            }
            self.annotations()?;
            let at = self.loc();
            if !self.reading.count(at) {
                return None;
            }
            if self.is_name("start") {
                self.advance();
                let combine = self.assignment()?;
                let (pattern, _) = self.pattern()?;
                items.push(Item::Start { combine, pattern, loc: at });
            } else if self.is_name("include") && !in_include {
                self.advance();
                items.push(self.include(at)?);
            } else if self.is_name("div") {
                self.advance();
                self.expect("{")?;
                if !self.reading.enter(at) {
                    return None;
                }
                let inner = self.grammar_content(in_include);
                self.reading.leave();
                items.push(Item::Div(inner?));
                self.expect("}")?;
            } else {
                let name = self.identifier("the name of a definition")?;
                let combine = self.assignment()?;
                let (pattern, _) = self.pattern()?;
                items.push(Item::Define { name, combine, patterns: vec![pattern], loc: at });
            }
        }
    }

    fn assignment(&mut self) -> Option<Option<Combine>> {
        let combine = match self.peek() {
            Token::Punct("=") => None,
            Token::Punct("|=") => Some(Combine::Choice),
            Token::Punct("&=") => Some(Combine::Interleave),
            other => {
                let found = other.shown();
                return self.fail(format!("expected '=', '|=' or '&=', not {found}"));
            }
        };
        self.advance();
        Some(combine)
    }

    /// The namespace that what an `include` or `external` names inherits.
    fn inherit_option(&mut self) -> Option<String> {
        if !self.is_name("inherit") {
            let default = self.default.clone();
            return Some(self.resolved(&default));
        }
        self.advance();
        self.expect("=")?;
        let prefix = self.name_or_keyword("a prefix")?;
        let uri = self.prefix_uri(&prefix)?;
        Some(self.resolved(&uri))
    }

    fn include(&mut self, at: Loc) -> Option<Item> {
        let href = self.literal()?;
        let ns = self.inherit_option()?;
        let mut overrides = Vec::new();
        if self.is_punct("{") {
            self.advance();
            overrides = self.grammar_content(true)?;
            self.expect("}")?;
        }
        let base = self.base.clone();
        self.reading.include(&href, &base, &ns, overrides, at)
    }

    /// A pattern, and whether annotations follow it (when it is one particle).
    fn pattern(&mut self) -> Option<(Pat, bool)> {
        let at = self.loc();
        if !self.reading.count(at) || !self.reading.enter(at) {
            return None;
        }
        let out = self.pattern_at(at);
        self.reading.leave();
        out
    }

    fn pattern_at(&mut self, at: Loc) -> Option<(Pat, bool)> {
        let first = self.particle()?;
        let operator = match self.peek() {
            Token::Punct(p @ ("|" | "," | "&")) => *p,
            _ => return Some((first.pattern, first.followed)),
        };
        if first.except {
            return self.fail("a data with '-' has to be in parentheses to be combined");
        }
        let mut all = vec![first.pattern];
        while self.is_punct(operator) {
            self.advance();
            let next = self.particle()?;
            if next.except {
                return self.fail("a data with '-' has to be in parentheses to be combined");
            }
            all.push(next.pattern);
        }
        if let Token::Punct("|" | "," | "&") = self.peek() {
            return self.fail("'|', ',' and '&' cannot be mixed without parentheses");
        }
        let kind = match operator {
            "|" => PatKind::Choice(all),
            "," => PatKind::Group(all),
            _ => PatKind::Interleave(all),
        };
        Some((Pat { kind, loc: at }, false))
    }

    /// A primary pattern or one in parentheses, with its annotations and repetition.
    fn particle(&mut self) -> Option<Particle> {
        let annotated = self.annotations()?;
        let at = self.loc();
        let (pattern, inner_followed) = if self.is_punct("(") {
            self.advance();
            let (pattern, followed) = self.pattern()?;
            self.expect(")")?;
            (pattern, followed && !annotated)
        } else {
            let (pattern, data) = self.primary()?;
            if data && self.is_punct("-") {
                self.advance();
                let excluded = self.operand()?;
                let followed = self.following()?;
                if matches!(self.peek(), Token::Punct("*" | "+" | "?" | "-")) {
                    return self.fail("a data with '-' has to be in parentheses to be repeated or excluded from");
                }
                let Pat { kind: PatKind::Data { datatype, .. }, loc } = pattern else { return self.fail("'-' follows a datatype only") };
                let pattern = Pat { kind: PatKind::Data { datatype, except: Some(Box::new(excluded)) }, loc };
                return Some(Particle { pattern, followed, except: true });
            }
            (pattern, false)
        };
        let followed = self.following()? || inner_followed;
        let repeat = match self.peek() {
            Token::Punct(p @ ("*" | "+" | "?")) => *p,
            _ => return Some(Particle { pattern, followed, except: false }),
        };
        self.advance();
        let inner = vec![pattern];
        let kind = match repeat {
            "*" => PatKind::ZeroOrMore(inner),
            "+" => PatKind::OneOrMore(inner),
            _ => PatKind::Optional(inner),
        };
        let followed = self.following()?;
        if matches!(self.peek(), Token::Punct("*" | "+" | "?")) {
            return self.fail("a pattern is repeated once: use parentheses to repeat it again");
        }
        Some(Particle { pattern: Pat { kind, loc: at }, followed, except: false })
    }

    /// The pattern after the `-` of a `data`.
    fn operand(&mut self) -> Option<Pat> {
        self.annotations()?;
        if self.is_punct("(") {
            self.advance();
            let (pattern, _) = self.pattern()?;
            self.expect(")")?;
            return Some(pattern);
        }
        let (pattern, _) = self.primary()?;
        Some(pattern)
    }

    /// A pattern that is no combination; whether it is a `data` without parameters following (so `-` can follow it).
    fn primary(&mut self) -> Option<(Pat, bool)> {
        let at = self.loc();
        let token = self.peek().clone();
        let kind = match token {
            Token::Name(name) => match name.as_str() {
                "element" | "attribute" => {
                    self.advance();
                    let attribute = name == "attribute";
                    let classes = self.name_class(attribute)?;
                    if let Some(why) = classes.problem(attribute) {
                        return self.fail(why);
                    }
                    self.expect("{")?;
                    let (content, _) = self.pattern()?;
                    self.expect("}")?;
                    if attribute {
                        PatKind::Attribute { name: classes, content: Some(Box::new(content)) }
                    } else {
                        PatKind::Element { id: self.reading.element_id(), name: classes, content: vec![content] }
                    }
                }
                "mixed" | "list" => {
                    self.advance();
                    self.expect("{")?;
                    let (content, _) = self.pattern()?;
                    self.expect("}")?;
                    if name == "mixed" { PatKind::Mixed(vec![content]) } else { PatKind::List(vec![content]) }
                }
                "empty" | "notAllowed" | "text" => {
                    self.advance();
                    match name.as_str() {
                        "empty" => PatKind::Empty,
                        "text" => PatKind::Text,
                        _ => PatKind::NotAllowed,
                    }
                }
                "parent" => {
                    self.advance();
                    PatKind::ParentRef(self.identifier("a reference")?)
                }
                "grammar" => {
                    self.advance();
                    self.expect("{")?;
                    let items = self.grammar_content(false)?;
                    self.expect("}")?;
                    PatKind::Grammar(items)
                }
                "external" => {
                    self.advance();
                    let href = self.literal()?;
                    let ns = self.inherit_option()?;
                    let base = self.base.clone();
                    return self.reading.read_referenced(&href, &base, &ns, at).map(|p| (p, false));
                }
                "string" | "token" => {
                    self.advance();
                    return self.data(String::new(), name, at);
                }
                _ if is_keyword(&name) => return self.fail(format!("'{name}' cannot start a pattern")),
                _ => {
                    self.advance();
                    PatKind::Ref(name)
                }
            },
            Token::Quoted(name) => {
                self.advance();
                PatKind::Ref(name)
            }
            Token::CName(prefix, local) => {
                let Some(library) = self.datatypes.get(&prefix).cloned() else {
                    return self.fail(format!("the datatypes prefix '{prefix}' is not declared"));
                };
                self.advance();
                return self.data(library, local, at);
            }
            Token::Literal(_) => {
                let literal = self.literal()?;
                return self.value(String::new(), "token".to_owned(), literal, at);
            }
            other => {
                let found = other.shown();
                return self.fail(format!("expected a pattern, not {found}"));
            }
        };
        Some((Pat { kind, loc: at }, false))
    }

    /// The namespaces that a value of the schema is read with.
    fn context(&self) -> Context {
        let mut prefixes: Vec<(String, String)> = self
            .namespaces
            .iter()
            .filter_map(|(p, u)| match u {
                Uri::Is(u) if !u.is_empty() => Some((p.clone(), u.clone())),
                _ => None,
            })
            .collect();
        prefixes.sort();
        Context { prefixes, default: self.inherited.clone() }
    }

    fn value(&mut self, library: String, name: String, literal: String, at: Loc) -> Option<(Pat, bool)> {
        let context = self.context();
        let found = datatype(&library, &name, &[], &context)
            .and_then(|d| d.literal(&literal, &context).map(|_| d).map_err(|why| format!("'{literal}' is not a value of the type '{name}': {why}")));
        match found {
            Ok(datatype) => Some((Pat { kind: PatKind::Value { datatype: Arc::new(datatype), literal, context }, loc: at }, false)),
            Err(why) => {
                self.reading.error(at, why);
                None
            }
        }
    }

    /// What follows a datatype name: a value, or parameters.
    fn data(&mut self, library: String, name: String, at: Loc) -> Option<(Pat, bool)> {
        if matches!(self.peek(), Token::Literal(_)) {
            let literal = self.literal()?;
            return self.value(library, name, literal, at);
        }
        let mut params = Vec::new();
        if self.is_punct("{") {
            self.advance();
            while !self.is_punct("}") {
                self.annotations()?;
                let param = self.name_or_keyword("the name of a parameter")?;
                self.expect("=")?;
                params.push((param, self.literal()?));
                if params.len() > 64 {
                    return self.fail("a datatype has too many parameters");
                }
            }
            self.advance();
        }
        let context = self.context();
        match datatype(&library, &name, &params, &context) {
            Ok(datatype) => Some((Pat { kind: PatKind::Data { datatype: Arc::new(datatype), except: None }, loc: at }, true)),
            Err(why) => {
                self.reading.error(at, why);
                None
            }
        }
    }

    /// A name class: one operand, or several joined by `|`. (Which names an `except` may hold is checked on the whole class.)
    fn name_class(&mut self, attribute: bool) -> Option<NameClass> {
        let at = self.loc();
        if !self.reading.count(at) || !self.reading.enter(at) {
            return None;
        }
        let out = self.name_class_at(attribute);
        self.reading.leave();
        out
    }

    fn name_class_at(&mut self, attribute: bool) -> Option<NameClass> {
        let (first, except) = self.name_operand(attribute, true)?;
        if !self.is_punct("|") {
            return Some(first);
        }
        if except {
            return self.fail("a name with '-' has to be in parentheses to be combined with '|'");
        }
        let mut all = vec![first];
        while self.is_punct("|") {
            self.advance();
            let (next, except) = self.name_operand(attribute, true)?;
            if except {
                return self.fail("a name with '-' has to be in parentheses to be combined with '|'");
            }
            all.push(next);
        }
        match flat_choice(all) {
            Some(out) => Some(out),
            None => self.fail("expected a name"),
        }
    }

    /// One name, name of a namespace or any name, or a name class in parentheses; whether it has a `-`. With `whole` it may have one,
    /// and annotations may follow it (the operand of a `-` has neither).
    fn name_operand(&mut self, attribute: bool, whole: bool) -> Option<(NameClass, bool)> {
        self.annotations()?;
        if self.is_punct("(") {
            self.advance();
            let inner = self.name_class(attribute)?;
            self.expect(")")?;
            if whole {
                self.following()?;
            }
            return Some((inner, false));
        }
        let token = self.peek().clone();
        let mut has_except = false;
        let class = match token {
            Token::Name(local) | Token::Quoted(local) => {
                self.advance();
                // An unprefixed element name is in the default namespace, an attribute name in none.
                let ns = if attribute {
                    String::new()
                } else {
                    let default = self.default.clone();
                    self.resolved(&default)
                };
                NameClass::Name { ns, local }
            }
            Token::CName(prefix, local) => {
                let uri = self.prefix_uri(&prefix)?;
                self.advance();
                NameClass::Name { ns: self.resolved(&uri), local }
            }
            Token::NsName(prefix) => {
                let uri = self.prefix_uri(&prefix)?;
                self.advance();
                let ns = self.resolved(&uri);
                let except = self.excepted(attribute, whole, &mut has_except)?;
                NameClass::NsName { ns, except }
            }
            Token::Punct("*") => {
                self.advance();
                let except = self.excepted(attribute, whole, &mut has_except)?;
                NameClass::AnyName { except }
            }
            other => {
                let found = other.shown();
                return self.fail(format!("expected a name, not {found}"));
            }
        };
        if whole {
            self.following()?;
        }
        Some((class, has_except))
    }

    /// The `- name` after `*` or a namespace.
    fn excepted(&mut self, attribute: bool, whole: bool, has: &mut bool) -> Option<Option<Box<NameClass>>> {
        if !whole || !self.is_punct("-") {
            return Some(None);
        }
        self.advance();
        *has = true;
        let at = self.loc();
        if !self.reading.enter(at) {
            return None;
        }
        let operand = self.name_operand(attribute, false);
        self.reading.leave();
        Some(Some(Box::new(operand?.0)))
    }
}
