//! Completion, hover and Go to Definition in an XQuery document (`.xq`, `.xquery`, `.xqy`, `.xql`, `.xqm`).
//!
//! The text is read by a small lexer that works on broken text (a query is broken while it is typed): it knows strings, comments,
//! numbers, names, variables and direct element constructors (whose content is not XQuery), and how deep each token is nested.
//! What a module declares (functions with their parameters, variables, namespaces, imported modules, `%private`) is read from its
//! prolog with it. What may be written at the caret comes from the tokens before it: after `$` the variables in scope, after `@` and
//! `/` the attribute and element names of the document the query runs on, after `declare` or `import` what may follow, after an
//! operand the operators and the clauses still open (`return`, `then`, `else` …), elsewhere functions, keywords and prefixes.
//! Functions and variables of an imported module are offered with the importer's prefix, only when they are public.
//!
//! What may be written where comes from the W3C XQuery 3.1 grammar and the built-in functions from Functions and Operators 3.1
//! ([`crate::xquery_functions`]); nothing here runs the query.

use std::ops::Range;

use xmlcraft_resolve::Resolver;
use xmlcraft_xquery::ModuleResolver;

use crate::xquery_functions::{BUILTINS, Builtin, builtin};
use crate::xsd_definition::{Definition, DefinitionKind};

mod path;
pub use path::{PathIndex, complete_xpath, complete_xquery_field};

/// The most items offered.
pub const MAX_ITEMS: usize = 300;
/// Longer texts are not read (nothing is offered).
pub const MAX_TEXT: usize = 8 * 1024 * 1024;
/// The most tokens read of a text.
const MAX_TOKENS: usize = 1_000_000;
/// The deepest nesting of constructors and enclosed expressions followed.
const MAX_NESTING: usize = 1_024;
/// The longest signature or declaration shown.
const MAX_SIGNATURE: usize = 240;
/// The most modules a query's imports are read from, and the most names of a document offered.
const MAX_IMPORTED: usize = 64;
const MAX_NAMES: usize = 2_000;

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XQueryKind {
    Keyword,
    Function,
    Variable,
    Prefix,
    Element,
    Attribute,
    Annotation,
}

impl XQueryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Function => "function",
            Self::Variable => "variable",
            Self::Prefix => "prefix",
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::Annotation => "annotation",
        }
    }
}

/// One thing to offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XQueryItem {
    pub label: String,
    pub kind: XQueryKind,
    /// What is written in place of the replaced range, and where the caret goes in it (bytes from its start).
    pub insert: String,
    pub cursor: usize,
    /// The signature or declaration (empty for a keyword).
    pub detail: String,
    /// What a built-in function does, or where a declaration is.
    pub info: String,
}

/// What is offered at a place and what it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XQueryCompletion {
    pub replace: Range<usize>,
    pub items: Vec<XQueryItem>,
}

/// What the pointer rests on: the range of the name and what is said of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XQueryHover {
    pub range: Range<usize>,
    /// The signature or the declaration.
    pub title: String,
    /// What it does or where it is declared.
    pub text: String,
}

/// A module a query imports: the prefix the query binds, the namespace, where it was read and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub prefix: String,
    pub namespace: String,
    pub location: String,
    pub text: String,
}

/// The element and attribute names of the document a query runs on, as written there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentNames {
    pub elements: Vec<String>,
    pub attributes: Vec<String>,
}

/// The element and attribute names of a document, each once, in the order they first occur.
pub fn document_names(text: &str) -> DocumentNames {
    let tree = xmlcraft_xsd::dom::build(&xmlcraft_syntax::parse(text).syntax());
    let mut names = DocumentNames::default();
    for el in &tree.elements {
        if names.elements.len() < MAX_NAMES && !names.elements.contains(&el.qname) {
            names.elements.push(el.qname.clone());
        }
        for attr in &el.attrs {
            let declaration = attr.qname == "xmlns" || attr.qname.starts_with("xmlns:");
            if !declaration && names.attributes.len() < MAX_NAMES && !names.attributes.contains(&attr.qname) {
                names.attributes.push(attr.qname.clone());
            }
        }
    }
    names
}

// ---------------------------------------------------------------------------------------------------------------------------------
// The lexer

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum K {
    Name,
    /// `$name`, with the `$`.
    Var,
    Str,
    Num,
    Punct(u8),
    /// A comment, or a part of a direct constructor that is not XQuery (its names, its text).
    Opaque,
}

#[derive(Clone, Copy, Debug)]
struct Tok {
    k: K,
    start: usize,
    end: usize,
    /// How many brackets are open around it (a bracket itself counts the ones outside it).
    depth: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Expr,
    /// In the start tag of a direct element constructor.
    Tag,
    /// In the value of an attribute of a start tag, quoted with this byte.
    Attr(u8),
    /// In the content of a direct element constructor.
    Content,
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '\u{B7}')
}

/// The end of the NCName at `i` (`i` itself when there is none).
fn ncname_end(text: &str, i: usize) -> usize {
    let Some(rest) = text.get(i..) else { return i };
    let mut chars = rest.char_indices();
    match chars.next() {
        Some((_, c)) if is_name_start(c) => {}
        _ => return i,
    }
    let len = rest.char_indices().find(|(_, c)| !is_name_char(*c)).map_or(rest.len(), |(n, _)| n);
    i.saturating_add(len)
}

/// The end of the QName (or `Q{uri}local`) at `i`.
fn qname_end(text: &str, i: usize) -> usize {
    if text.get(i..).is_some_and(|r| r.starts_with("Q{")) {
        let close = text.get(i..).and_then(|r| r.find('}')).map_or(text.len(), |n| i.saturating_add(n).saturating_add(1));
        return ncname_end(text, close).max(close);
    }
    let end = ncname_end(text, i);
    if end > i && text.get(end..).is_some_and(|r| r.starts_with(':')) {
        let local = ncname_end(text, end + 1);
        if local > end + 1 {
            return local;
        }
    }
    end
}

fn starts_name(text: &str, i: usize) -> bool {
    text.get(i..).and_then(|r| r.chars().next()).is_some_and(is_name_start)
}

/// Whether a `<` after `prev` starts a direct constructor (where an operand may stand) rather than comparing.
fn constructor_may_start(text: &str, prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some(t) => match t.k {
            K::Punct(c) => b"({[,;=:".contains(&c),
            K::Name => matches!(word(text, t), "return" | "then" | "else" | "satisfies" | "in" | "default" | "external"),
            _ => false,
        },
    }
}

fn word<'a>(text: &'a str, t: &Tok) -> &'a str {
    text.get(t.start..t.end).unwrap_or("")
}

/// The end of the first `close` at or after `from` (the end of the text when there is none).
fn skip_to(text: &str, from: usize, close: &str) -> usize {
    text.get(from..).and_then(|r| r.find(close)).map_or(text.len(), |n| from.saturating_add(n).saturating_add(close.len()))
}

/// The end of the comment that starts at `i` (`(:`), comments nested in it included.
fn comment_end(b: &[u8], i: usize) -> usize {
    let mut level = 0usize;
    let mut j = i;
    while j < b.len() {
        match (b.get(j), b.get(j + 1)) {
            (Some(b'('), Some(b':')) => {
                level += 1;
                j += 2;
            }
            (Some(b':'), Some(b')')) => {
                level = level.saturating_sub(1);
                j += 2;
                if level == 0 {
                    return j;
                }
            }
            _ => j += 1,
        }
    }
    b.len()
}

/// The tokens of a query.
fn lex(text: &str) -> Vec<Tok> {
    let b = text.as_bytes();
    let mut toks: Vec<Tok> = Vec::new();
    let mut modes = vec![Mode::Expr];
    let mut depth: u32 = 0;
    let mut i = 0usize;
    let push = |toks: &mut Vec<Tok>, k: K, start: usize, end: usize, depth: u32| {
        if end > start {
            toks.push(Tok { k, start, end, depth });
        }
    };
    while i < b.len() && toks.len() < MAX_TOKENS && modes.len() < MAX_NESTING {
        let Some(&c) = b.get(i) else { break };
        match modes.last().copied().unwrap_or(Mode::Expr) {
            Mode::Expr => {
                if c.is_ascii_whitespace() {
                    i += 1;
                } else if c == b'(' && b.get(i + 1) == Some(&b':') {
                    let end = comment_end(b, i);
                    push(&mut toks, K::Opaque, i, end, depth);
                    i = end;
                } else if c == b'"' || c == b'\'' {
                    let mut j = i + 1;
                    loop {
                        match b.get(j) {
                            None => break,
                            Some(&q) if q == c => {
                                if b.get(j + 1) == Some(&c) {
                                    j += 2;
                                } else {
                                    j += 1;
                                    break;
                                }
                            }
                            Some(_) => j += 1,
                        }
                    }
                    let end = j.min(b.len());
                    push(&mut toks, K::Str, i, end, depth);
                    i = end;
                } else if c == b'$' {
                    let end = qname_end(text, i + 1);
                    push(&mut toks, if end > i + 1 { K::Var } else { K::Punct(b'$') }, i, end.max(i + 1), depth);
                    i = end.max(i + 1);
                } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
                    let mut j = i + 1;
                    while b.get(j).is_some_and(|d| d.is_ascii_alphanumeric() || *d == b'.') {
                        j += 1;
                    }
                    push(&mut toks, K::Num, i, j, depth);
                    i = j;
                } else if starts_name(text, i) {
                    let end = qname_end(text, i).max(i + 1);
                    push(&mut toks, K::Name, i, end, depth);
                    i = end;
                } else if c == b'<' && constructor_may_start(text, toks.last()) && starts_name(text, i + 1) {
                    let end = qname_end(text, i + 1);
                    push(&mut toks, K::Opaque, i, end, depth);
                    modes.push(Mode::Tag);
                    i = end;
                } else if c == b'<' && constructor_may_start(text, toks.last()) && text.get(i..).is_some_and(|r| r.starts_with("<!--")) {
                    let end = skip_to(text, i + 4, "-->");
                    push(&mut toks, K::Opaque, i, end, depth);
                    i = end;
                } else if c == b'<' && constructor_may_start(text, toks.last()) && text.get(i..).is_some_and(|r| r.starts_with("<?")) {
                    let end = skip_to(text, i + 2, "?>");
                    push(&mut toks, K::Opaque, i, end, depth);
                    i = end;
                } else if c == b'{' || c == b'(' || c == b'[' {
                    push(&mut toks, K::Punct(c), i, i + 1, depth);
                    depth = depth.saturating_add(1);
                    if c == b'{' {
                        modes.push(Mode::Expr);
                    }
                    i += 1;
                } else if c == b'}' || c == b')' || c == b']' {
                    depth = depth.saturating_sub(1);
                    push(&mut toks, K::Punct(c), i, i + 1, depth);
                    if c == b'}' && modes.len() > 1 {
                        modes.pop();
                    }
                    i += 1;
                } else if c.is_ascii() {
                    push(&mut toks, K::Punct(c), i, i + 1, depth);
                    i += 1;
                } else {
                    // (A character that is neither a name nor punctuation: skipped whole.)
                    i += text.get(i..).and_then(|r| r.chars().next()).map_or(1, char::len_utf8);
                }
            }
            Mode::Tag => {
                if c == b'/' && b.get(i + 1) == Some(&b'>') {
                    push(&mut toks, K::Opaque, i, i + 2, depth);
                    modes.pop();
                    i += 2;
                } else if c == b'>' {
                    push(&mut toks, K::Opaque, i, i + 1, depth);
                    if let Some(top) = modes.last_mut() {
                        *top = Mode::Content;
                    }
                    i += 1;
                } else if c == b'"' || c == b'\'' {
                    modes.push(Mode::Attr(c));
                    i += 1;
                } else if starts_name(text, i) {
                    let end = qname_end(text, i).max(i + 1);
                    push(&mut toks, K::Opaque, i, end, depth);
                    i = end;
                } else {
                    i += text.get(i..).and_then(|r| r.chars().next()).map_or(1, char::len_utf8);
                }
            }
            Mode::Attr(q) => {
                let mut j = i;
                loop {
                    match b.get(j) {
                        None => {
                            push(&mut toks, K::Opaque, i, b.len(), depth);
                            break;
                        }
                        Some(&x) if x == q => {
                            if b.get(j + 1) == Some(&q) {
                                j += 2;
                            } else {
                                push(&mut toks, K::Opaque, i, j + 1, depth);
                                modes.pop();
                                j += 1;
                                break;
                            }
                        }
                        Some(b'{') if b.get(j + 1) == Some(&b'{') => j += 2,
                        Some(b'{') => {
                            push(&mut toks, K::Opaque, i, j, depth);
                            push(&mut toks, K::Punct(b'{'), j, j + 1, depth);
                            depth = depth.saturating_add(1);
                            modes.push(Mode::Expr);
                            j += 1;
                            break;
                        }
                        Some(_) => j += 1,
                    }
                }
                i = j.max(i + 1);
            }
            Mode::Content => {
                let mut j = i;
                loop {
                    match b.get(j) {
                        None => {
                            push(&mut toks, K::Opaque, i, b.len(), depth);
                            break;
                        }
                        Some(b'{') if b.get(j + 1) == Some(&b'{') => j += 2,
                        Some(b'}') if b.get(j + 1) == Some(&b'}') => j += 2,
                        Some(b'{') => {
                            push(&mut toks, K::Opaque, i, j, depth);
                            push(&mut toks, K::Punct(b'{'), j, j + 1, depth);
                            depth = depth.saturating_add(1);
                            modes.push(Mode::Expr);
                            j += 1;
                            break;
                        }
                        Some(b'<') => {
                            let rest = text.get(j..).unwrap_or("");
                            let end = if rest.starts_with("</") {
                                let end = skip_to(text, j + 2, ">");
                                modes.pop();
                                end
                            } else if rest.starts_with("<!--") {
                                skip_to(text, j + 4, "-->")
                            } else if rest.starts_with("<![CDATA[") {
                                skip_to(text, j + 9, "]]>")
                            } else if rest.starts_with("<?") {
                                skip_to(text, j + 2, "?>")
                            } else if starts_name(text, j + 1) {
                                modes.push(Mode::Tag);
                                qname_end(text, j + 1)
                            } else {
                                j + 1
                            };
                            push(&mut toks, K::Opaque, i, end, depth);
                            j = end;
                            break;
                        }
                        Some(_) => j += 1,
                    }
                }
                i = j.max(i + 1);
            }
        }
    }
    toks
}

// ---------------------------------------------------------------------------------------------------------------------------------
// What a module declares

#[derive(Clone, Debug)]
struct FnDecl {
    name: String,
    name_range: Range<usize>,
    params: Vec<(String, Range<usize>)>,
    private: bool,
    /// `name($a as T, …) as T`, whitespace made single spaces.
    signature: String,
    /// The braces of its body.
    body: Option<Range<usize>>,
}

#[derive(Clone, Debug)]
struct VarDecl {
    /// Without the `$`.
    name: String,
    name_range: Range<usize>,
    private: bool,
    declaration: String,
}

#[derive(Clone, Debug)]
struct Import {
    prefix: String,
    namespace: String,
    at: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Prolog {
    /// `module namespace p = "uri"`.
    library: Option<(String, String)>,
    namespaces: Vec<(String, String, Range<usize>)>,
    imports: Vec<Import>,
    functions: Vec<FnDecl>,
    variables: Vec<VarDecl>,
    /// Where the query body starts (the end of the text when there is none yet).
    body_start: usize,
}

fn collapse(text: &str) -> String {
    let mut out = String::new();
    for part in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
        if out.len() > MAX_SIGNATURE {
            let mut cut = MAX_SIGNATURE;
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push('…');
            break;
        }
    }
    out
}

/// The value of a string literal token.
fn literal(text: &str, t: &Tok) -> String {
    let raw = word(text, t);
    let Some(q) = raw.chars().next() else { return String::new() };
    let inner = raw.strip_prefix(q).unwrap_or(raw);
    let inner = inner.strip_suffix(q).unwrap_or(inner);
    inner.replace(&format!("{q}{q}"), &q.to_string())
}

fn is_name(text: &str, t: Option<&Tok>, name: &str) -> bool {
    t.is_some_and(|t| t.k == K::Name && word(text, t) == name)
}

fn is_punct(t: Option<&Tok>, c: u8) -> bool {
    t.is_some_and(|t| t.k == K::Punct(c))
}

/// The index of the bracket that closes the one at `open` (the last token when it is not closed).
fn closing(toks: &[Tok], open: usize) -> usize {
    let Some(o) = toks.get(open) else { return open };
    let want = match o.k {
        K::Punct(b'(') => b')',
        K::Punct(b'[') => b']',
        _ => b'}',
    };
    toks.iter().enumerate().skip(open + 1).find(|(_, t)| t.depth == o.depth && t.k == K::Punct(want)).map_or(toks.len().saturating_sub(1), |(i, _)| i)
}

fn prolog(text: &str, toks: &[Tok]) -> Prolog {
    let mut p = Prolog { body_start: text.len(), ..Prolog::default() };
    let mut i = 0usize;
    while let Some(first) = toks.get(i) {
        let end = toks.iter().enumerate().skip(i).find(|(_, t)| t.depth == 0 && t.k == K::Punct(b';')).map_or(toks.len(), |(j, _)| j);
        let stmt = toks.get(i..end).unwrap_or(&[]);
        let at = |n: usize| stmt.get(n);
        let stmt_text = |from: usize| {
            let start = stmt.get(from).map_or(first.start, |t| t.start);
            let stop = stmt.last().map_or(start, |t| t.end);
            collapse(text.get(start..stop).unwrap_or(""))
        };
        if first.k == K::Opaque {
            i += 1;
            continue;
        }
        match (first.k, word(text, first)) {
            (K::Name, "xquery") => {}
            (K::Name, "module") if is_name(text, at(1), "namespace") => {
                if let (Some(prefix), Some(uri)) = (at(2), at(4)) {
                    p.library = Some((word(text, prefix).to_owned(), literal(text, uri)));
                }
            }
            (K::Name, "import") => {
                let mut n = 2;
                let mut prefix = String::new();
                if is_name(text, at(2), "namespace") {
                    prefix = at(3).map(|t| word(text, t).to_owned()).unwrap_or_default();
                    n = 5;
                } else if is_name(text, at(2), "default") {
                    n = 5;
                }
                let namespace = at(n).filter(|t| t.k == K::Str).map(|t| literal(text, t)).unwrap_or_default();
                let at_hints: Vec<String> = stmt.iter().skip(n + 1).filter(|t| t.k == K::Str).map(|t| literal(text, t)).collect();
                if is_name(text, at(1), "module") {
                    p.imports.push(Import { prefix: prefix.clone(), namespace: namespace.clone(), at: at_hints });
                }
                if !prefix.is_empty() {
                    p.namespaces.push((prefix, namespace, first.start..stmt.last().map_or(first.end, |t| t.end)));
                }
            }
            (K::Name, "declare") => {
                let mut n = 1;
                let mut private = false;
                loop {
                    if is_punct(at(n), b'%') {
                        if at(n + 1).is_some_and(|t| matches!(word(text, t), "private" | "fn:private" | "Q{http://www.w3.org/2012/xquery}private")) {
                            private = true;
                        }
                        n += 2;
                        if is_punct(at(n), b'(') {
                            let close = closing(stmt, n);
                            n = close + 1;
                        }
                    } else if is_name(text, at(n), "updating") {
                        n += 1;
                    } else {
                        break;
                    }
                }
                match at(n).map(|t| word(text, t)) {
                    Some("function") => {
                        if let Some(name) = at(n + 1).filter(|t| t.k == K::Name) {
                            let open = n + 2;
                            let close = if is_punct(at(open), b'(') { closing(stmt, open) } else { open };
                            let params = stmt
                                .get(open..close)
                                .unwrap_or(&[])
                                .iter()
                                .filter(|t| t.k == K::Var && t.depth == first.depth + 1)
                                .map(|t| (word(text, t).trim_start_matches('$').to_owned(), t.start..t.end))
                                .collect();
                            let brace =
                                stmt.iter().enumerate().skip(close).find(|(_, t)| t.depth == first.depth && t.k == K::Punct(b'{')).map(|(j, _)| j);
                            let sig_end = brace
                                .and_then(|j| stmt.get(j.saturating_sub(1)))
                                .or_else(|| stmt.iter().skip(close).find(|t| t.k == K::Name && word(text, t) == "external"))
                                .or_else(|| stmt.last())
                                .map_or(name.end, |t| if word(text, t) == "external" { t.start } else { t.end });
                            let body = brace.map(|j| {
                                let b0 = stmt.get(j).map_or(name.end, |t| t.start);
                                let b1 = stmt.get(closing(stmt, j)).map_or(text.len(), |t| t.end);
                                b0..b1.max(b0)
                            });
                            let signature = collapse(text.get(name.start..sig_end.max(name.start)).unwrap_or(""));
                            p.functions.push(FnDecl {
                                name: word(text, name).to_owned(),
                                name_range: name.start..name.end,
                                params,
                                private,
                                signature,
                                body,
                            });
                        }
                    }
                    Some("variable") => {
                        if let Some(var) = at(n + 1).filter(|t| t.k == K::Var) {
                            p.variables.push(VarDecl {
                                name: word(text, var).trim_start_matches('$').to_owned(),
                                name_range: var.start..var.end,
                                private,
                                declaration: stmt_text(0),
                            });
                        }
                    }
                    Some("namespace") => {
                        if let (Some(prefix), Some(uri)) = (at(n + 1), at(n + 3).filter(|t| t.k == K::Str)) {
                            p.namespaces.push((
                                word(text, prefix).to_owned(),
                                literal(text, uri),
                                first.start..stmt.last().map_or(first.end, |t| t.end),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            _ => {
                p.body_start = first.start;
                break;
            }
        }
        i = end + 1;
    }
    p
}

/// The prefixes every query may use without declaring them (XQuery 3.1 §C.2).
const PREDECLARED: &[(&str, &str)] = &[
    ("xml", "http://www.w3.org/XML/1998/namespace"),
    ("xs", "http://www.w3.org/2001/XMLSchema"),
    ("xsi", "http://www.w3.org/2001/XMLSchema-instance"),
    ("fn", "http://www.w3.org/2005/xpath-functions"),
    ("math", "http://www.w3.org/2005/xpath-functions/math"),
    ("map", "http://www.w3.org/2005/xpath-functions/map"),
    ("array", "http://www.w3.org/2005/xpath-functions/array"),
    ("err", "http://www.w3.org/2005/xqt-errors"),
    ("local", "http://www.w3.org/2005/xquery-local-functions"),
];

/// A name written with another prefix (`m:f` of a module as `p:f` in the query that imports it with `p`).
fn with_prefix(name: &str, prefix: &str) -> String {
    let local = name.rsplit_once(':').map_or(name, |(_, l)| l);
    if prefix.is_empty() { local.to_owned() } else { format!("{prefix}:{local}") }
}

/// What a query sees of the modules it imports: their public functions and variables, named with its prefixes.
struct Seen<'a> {
    module: &'a Imported,
    prolog: Prolog,
}

fn seen(imported: &[Imported]) -> Vec<Seen<'_>> {
    imported
        .iter()
        .take(MAX_IMPORTED)
        .filter(|m| m.text.len() <= MAX_TEXT)
        .map(|m| Seen { module: m, prolog: prolog(&m.text, &lex(&m.text)) })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Completion

const EXPRESSION_KEYWORDS: &[(&str, &str)] = &[
    ("for", "for $"),
    ("let", "let $"),
    ("if", "if ("),
    ("some", "some $"),
    ("every", "every $"),
    ("switch", "switch ("),
    ("typeswitch", "typeswitch ("),
    ("try", "try {"),
    ("function", "function("),
    ("element", "element "),
    ("attribute", "attribute "),
    ("text", "text {"),
    ("comment", "comment {"),
    ("document", "document {"),
    ("processing-instruction", "processing-instruction "),
    ("namespace", "namespace "),
    ("ordered", "ordered {"),
    ("unordered", "unordered {"),
    ("copy", "copy $"),
    ("insert node", "insert node "),
    ("insert nodes", "insert nodes "),
    ("delete node", "delete node "),
    ("delete nodes", "delete nodes "),
    ("replace node", "replace node "),
    ("replace value of node", "replace value of node "),
    ("rename node", "rename node "),
];

const PROLOG_KEYWORDS: &[(&str, &str)] = &[
    ("declare function", "declare function local:"),
    ("declare variable", "declare variable $"),
    ("declare namespace", "declare namespace "),
    ("import module namespace", "import module namespace "),
    ("import schema namespace", "import schema namespace "),
    ("declare option", "declare option "),
    ("declare default element namespace", "declare default element namespace \""),
    ("declare default function namespace", "declare default function namespace \""),
    ("declare boundary-space", "declare boundary-space "),
    ("declare context item", "declare context item "),
    ("declare base-uri", "declare base-uri \""),
    ("declare ordering", "declare ordering "),
    ("declare copy-namespaces", "declare copy-namespaces "),
    ("declare construction", "declare construction "),
    ("declare decimal-format", "declare decimal-format "),
    ("declare default collation", "declare default collation \""),
    ("declare default order empty", "declare default order empty "),
];

const AFTER_DECLARE: &[&str] = &[
    "function",
    "variable",
    "namespace",
    "option",
    "default element namespace",
    "default function namespace",
    "default collation",
    "default order empty",
    "boundary-space",
    "base-uri",
    "construction",
    "ordering",
    "copy-namespaces",
    "decimal-format",
    "context item",
    "revalidation",
    "updating",
];

const OPERATORS: &[&str] = &[
    "and",
    "or",
    "div",
    "idiv",
    "mod",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "is",
    "to",
    "union",
    "intersect",
    "except",
    "instance of",
    "treat as",
    "castable as",
    "cast as",
];

const NODE_TESTS: &[&str] = &["text()", "node()", "element()", "attribute()", "comment()", "processing-instruction()", "document-node()"];
const AXES: &[&str] = &[
    "child::",
    "descendant::",
    "descendant-or-self::",
    "self::",
    "parent::",
    "ancestor::",
    "ancestor-or-self::",
    "following-sibling::",
    "preceding-sibling::",
    "following::",
    "preceding::",
    "attribute::",
];

/// Keywords after which an operand comes (a name typed after one is not an operator).
const BEFORE_OPERAND: &[&str] = &[
    "return",
    "then",
    "else",
    "in",
    "satisfies",
    "where",
    "and",
    "or",
    "div",
    "idiv",
    "mod",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "is",
    "to",
    "union",
    "intersect",
    "except",
    "by",
    "at",
    "case",
    "default",
    "modify",
    "node",
    "nodes",
    "into",
    "with",
    "of",
    "before",
    "after",
    "as",
    "first",
    "last",
    "count",
    "allowing",
    "empty",
    "collation",
];

fn keyword(label: &str, insert: &str) -> XQueryItem {
    XQueryItem {
        label: label.to_owned(),
        kind: XQueryKind::Keyword,
        insert: insert.to_owned(),
        cursor: insert.len(),
        detail: String::new(),
        info: String::new(),
    }
}

/// Whether the token ends an operand (after it an operator or a clause may come).
fn ends_operand(text: &str, t: &Tok) -> bool {
    match t.k {
        K::Var | K::Str | K::Num => true,
        K::Punct(c) => matches!(c, b')' | b']' | b'}' | b'?' | b'.'),
        K::Name => {
            !BEFORE_OPERAND.contains(&word(text, t))
                && !matches!(word(text, t), "declare" | "import" | "module" | "namespace" | "function" | "variable")
        }
        K::Opaque => word(text, t).ends_with('>'),
    }
}

/// The range of the name being typed at `offset` (a QName, or a part of one), and whether a `$` comes before it.
fn typed_at(text: &str, offset: usize) -> Option<(usize, usize, bool)> {
    if !text.is_char_boundary(offset) {
        return None;
    }
    let before = text.get(..offset)?;
    let mut start = before.char_indices().rev().take_while(|(_, c)| is_name_char(*c) || *c == ':').last().map_or(offset, |(i, _)| i);
    // (`child::na`: the axis is not part of the name.)
    if let Some(axis) = before.get(start..).and_then(|t| t.rfind("::")) {
        start += axis + 2;
    }
    if before.get(start..).is_some_and(|t| t.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == '-')) {
        return None;
    }
    let tail = text.get(offset..)?.char_indices().find(|(_, c)| !(is_name_char(*c) || *c == ':')).map_or(text.len() - offset, |(n, _)| n);
    // (`*:name`, an element of any namespace, is one name.)
    if before.get(start..).is_some_and(|t| t.starts_with(':')) && before.get(..start).is_some_and(|b| b.ends_with('*')) {
        start -= 1;
    }
    let dollar = before.get(..start).is_some_and(|b| b.ends_with('$'));
    Some((start, offset + tail, dollar))
}

/// The token whose inside the offset is (not at its edges), when it is a string, a comment or a constructor's text.
fn inside_opaque(text: &str, toks: &[Tok], offset: usize) -> bool {
    toks.iter().any(|t| {
        let unclosed_string =
            t.k == K::Str && t.end == text.len() && (t.end - t.start < 2 || !word(text, t).ends_with(word(text, t).get(..1).unwrap_or("")));
        matches!(t.k, K::Str | K::Opaque) && t.start < offset && (offset < t.end || (offset == t.end && unclosed_string))
    })
}

/// The variables a query may read at `offset`: its own globals, the public globals of what it imports, the parameters of the
/// function the offset is in, and the variables bound before it whose scope it is in.
fn variables_at(text: &str, toks: &[Tok], p: &Prolog, modules: &[Seen<'_>], offset: usize) -> Vec<XQueryItem> {
    let mut items: Vec<XQueryItem> = Vec::new();
    let mut add = |name: String, detail: String, info: String| {
        if !items.iter().any(|i: &XQueryItem| i.label == format!("${name}")) {
            let label = format!("${name}");
            items.push(XQueryItem { insert: label.clone(), cursor: label.len(), label, kind: XQueryKind::Variable, detail, info });
        }
    };
    // Bound before the offset, in scope there: nearest first.
    let before = toks.iter().take_while(|t| t.end <= offset).count();
    let from = scope_start(toks, p, offset);
    let mut lowest = u32::MAX;
    for (n, t) in toks.iter().enumerate().take(before).rev() {
        lowest = lowest.min(t.depth);
        if t.k != K::Var || t.depth > lowest {
            continue;
        }
        if t.start >= from && binds(text, toks, n) && input_ended(text, toks, n, before) {
            let (line, _) = line_column(text, t.start);
            add(word(text, t).trim_start_matches('$').to_owned(), String::new(), format!("bound at line {}", line + 1));
        }
    }
    if let Some(f) = function_at(p, offset) {
        for (name, _) in &f.params {
            add(name.clone(), String::new(), format!("parameter of {}", f.name));
        }
    }
    for v in &p.variables {
        add(v.name.clone(), v.declaration.clone(), String::new());
    }
    for m in modules {
        for v in m.prolog.variables.iter().filter(|v| !v.private) {
            add(with_prefix(&v.name, &m.module.prefix), v.declaration.clone(), format!("from the module {}", m.module.location));
        }
    }
    items
}

/// The declared function whose body `offset` is in.
fn function_at(p: &Prolog, offset: usize) -> Option<&FnDecl> {
    p.functions.iter().find(|f| {
        f.body.as_ref().is_some_and(|b| (b.start < offset && offset < b.end.max(b.start + 1)) || (f.name_range.end <= offset && offset <= b.start))
    })
}

/// Where the variables that may be in scope at `offset` start to be bound: the body of the function it is in, the query body, or
/// the declaration it is in.
fn scope_start(toks: &[Tok], p: &Prolog, offset: usize) -> usize {
    if let Some(body) = function_at(p, offset).and_then(|f| f.body.as_ref()) {
        return body.start;
    }
    if offset >= p.body_start {
        return p.body_start;
    }
    toks.iter().rev().find(|t| t.end <= offset && t.depth == 0 && t.k == K::Punct(b';')).map_or(0, |t| t.end)
}

/// Whether the binding at token `n` is in scope at token `until`: after its input or initializer (`for $x in E`, `let $x := E`,
/// `some $x in E`, `copy $c := E`), which ends at the next clause, `return`, `satisfies`, `modify` or comma of its level. A `count`
/// variable has none.
fn input_ended(text: &str, toks: &[Tok], n: usize, until: usize) -> bool {
    let Some(binding) = toks.get(n) else { return false };
    if is_name(text, n.checked_sub(1).and_then(|m| toks.get(m)), "count") {
        return true;
    }
    toks.iter().take(until).skip(n + 1).any(|t| {
        t.depth == binding.depth
            && (t.k == K::Punct(b',')
                || (t.k == K::Name
                    && matches!(word(text, t), "return" | "where" | "for" | "let" | "order" | "stable" | "group" | "count" | "satisfies" | "modify")))
    })
}

/// Whether the variable token `n` binds a variable (`for $x`, `let $x :=`, `$x in` …), not a global declared with `variable`.
fn binds(text: &str, toks: &[Tok], n: usize) -> bool {
    let prev = n.checked_sub(1).and_then(|m| toks.get(m));
    let next = toks.get(n + 1);
    if is_name(text, prev, "variable") {
        return false;
    }
    prev.is_some_and(|p| p.k == K::Name && matches!(word(text, p), "for" | "let" | "some" | "every" | "count" | "copy" | "at"))
        || next.is_some_and(|x| x.k == K::Name && matches!(word(text, x), "in" | "at" | "allowing"))
        || (is_punct(next, b':') && is_punct(toks.get(n + 2), b'='))
}

fn function_item(label: String, arity: usize, detail: String, info: String, paren_follows: bool) -> XQueryItem {
    let (insert, cursor) = if paren_follows {
        (label.clone(), label.len())
    } else if arity == 0 {
        (format!("{label}()"), label.len() + 2)
    } else {
        (format!("{label}()"), label.len() + 1)
    };
    XQueryItem { label, kind: XQueryKind::Function, insert, cursor, detail, info }
}

fn builtin_item(b: &Builtin, prefix: &str, paren_follows: bool) -> XQueryItem {
    let label = format!("{prefix}{}", b.name);
    function_item(label, b.arity().1, b.signature(), b.about.to_owned(), paren_follows)
}

/// The built-in functions of the list the engines do not have yet: hover still says what they are, completion does not offer them.
/// (A test keeps the rest honest.)
/// (`idref` needs IDREF types, which the engine's untyped trees do not carry; `transform` and `load-xquery-module` run other code.)
const NOT_IN_ENGINE: &[&str] = &["idref", "load-xquery-module", "transform"];

/// The functions a query may call: its own, the public ones of what it imports, and the built-ins.
fn functions(p: &Prolog, modules: &[Seen<'_>], fn_prefix: bool, paren_follows: bool) -> Vec<XQueryItem> {
    let mut items = Vec::new();
    for f in &p.functions {
        items.push(function_item(f.name.clone(), f.params.len(), f.signature.clone(), String::new(), paren_follows));
    }
    for m in modules {
        for f in m.prolog.functions.iter().filter(|f| !f.private) {
            let label = with_prefix(&f.name, &m.module.prefix);
            let signature = format!("{label}{}", f.signature.get(f.name.len()..).unwrap_or(""));
            items.push(function_item(label, f.params.len(), signature, format!("from the module {}", m.module.location), paren_follows));
        }
    }
    for b in BUILTINS.iter().filter(|b| !NOT_IN_ENGINE.contains(&b.name)) {
        items.push(builtin_item(b, "", paren_follows));
        if fn_prefix && !b.name.contains(':') {
            items.push(builtin_item(b, "fn:", paren_follows));
        }
    }
    items
}

/// Which clauses and keywords are still open before `offset` at its level: the ones that may come after an operand there.
fn open_clauses(text: &str, toks: &[Tok], before: usize) -> Vec<&'static str> {
    let Some(last) = before.checked_sub(1).and_then(|n| toks.get(n)) else { return Vec::new() };
    let level = last.depth;
    let mut words: Vec<&str> = Vec::new();
    for t in toks.iter().take(before).rev() {
        if t.depth < level || (t.depth == level && t.k == K::Punct(b';')) {
            break;
        }
        if t.depth == level && t.k == K::Name {
            words.push(word(text, t));
        }
    }
    words.reverse();
    let after = |kw: &str| words.iter().rposition(|w| *w == kw);
    let open = |starts: &[&str], ends: &[&str]| {
        let s = starts.iter().filter_map(|k| after(k)).max();
        let e = ends.iter().filter_map(|k| after(k)).max();
        s.is_some_and(|s| e.is_none_or(|e| e < s))
    };
    let mut out = Vec::new();
    if open(&["for", "let"], &["return"]) {
        out.extend(["return", "where", "order by", "stable order by", "group by", "count", "let", "for"]);
        if after("order").is_some_and(|o| after("return").is_none_or(|r| r < o)) {
            out.extend(["ascending", "descending", "empty greatest", "empty least", "collation"]);
        }
    }
    if open(&["if"], &["then"]) {
        out.push("then");
    }
    if open(&["then"], &["else"]) {
        out.push("else");
    }
    if open(&["some", "every"], &["satisfies"]) {
        out.push("satisfies");
    }
    if open(&["switch", "typeswitch"], &["default"]) {
        out.extend(["case", "default"]);
    }
    if open(&["try"], &["catch"]) {
        out.push("catch");
    }
    if open(&["copy"], &["modify"]) {
        out.push("modify");
    }
    if open(&["modify"], &["return"]) {
        out.push("return");
    }
    if open(&["insert"], &["into", "before", "after"]) {
        out.extend(["into", "as first into", "as last into", "before", "after"]);
    }
    if open(&["replace"], &["with"]) {
        out.push("with");
    }
    if open(&["rename"], &["as"]) {
        out.push("as");
    }
    // Right after `for $x` / `let $x`.
    if last.k == K::Var {
        match before.checked_sub(2).and_then(|n| toks.get(n)).map(|t| word(text, t)) {
            Some("for") => out.extend(["in", "at", "as", "allowing empty"]),
            Some("let") => out.push("as"),
            Some("some" | "every") => out.push("in"),
            _ => {}
        }
    }
    out
}

/// What may be written at `offset` of an XQuery document: `explicit` when completion was asked for (Edit ▸ Complete), which also
/// lists what fits before anything is typed. `modules` are the modules the query imports ([`read_imports`]); `names` those of the
/// document the query runs on. None for an offset that is not at a character boundary or inside a string, a comment or the text of
/// a constructor.
pub fn complete(text: &str, offset: usize, explicit: bool, modules: &[Imported], names: Option<&DocumentNames>) -> Option<XQueryCompletion> {
    if text.len() > MAX_TEXT || offset > text.len() {
        return None;
    }
    let (start, end, dollar) = typed_at(text, offset)?;
    let toks = lex(text);
    if inside_opaque(text, &toks, offset) {
        return None;
    }
    let typed = text.get(start..offset)?;
    let replace_start = if dollar { start - 1 } else { start };
    let before = toks.iter().take_while(|t| t.end <= replace_start).count();
    let prev = before.checked_sub(1).and_then(|n| toks.get(n));
    let p = prolog(text, &toks);
    let seen = seen(modules);
    let paren_follows = text.get(end..).is_some_and(|r| r.trim_start().starts_with('('));
    let mut items: Vec<XQueryItem> = Vec::new();
    let prev_word = prev.map_or("", |t| word(text, t));
    if dollar {
        // (After `declare variable` or a binding keyword, a new name is written: nothing to offer.)
        let naming = prev.is_some_and(|t| t.k == K::Name && matches!(prev_word, "variable" | "for" | "let" | "some" | "every" | "copy" | "count"))
            || is_punct(prev, b',') && open_clauses(text, &toks, before).contains(&"return");
        if naming {
            return None;
        }
        items = variables_at(text, &toks, &p, &seen, replace_start);
    } else if prev.is_some_and(|t| t.k == K::Punct(b'@')) {
        for n in names.map(|n| n.attributes.as_slice()).unwrap_or_default() {
            items.push(XQueryItem {
                label: n.clone(),
                kind: XQueryKind::Attribute,
                insert: n.clone(),
                cursor: n.len(),
                detail: String::new(),
                info: String::new(),
            });
        }
    } else if typed.is_empty() && !explicit {
        return None;
    } else if prev.is_some_and(|t| t.k == K::Punct(b'%')) {
        for a in ["private", "public", "updating"] {
            items.push(XQueryItem {
                label: a.into(),
                kind: XQueryKind::Annotation,
                insert: a.into(),
                cursor: a.len(),
                detail: String::new(),
                info: String::new(),
            });
        }
    } else if prev.is_some_and(|t| t.k == K::Name && prev_word == "declare") {
        items.extend(AFTER_DECLARE.iter().map(|k| keyword(k, &format!("{k} "))));
        items.extend(["%private", "%public"].iter().map(|k| keyword(k, &format!("{k} "))));
    } else if prev.is_some_and(|t| t.k == K::Name && prev_word == "import") {
        items.extend(["module namespace", "schema namespace"].iter().map(|k| keyword(k, &format!("{k} "))));
    } else if prev.is_some_and(|t| t.k == K::Name && prev_word == "function")
        && before
            .checked_sub(2)
            .and_then(|n| toks.get(n))
            .is_some_and(|t| t.k == K::Name && matches!(word(text, t), "declare" | "updating" | "private" | "public"))
    {
        // A new function is named: its prefix.
        let own = p.library.as_ref().map_or("local", |(prefix, _)| prefix.as_str());
        items.push(XQueryItem {
            label: format!("{own}:"),
            kind: XQueryKind::Prefix,
            insert: format!("{own}:"),
            cursor: own.len() + 1,
            detail: String::new(),
            info: String::new(),
        });
    } else if prev.is_some_and(|t| ends_operand(text, t)) {
        for k in open_clauses(text, &toks, before) {
            items.push(keyword(k, &format!("{k} ")));
        }
        for k in OPERATORS {
            items.push(keyword(k, &format!("{k} ")));
        }
    } else {
        let slash = prev.is_some_and(|t| t.k == K::Punct(b'/'));
        let axis =
            prev.is_some_and(|t| t.k == K::Punct(b':')) && before.checked_sub(2).and_then(|n| toks.get(n)).is_some_and(|t| t.k == K::Punct(b':'));
        let statement_start = prev.is_none_or(|t| t.k == K::Punct(b';') && t.depth == 0) && replace_start <= p.body_start;
        if statement_start {
            if prev.is_none() {
                items.push(keyword("xquery version", "xquery version \"3.1\";\n"));
                items.push(keyword("module namespace", "module namespace "));
            }
            items.extend(PROLOG_KEYWORDS.iter().map(|(l, i)| keyword(l, i)));
        }
        if let Some(n) = names {
            let attributes = axis && before.checked_sub(3).and_then(|n| toks.get(n)).is_some_and(|t| word(text, t) == "attribute");
            let (list, kind) = if attributes { (&n.attributes, XQueryKind::Attribute) } else { (&n.elements, XQueryKind::Element) };
            for e in list {
                items.push(XQueryItem { label: e.clone(), kind, insert: e.clone(), cursor: e.len(), detail: String::new(), info: String::new() });
            }
        }
        if slash || axis {
            items.extend(NODE_TESTS.iter().map(|k| keyword(k, k)));
            if slash {
                items.extend(AXES.iter().map(|k| keyword(k, k)));
            }
        }
        if !axis {
            items.extend(functions(&p, &seen, typed.starts_with("fn:"), paren_follows));
            items.extend(EXPRESSION_KEYWORDS.iter().map(|(l, i)| keyword(l, i)));
            let mut prefixes: Vec<String> = PREDECLARED.iter().map(|(p, _)| (*p).to_owned()).collect();
            prefixes.extend(p.namespaces.iter().map(|(p, _, _)| p.clone()));
            if let Some((own, _)) = &p.library {
                prefixes.push(own.clone());
            }
            for prefix in prefixes {
                let label = format!("{prefix}:");
                if !items.iter().any(|i| i.label == label) {
                    items.push(XQueryItem {
                        insert: label.clone(),
                        cursor: label.len(),
                        label,
                        kind: XQueryKind::Prefix,
                        detail: String::new(),
                        info: String::new(),
                    });
                }
            }
        }
    }
    let typed_label = if dollar { format!("${typed}") } else { typed.to_owned() };
    let lower = typed_label.to_lowercase();
    let mut first: Vec<XQueryItem> = Vec::new();
    let mut second: Vec<XQueryItem> = Vec::new();
    for item in items {
        if first.len() + second.len() >= MAX_ITEMS {
            break;
        }
        if first.iter().chain(second.iter()).any(|i| i.label == item.label && i.detail == item.detail) {
            continue;
        }
        if item.kind == XQueryKind::Prefix && item.label == typed_label {
            continue;
        }
        // (A name written `*:local` is found by its local part too.)
        let local = if matches!(item.kind, XQueryKind::Element | XQueryKind::Attribute) { item.label.strip_prefix("*:") } else { None };
        if item.label.starts_with(&typed_label) || local.is_some_and(|l| l.starts_with(&typed_label)) {
            first.push(item);
        } else if item.label.to_lowercase().starts_with(&lower) || local.is_some_and(|l| l.to_lowercase().starts_with(&lower)) {
            second.push(item);
        }
    }
    first.extend(second);
    // (What is typed is already the whole of the only item: nothing to complete.)
    if first.is_empty() || (!explicit && first.len() == 1 && first.first().is_some_and(|i| i.label == typed_label && i.kind == XQueryKind::Keyword)) {
        return None;
    }
    Some(XQueryCompletion { replace: replace_start..end, items: first })
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Hover and definition

/// What is named at `offset`: a function (with the number of arguments it is called with, when that can be read) or a variable.
enum Named<'a> {
    Function { name: &'a str, arity: Option<usize>, range: Range<usize> },
    Variable { name: &'a str, range: Range<usize>, index: usize },
}

fn named_at<'a>(text: &'a str, toks: &[Tok], offset: usize) -> Option<Named<'a>> {
    let (n, t) = toks.iter().enumerate().find(|(_, t)| t.start <= offset && offset <= t.end && matches!(t.k, K::Name | K::Var))?;
    let name = word(text, t);
    if t.k == K::Var {
        return Some(Named::Variable { name: name.trim_start_matches('$'), range: t.start..t.end, index: n });
    }
    let next = toks.get(n + 1);
    let prev = n.checked_sub(1).and_then(|m| toks.get(m));
    let declared = is_name(text, prev, "function");
    if is_punct(next, b'#') {
        let arity = toks.get(n + 2).filter(|t| t.k == K::Num).and_then(|t| word(text, t).parse().ok());
        return Some(Named::Function { name, arity, range: t.start..t.end });
    }
    if !is_punct(next, b'(')
        || matches!(
            name,
            "if" | "switch"
                | "typeswitch"
                | "function"
                | "element"
                | "attribute"
                | "text"
                | "node"
                | "comment"
                | "document-node"
                | "processing-instruction"
                | "item"
                | "map"
                | "array"
                | "empty-sequence"
                | "schema-element"
                | "schema-attribute"
                | "namespace-node"
        )
    {
        return None;
    }
    // Count the arguments: the commas at the level inside the parentheses.
    let open = n + 1;
    let close = closing(toks, open);
    let inner = toks.get(open + 1..close).unwrap_or(&[]);
    let level = toks.get(open).map_or(0, |t| t.depth + 1);
    let arity = if declared {
        inner.iter().filter(|t| t.k == K::Var && t.depth == level).count()
    } else if inner.is_empty() {
        0
    } else {
        1 + inner.iter().filter(|t| t.depth == level && t.k == K::Punct(b',')).count()
    };
    Some(Named::Function { name, arity: Some(arity), range: t.start..t.end })
}

/// Where a variable read at token `index` is bound: the nearest binding before it whose scope it is in, a parameter of the function
/// it is in, or a global of the module.
fn local_binding(text: &str, toks: &[Tok], p: &Prolog, name: &str, index: usize) -> Option<(Range<usize>, String)> {
    let at = toks.get(index)?;
    let prev = index.checked_sub(1).and_then(|m| toks.get(m));
    let next = toks.get(index + 1);
    if is_name(text, prev, "variable") {
        return None;
    }
    if binds(text, toks, index) || (is_punct(next, b':') && is_punct(toks.get(index + 2), b'=')) {
        return Some((at.start..at.end, String::new()));
    }
    let from = scope_start(toks, p, at.start);
    let mut lowest = at.depth;
    for (n, t) in toks.iter().enumerate().take(index).rev() {
        lowest = lowest.min(t.depth);
        if t.k != K::Var || t.depth > lowest || word(text, t).trim_start_matches('$') != name {
            continue;
        }
        if t.start >= from && binds(text, toks, n) && input_ended(text, toks, n, index) {
            let (line, _) = line_column(text, t.start);
            return Some((t.start..t.end, format!("Bound at line {}.", line + 1)));
        }
    }
    if let Some(f) = function_at(p, at.start)
        && let Some((_, range)) = f.params.iter().find(|(n, _)| n == name)
    {
        return Some((range.clone(), format!("A parameter of {}.", f.name)));
    }
    None
}

/// What is said of the function or variable at `offset`.
pub fn hover(text: &str, offset: usize, modules: &[Imported]) -> Option<XQueryHover> {
    if text.len() > MAX_TEXT || !text.is_char_boundary(offset) {
        return None;
    }
    let toks = lex(text);
    let p = prolog(text, &toks);
    match named_at(text, &toks, offset)? {
        Named::Function { name, arity, range } => {
            let arity_fits = |n: usize| arity.is_none_or(|a| a == n);
            if let Some(f) =
                p.functions.iter().find(|f| f.name == name && arity_fits(f.params.len())).or_else(|| p.functions.iter().find(|f| f.name == name))
            {
                let (line, _) = line_column(text, f.name_range.start);
                let private = if f.private { " It is private to this module." } else { "" };
                return Some(XQueryHover { range, title: f.signature.clone(), text: format!("Declared at line {}.{private}", line + 1) });
            }
            for m in seen(modules) {
                let Some((prefix, local)) = name.split_once(':') else { continue };
                if prefix != m.module.prefix {
                    continue;
                }
                let found = m.prolog.functions.iter().filter(|f| !f.private && f.name.rsplit_once(':').map_or(f.name.as_str(), |(_, l)| l) == local);
                if let Some(f) = found.clone().find(|f| arity_fits(f.params.len())).or_else(|| found.clone().next()) {
                    let signature = format!("{name}{}", f.signature.get(f.name.len()..).unwrap_or(""));
                    return Some(XQueryHover {
                        range,
                        title: signature,
                        text: format!("From the module {} ({}).", m.module.namespace, m.module.location),
                    });
                }
            }
            let b = builtin(name)?;
            Some(XQueryHover { range, title: b.signature(), text: b.about.to_owned() })
        }
        Named::Variable { name, range, index } => {
            // (A local binding or a parameter hides a global of the same name.)
            if let Some((_, what)) = local_binding(text, &toks, &p, name, index) {
                return Some(XQueryHover { range, title: format!("${name}"), text: what });
            }
            if let Some(v) = p.variables.iter().find(|v| v.name == name) {
                return Some(XQueryHover {
                    range,
                    title: v.declaration.clone(),
                    text: if v.private { "Private to this module.".into() } else { String::new() },
                });
            }
            for m in seen(modules) {
                let Some((prefix, local)) = name.split_once(':') else { continue };
                if prefix != m.module.prefix {
                    continue;
                }
                if let Some(v) =
                    m.prolog.variables.iter().find(|v| !v.private && v.name.rsplit_once(':').map_or(v.name.as_str(), |(_, l)| l) == local)
                {
                    return Some(XQueryHover {
                        range,
                        title: v.declaration.clone(),
                        text: format!("From the module {} ({}).", m.module.namespace, m.module.location),
                    });
                }
            }
            None
        }
    }
}

/// The modules a query imports (only those it binds a prefix to), read through `modules`: relative to `location`, the open
/// documents, the catalogs, files … as the resolver allows. A module that cannot be read is left out.
pub fn read_imports(text: &str, location: &str, modules: &dyn ModuleResolver) -> Vec<Imported> {
    if text.len() > MAX_TEXT {
        return Vec::new();
    }
    let p = prolog(text, &lex(text));
    let mut out = Vec::new();
    for import in p.imports.iter().take(MAX_IMPORTED) {
        if import.prefix.is_empty() || import.namespace.is_empty() {
            continue;
        }
        for source in modules.resolve(&import.namespace, &import.at, location).unwrap_or_default() {
            if out.len() < MAX_IMPORTED && source.text.len() <= MAX_TEXT {
                out.push(Imported {
                    prefix: import.prefix.clone(),
                    namespace: import.namespace.clone(),
                    location: source.location,
                    text: source.text,
                });
            }
        }
    }
    out
}

/// The text of the imports of a query, to tell when the modules must be read again.
pub fn imports_key(text: &str) -> String {
    if text.len() > MAX_TEXT {
        return String::new();
    }
    let p = prolog(text, &lex(text));
    p.imports.iter().map(|i| format!("{}={} at {}", i.prefix, i.namespace, i.at.join(","))).collect::<Vec<_>>().join(";")
}

/// The line and the column (in characters) of `offset`, both from 0.
fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |n| n + 1);
    (line, before.get(start..).map_or(0, |l| l.chars().count()))
}

fn definition_in(kind: DefinitionKind, name: &str, location: &str, text: &str, range: Range<usize>) -> Definition {
    let (line, column) = line_column(text, range.start);
    let (end_line, end_column) = line_column(text, range.end);
    Definition {
        kind,
        name: name.to_owned(),
        selected: text.get(range.clone()).unwrap_or("").to_owned(),
        location: location.to_owned(),
        start: range.start,
        end: range.end,
        line,
        column,
        end_line,
        end_column,
    }
}

/// Where the function or variable at `offset` of an XQuery document is declared: in the document itself (`location` is then
/// empty when the document has no file: the definition is in the text) or in a module it imports, read through `resolver`.
pub fn definition(text: &str, location: &str, offset: usize, resolver: &Resolver) -> Result<Option<Definition>, String> {
    definition_with(text, location, offset, &crate::xquery::BorrowedModules(resolver))
}

/// [`definition`] reading the modules through any [`ModuleResolver`].
pub fn definition_with(text: &str, location: &str, offset: usize, modules: &dyn ModuleResolver) -> Result<Option<Definition>, String> {
    if text.len() > MAX_TEXT {
        return Err("the document is too large to read".into());
    }
    if !text.is_char_boundary(offset) || offset > text.len() {
        return Err("the offset is not at a character boundary".into());
    }
    let toks = lex(text);
    let p = prolog(text, &toks);
    let Some(named) = named_at(text, &toks, offset) else { return Ok(None) };
    let (name, is_function, arity) = match &named {
        Named::Function { name, arity, .. } => (*name, true, *arity),
        Named::Variable { name, .. } => (*name, false, None),
    };
    if is_function {
        let arity_fits = |n: usize| arity.is_none_or(|a| a == n);
        if let Some(f) =
            p.functions.iter().find(|f| f.name == name && arity_fits(f.params.len())).or_else(|| p.functions.iter().find(|f| f.name == name))
        {
            return Ok(Some(definition_in(DefinitionKind::Function, name, location, text, f.name_range.clone())));
        }
    } else {
        // (A local binding or a parameter hides a global of the same name.)
        if let Named::Variable { index, .. } = named
            && let Some((range, _)) = local_binding(text, &toks, &p, name, index)
        {
            return Ok(Some(definition_in(DefinitionKind::Variable, name, location, text, range)));
        }
        if let Some(v) = p.variables.iter().find(|v| v.name == name) {
            return Ok(Some(definition_in(DefinitionKind::Variable, name, location, text, v.name_range.clone())));
        }
    }
    // In a module the query imports with the prefix of the name.
    let Some((prefix, local)) = name.split_once(':') else { return Ok(None) };
    let local_of = |n: &str| n.rsplit_once(':').map_or(n, |(_, l)| l).to_owned();
    // (The same bounds as `read_imports`: at most so many imports and modules read, none larger than a document may be.)
    let mut read = 0usize;
    for import in p.imports.iter().take(MAX_IMPORTED).filter(|i| i.prefix == prefix && !i.namespace.is_empty()) {
        // (An import that cannot be read is passed over: another with the same prefix may hold the name.)
        let Ok(sources) = modules.resolve(&import.namespace, &import.at, location) else { continue };
        for source in sources {
            read += 1;
            if read > MAX_IMPORTED {
                return Ok(None);
            }
            if source.text.len() > MAX_TEXT {
                continue;
            }
            let mp = prolog(&source.text, &lex(&source.text));
            if is_function {
                let found: Vec<&FnDecl> = mp.functions.iter().filter(|f| !f.private && local_of(&f.name) == local).collect();
                if let Some(f) = found.iter().find(|f| arity.is_none_or(|a| a == f.params.len())).or(found.first()) {
                    return Ok(Some(definition_in(DefinitionKind::Function, name, &source.location, &source.text, f.name_range.clone())));
                }
            } else if let Some(v) = mp.variables.iter().find(|v| !v.private && local_of(&v.name) == local) {
                return Ok(Some(definition_in(DefinitionKind::Variable, name, &source.location, &source.text, v.name_range.clone())));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use xmlcraft_xquery::{MemoryModules, ModuleSource};

    fn labels(c: &Option<XQueryCompletion>) -> Vec<&str> {
        c.as_ref().map(|c| c.items.iter().map(|i| i.label.as_str()).collect()).unwrap_or_default()
    }

    /// The completion at the `|` of `marked` (which is taken out).
    fn at(marked: &str, explicit: bool, modules: &[Imported], names: Option<&DocumentNames>) -> (String, Option<XQueryCompletion>) {
        let offset = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        let c = complete(&text, offset, explicit, modules, names);
        (text, c)
    }

    const LIB: &str = "module namespace m = 'urn:m';\n\
                       declare variable $m:limit := 10;\n\
                       declare %private variable $m:secret := 1;\n\
                       declare function m:greet($who as xs:string) as xs:string { 'hi ' || $who };\n\
                       declare %private function m:hidden() { 42 };";

    fn lib() -> Vec<Imported> {
        vec![Imported { prefix: "g".into(), namespace: "urn:m".into(), location: "/q/lib.xqm".into(), text: LIB.into() }]
    }

    #[test]
    fn the_lexer_keeps_strings_comments_and_constructors_apart() {
        let text = "let $a := <a b=\"{ $x }\">don't { $y } (: no </a>, \"s'\" (: c (: nested :) :) return $a";
        let toks = lex(text);
        let vars: Vec<&str> = toks.iter().filter(|t| t.k == K::Var).map(|t| word(text, t)).collect();
        assert_eq!(vars, ["$a", "$x", "$y", "$a"]);
        assert!(toks.iter().any(|t| t.k == K::Str && word(text, t) == "\"s'\""));
        assert!(toks.iter().any(|t| t.k == K::Name && word(text, t) == "return"));
        // A comparison is not a constructor.
        let toks = lex("$a <b and $c");
        assert!(toks.iter().any(|t| t.k == K::Name && word("$a <b and $c", t) == "and"));
    }

    #[test]
    fn the_prolog_is_read_with_privates_parameters_and_imports() {
        let text = "import module namespace g = 'urn:m' at 'lib.xqm', 'two.xqm';\n\
                    declare namespace x = \"urn:x\";\n\
                    declare %private function local:f($a, $b as element()*) as item()* { $a };\n\
                    declare variable $v as xs:integer external;\nlocal:f(1, 2)";
        let p = prolog(text, &lex(text));
        assert_eq!(p.imports.first().map(|i| (i.prefix.as_str(), i.namespace.as_str(), i.at.len())), Some(("g", "urn:m", 2)));
        let f = p.functions.first().expect("a function");
        assert_eq!((f.name.as_str(), f.params.len(), f.private), ("local:f", 2, true));
        assert_eq!(f.signature, "local:f($a, $b as element()*) as item()*");
        assert_eq!(p.variables.first().map(|v| v.name.as_str()), Some("v"));
        assert_eq!(text.get(p.body_start..), Some("local:f(1, 2)"));
        assert!(p.namespaces.iter().any(|(p, u, _)| p == "x" && u == "urn:x"));
    }

    #[test]
    fn variables_in_scope_are_offered_after_a_dollar() {
        let (_, c) = at("declare variable $g := 1;\ndeclare function local:f($p) { $| };\nfor $i in 1 to 3 let $j := $i return $j", false, &[], None);
        assert_eq!(labels(&c), ["$p", "$g"], "the parameter and the global; not the body's variables");
        let (_, c) = at("declare variable $g := 1;\nfor $i in 1 to 3 let $j := $i return ($i, $|)", false, &[], None);
        assert_eq!(labels(&c), ["$j", "$i", "$g"]);
        // A variable bound in a closed parenthesis is out of scope.
        let (_, c) = at("(for $k in 1 return $k), $|", false, &[], None);
        assert!(labels(&c).is_empty(), "{:?}", labels(&c));
        // What is typed narrows them; the replaced range covers the $.
        let (text, c) = at("let $alpha := 1, $beta := 2 return $al|", false, &[], None);
        let c = c.expect("offered");
        assert_eq!(labels(&Some(c.clone())), ["$alpha"]);
        assert_eq!(text.get(c.replace), Some("$al"));
        // Imported public globals with the importer's prefix; not the private ones.
        let (_, c) = at("import module namespace g = 'urn:m';\n$|", false, &lib(), None);
        assert_eq!(labels(&c), ["$g:limit"]);
        // Naming a new variable offers nothing.
        assert!(at("for $|", true, &[], None).1.is_none());
        assert!(at("declare variable $|", true, &[], None).1.is_none());
    }

    #[test]
    fn functions_come_with_their_signatures_and_imports_with_their_prefix() {
        let (_, c) = at("import module namespace g = 'urn:m';\ndeclare function local:twice($n) { $n * 2 };\nlocal:t|", false, &lib(), None);
        let c = c.expect("offered");
        let first = c.items.first().expect("an item");
        assert_eq!(
            (first.label.as_str(), first.detail.as_str(), first.insert.as_str(), first.cursor),
            ("local:twice", "local:twice($n)", "local:twice()", 12)
        );
        let (_, c) = at("import module namespace g = 'urn:m';\ng:|", false, &lib(), None);
        assert_eq!(labels(&c), ["g:greet"]);
        let greet = c.as_ref().and_then(|c| c.items.first()).expect("greet");
        assert_eq!(greet.detail, "g:greet($who as xs:string) as xs:string");
        assert!(greet.info.contains("lib.xqm"));
        // Built-ins: the signature and what it does; fn: too; a ( already there is not written again.
        let (_, c) = at("substring-b|", false, &[], None);
        let item = c.as_ref().and_then(|c| c.items.first()).expect("substring-before");
        assert_eq!((item.detail.as_str(), item.info.is_empty()), ("substring-before($arg1, $arg2, $collation?)", false));
        let (_, c) = at("fn:upper|", false, &[], None);
        assert_eq!(labels(&c), ["fn:upper-case"]);
        let (_, c) = at("map:s|($m)", false, &[], None);
        let item = c.as_ref().and_then(|c| c.items.first()).expect("map:size");
        assert_eq!((item.label.as_str(), item.insert.as_str()), ("map:size", "map:size"));
        let (_, c) = at("math:p|", false, &[], None);
        assert_eq!(c.as_ref().and_then(|c| c.items.iter().find(|i| i.label == "math:pi")).map(|i| i.insert.as_str()), Some("math:pi()"));
    }

    #[test]
    fn keywords_fit_where_the_caret_is() {
        // At the start: the prolog.
        let (_, c) = at("|", true, &[], None);
        let l = labels(&c);
        assert!(l.contains(&"xquery version") && l.contains(&"declare function") && l.contains(&"for"), "{l:?}");
        let (_, c) = at("declare |", true, &[], None);
        assert!(labels(&c).contains(&"function") && labels(&c).contains(&"%private"));
        let (_, c) = at("import m|", false, &[], None);
        assert_eq!(labels(&c), ["module namespace"]);
        // After an operand in an open FLWOR: its clauses and the operators.
        let (_, c) = at("for $x in (1, 2) wh|", false, &[], None);
        assert_eq!(labels(&c), ["where"]);
        let (_, c) = at("for $x in (1, 2) |", true, &[], None);
        let l = labels(&c);
        assert!(l.contains(&"return") && l.contains(&"order by") && l.contains(&"and") && !l.contains(&"upper-case"), "{l:?}");
        let (_, c) = at("for $x |", true, &[], None);
        assert!(labels(&c).contains(&"in") && labels(&c).contains(&"at"));
        let (_, c) = at("if ($a) th|", false, &[], None);
        assert_eq!(labels(&c), ["then"]);
        let (_, c) = at("if ($a) then 1 el|", false, &[], None);
        assert_eq!(labels(&c), ["else"]);
        let (_, c) = at("some $x in (1,2) sa|", false, &[], None);
        assert_eq!(labels(&c), ["satisfies"]);
        // After an operator: an operand (functions, keywords), not operators.
        let (_, c) = at("1 + co|", false, &[], None);
        let l = labels(&c);
        assert!(l.contains(&"count") && l.contains(&"comment") && l.contains(&"copy") && !l.contains(&"cast as"), "{l:?}");
        let (_, c) = at("declare %|", true, &[], None);
        assert_eq!(labels(&c), ["private", "public", "updating"]);
        let (_, c) = at("declare %p|", false, &[], None);
        assert_eq!(labels(&c), ["private", "public"]);
        let (_, c) = at("declare function |", true, &[], None);
        assert_eq!(labels(&c), ["local:"]);
    }

    #[test]
    fn names_of_the_document_after_a_slash_and_an_at() {
        let names = document_names("<shop xmlns:p='urn:p'><item n='1' p:k='2'>x</item></shop>");
        assert_eq!(
            (names.elements.as_slice(), names.attributes.as_slice()),
            (&["shop".to_owned(), "item".to_owned()][..], &["n".to_owned(), "p:k".to_owned()][..])
        );
        let (_, c) = at("/shop/it|", false, &[], Some(&names));
        assert_eq!(labels(&c), ["item"]);
        let (_, c) = at("//item/@|", false, &[], Some(&names));
        assert_eq!(labels(&c), ["n", "p:k"]);
        let (_, c) = at("//item/|", true, &[], Some(&names));
        assert!(labels(&c).contains(&"text()") && labels(&c).contains(&"child::") && labels(&c).contains(&"shop"));
        let (_, c) = at("//child::|", true, &[], Some(&names));
        assert!(labels(&c).contains(&"item") && !labels(&c).contains(&"count"));
    }

    #[test]
    fn nothing_is_offered_inside_strings_comments_and_constructor_text() {
        for marked in ["'abc|'", "\"ab|", "(: co| :)", "<a>te|xt</a>", "<a b='x|'/>"] {
            assert!(at(marked, true, &[], None).1.is_none(), "{marked}");
        }
        // … but in an enclosed expression of a constructor, yes.
        let (_, c) = at("<a>{ cou| }</a>", false, &[], None);
        assert!(labels(&c).contains(&"count"));
        let (_, c) = at("let $v := 1 return <a b='{ $| }'/>", true, &[], None);
        assert_eq!(labels(&c), ["$v"]);
        // Typing without asking: nothing before a name is begun.
        assert!(at("1 + |", false, &[], None).1.is_none());
    }

    #[test]
    fn hover_says_the_signature_or_the_declaration() {
        let text = "import module namespace g = 'urn:m' at 'lib.xqm';\n\
                    declare variable $total as xs:integer := 3;\n\
                    declare function local:twice($n) { $n * 2 };\n\
                    for $i in 1 to $total return (local:twice($i), g:greet('x'), upper-case('a'), $g:limit)";
        let h = |needle: &str| {
            let offset = text.rfind(needle).expect("there") + 1;
            hover(text, offset, &lib())
        };
        let t = h("local:twice(").expect("own function");
        assert_eq!((t.title.as_str(), t.text.as_str()), ("local:twice($n)", "Declared at line 3."));
        assert_eq!(h("g:greet").map(|h| h.title), Some("g:greet($who as xs:string) as xs:string".to_owned()));
        let u = h("upper-case").expect("built-in");
        assert_eq!(u.title, "upper-case($arg)");
        assert!(!u.text.is_empty());
        assert_eq!(h("$total").map(|h| h.title), Some("declare variable $total as xs:integer := 3".to_owned()));
        assert_eq!(h("$i)").map(|h| h.text), Some("Bound at line 4.".to_owned()));
        assert_eq!(h("$n *").map(|h| h.text), Some("A parameter of local:twice.".to_owned()));
        assert_eq!(h("$g:limit").map(|h| h.title), Some("declare variable $m:limit := 10".to_owned()));
        assert!(hover(text, 0, &lib()).is_none(), "a keyword");
    }

    #[test]
    fn definitions_are_found_here_and_in_the_imported_module() {
        let main = "import module namespace g = 'urn:m' at 'lib.xqm';\n\
                    declare function local:f($a) { $a };\n\
                    declare function local:f($a, $b) { $b };\n\
                    let $x := 1 return (local:f($x, 2), g:greet('y'), g:hidden(), local:f#1, $g:limit)";
        let modules = MemoryModules {
            modules: vec![ModuleSource { location: "/q/lib.xqm".into(), text: LIB.into() }],
            by_namespace: Vec::new(),
            resources: Vec::new(),
        };
        let find = |needle: &str| {
            let offset = main.rfind(needle).expect("there") + 1;
            definition_with(main, "/q/main.xq", offset, &modules).expect("no error")
        };
        let two = find("local:f($x").expect("found");
        assert_eq!((two.location.as_str(), two.selected.as_str(), two.line), ("/q/main.xq", "local:f", 2), "the one with two parameters");
        assert_eq!(find("local:f#1").map(|d| d.line), Some(1));
        let x = find("$x,").expect("the let");
        assert_eq!((x.selected.as_str(), x.line, x.kind), ("$x", 3, DefinitionKind::Variable));
        let greet = find("g:greet").expect("in the module");
        assert_eq!((greet.location.as_str(), greet.selected.as_str(), greet.line), ("/q/lib.xqm", "m:greet", 3));
        assert_eq!(find("$g:limit").map(|d| d.selected), Some("$m:limit".to_owned()));
        assert!(find("g:hidden").is_none(), "a private function is not the importer's");
        assert!(definition_with(main, "", 0, &modules).expect("ok").is_none());
        assert!(definition_with("é", "", 1, &modules).is_err(), "inside a character");
    }

    #[test]
    fn read_imports_reads_the_modules_with_a_prefix() {
        let modules = MemoryModules {
            modules: vec![ModuleSource { location: "/q/lib.xqm".into(), text: LIB.into() }],
            by_namespace: Vec::new(),
            resources: Vec::new(),
        };
        let text = "import module namespace g = 'urn:m' at 'lib.xqm'; import module namespace n = 'urn:none' at 'none.xqm'; 1";
        let read = read_imports(text, "/q/main.xq", &modules);
        assert_eq!(read.iter().map(|m| (m.prefix.as_str(), m.location.as_str())).collect::<Vec<_>>(), [("g", "/q/lib.xqm")]);
        assert_eq!(imports_key(text), "g=urn:m at lib.xqm;n=urn:none at none.xqm");
    }

    #[test]
    fn a_binding_is_in_scope_after_its_input_and_hides_a_global() {
        // Not inside its own input or initializer.
        assert!(labels(&at("for $x in (1, $|)", true, &[], None).1).is_empty());
        assert!(labels(&at("let $a := 1 + $|", true, &[], None).1).is_empty());
        assert_eq!(labels(&at("let $a := 1, $b := $|", true, &[], None).1), ["$a"]);
        assert_eq!(labels(&at("for $x in 1 to 3 where $|", true, &[], None).1), ["$x"]);
        assert_eq!(labels(&at("for $x in 1 to 3 count $c return $|", true, &[], None).1), ["$c", "$x"]);
        // A parameter or a let of the same name hides the global, for hover and Go to Definition.
        let text = "declare variable $x := 1;\ndeclare function local:f($x) { $x };\nlet $x := 2 return $x";
        let in_body = text.find("{ $x").expect("there") + 3;
        let last = text.rfind("$x").expect("there") + 1;
        assert_eq!(hover(text, in_body, &[]).map(|h| h.text), Some("A parameter of local:f.".to_owned()));
        assert_eq!(hover(text, last, &[]).map(|h| h.text), Some("Bound at line 3.".to_owned()));
        let memory = MemoryModules { modules: Vec::new(), by_namespace: Vec::new(), resources: Vec::new() };
        let param = definition_with(text, "", in_body, &memory).expect("ok").expect("found");
        assert_eq!((param.line, param.start), (1, text.find("($x)").expect("there") + 1), "the parameter, not the global");
        let bound = definition_with(text, "", last, &memory).expect("ok").expect("found");
        assert_eq!(bound.line, 2);
        // The global itself is still the global.
        let global = text.find("$x").expect("there") + 1;
        assert_eq!(hover(text, global, &[]).map(|h| h.title), Some("declare variable $x := 1".to_owned()));
    }

    #[test]
    fn after_a_multiplication_an_operand_is_offered() {
        let (_, c) = at("2 * co|", false, &[], None);
        assert!(labels(&c).contains(&"count"), "{:?}", labels(&c));
    }

    #[test]
    fn go_to_definition_reads_no_more_imports_than_completion_does() {
        let lib = ModuleSource { location: "/q/far.xqm".into(), text: "module namespace m = 'urn:m'; declare function m:f() { 1 };".into() };
        let modules = MemoryModules { modules: vec![lib], by_namespace: Vec::new(), resources: Vec::new() };
        let mut text = String::new();
        for n in 0..MAX_IMPORTED {
            text.push_str(&format!("import module namespace g = 'urn:none{n}' at 'none{n}.xqm';\n"));
        }
        let call = "import module namespace g = 'urn:m' at 'far.xqm';\ng:f()";
        text.push_str(call);
        let offset = text.rfind("g:f").expect("there") + 1;
        // (Each import that is not found is an error of the resolver: the ones past the bound are never asked.)
        assert_eq!(definition_with(&text, "/q/main.xq", offset, &modules), Ok(None), "the import past the bound is not read");
        assert!(definition_with(call, "/q/main.xq", call.rfind("g:f").expect("there") + 1, &modules).expect("ok").is_some());
    }

    #[test]
    fn no_offset_of_any_text_panics() {
        let texts = [
            "declare function local:é($ä) { <a b='{$ä}'>ü{ $ä }</a> }; for $x in (1, 'ß') return local:é($x)",
            "<a>{",
            "'unterminated",
            "(: open",
            "Q{urn:x}f(",
            "declare %private(\"x\" variable $",
            "<a b=\"{ '}' }\"><![CDATA[ x ]]><!-- c --><?pi x?></a>",
            "$",
            "😀$😀:😀",
            "for $x in 1 return <a>{{ }} </b>",
        ];
        let modules = lib();
        let names = document_names("<a b='1'/>");
        let memory = MemoryModules { modules: Vec::new(), by_namespace: Vec::new(), resources: Vec::new() };
        for text in texts {
            for offset in 0..=text.len() + 1 {
                for explicit in [false, true] {
                    let _ = complete(text, offset, explicit, &modules, Some(&names));
                }
                let _ = hover(text, offset, &modules);
                let r = definition_with(text, "", offset, &memory);
                if !text.is_char_boundary(offset) {
                    assert!(r.is_err() || offset > text.len(), "{text:?} at {offset}");
                    assert!(complete(text, offset, true, &modules, None).is_none());
                }
            }
        }
    }
}
