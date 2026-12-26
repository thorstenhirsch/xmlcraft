//! Go to Definition and completion in a DTD file (`.dtd`, `.mod`, `.ent`). The place of the caret is found by reading the declaration it
//! is in, as it is typed; what is declared comes from the DTD reader (`xmlcraft-dtd`), with the modules the file brings in through
//! external parameter entities.

use std::collections::BTreeSet;
use std::ops::Range;

use xmlcraft_dtd::{Dtd, EntityValue, MAX_GROUP_DEPTH, Particle, ParticleKind, Place, ResolvingSubsetLoader, parse_dtd_file};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{is_name_char, is_name_start_char};
use xmlcraft_text::Buffer;

use crate::xsd_definition::{Definition, DefinitionKind};

/// The most items offered.
pub const MAX_ITEMS: usize = 500;
/// The most characters of an entity's value shown with it.
const MAX_SHOWN: usize = 60;
/// The most tokens kept of one declaration (more than any real one has).
const MAX_TOKENS: usize = 100_000;

/// One thing to offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtdItem {
    pub label: String,
    /// What is written in place of `replace`, and where the caret goes in it (bytes from its start).
    pub insert: String,
    pub cursor: usize,
    pub detail: String,
}

/// What is offered at a place and what it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtdCompletion {
    pub replace: Range<usize>,
    pub items: Vec<DtdItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A name (a keyword such as `#REQUIRED` too).
    Word,
    ParameterReference,
    EntityReference,
    Literal,
    Punctuation(char),
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    range: Range<usize>,
}

/// The declaration a place is in: `<!keyword` and the tokens after it that end at or before the place.
#[derive(Default)]
struct Around {
    keyword: Option<String>,
    /// Where that declaration's `<!` is.
    start: Option<usize>,
    tokens: Vec<Token>,
    /// The quote of the literal the place is in.
    literal: bool,
    comment: bool,
}

/// The length of the name (or `#keyword`) at the start of `text`.
fn word_length(text: &str) -> usize {
    let mut chars = text.char_indices();
    let Some((_, first)) = chars.next() else { return 0 };
    if !(is_name_char(first) || first == '#') {
        return 0;
    }
    chars.find(|(_, c)| !is_name_char(*c)).map_or(text.len(), |(i, _)| i)
}

/// Read `text` up to `offset` (a character boundary).
fn around(text: &str, offset: usize) -> Around {
    let text = text.get(..offset).unwrap_or(text);
    let mut around = Around::default();
    let mut at = 0;
    while let Some(rest) = text.get(at..).filter(|r| !r.is_empty()) {
        let skip_to = |end: &str, from: usize| rest.get(from..).and_then(|r| r.find(end)).map(|i| from + i + end.len());
        if rest.starts_with("<!--") {
            match skip_to("-->", 4) {
                Some(length) => at += length,
                None => {
                    around.comment = true;
                    break;
                }
            }
            continue;
        }
        if rest.starts_with("<?") {
            match skip_to("?>", 2) {
                Some(length) => at += length,
                None => {
                    around.comment = true;
                    break;
                }
            }
            continue;
        }
        if rest.starts_with("<![") {
            (around.keyword, around.start) = (None, None);
            around.tokens.clear();
            at += 3;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!") {
            let length = word_length(after);
            around.keyword = Some(after.get(..length).unwrap_or_default().to_owned());
            around.start = Some(at);
            around.tokens.clear();
            at += 2 + length;
            continue;
        }
        let Some(c) = rest.chars().next() else { break };
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        let (kind, length) = match c {
            '"' | '\'' => match after.find(c) {
                Some(end) => (Kind::Literal, end + 2),
                None => {
                    around.literal = true;
                    break;
                }
            },
            '%' | '&' => {
                let name = word_length(after);
                if name == 0 {
                    (Kind::Punctuation(c), 1)
                } else {
                    let closed = after.get(name..).is_some_and(|r| r.starts_with(';'));
                    let kind = if c == '%' { Kind::ParameterReference } else { Kind::EntityReference };
                    (kind, 1 + name + usize::from(closed))
                }
            }
            '>' => {
                (around.keyword, around.start) = (None, None);
                around.tokens.clear();
                at += 1;
                continue;
            }
            '(' | ')' | '|' | ',' | '?' | '*' | '+' | '[' | ']' => (Kind::Punctuation(c), 1),
            _ => match word_length(rest) {
                0 => {
                    at += c.len_utf8();
                    continue;
                }
                length => (Kind::Word, length),
            },
        };
        if around.tokens.len() < MAX_TOKENS {
            around.tokens.push(Token { kind, range: at..at + length });
        }
        at += length;
    }
    around
}

/// What a name refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Named {
    Element,
    ParameterEntity,
    Entity,
    Notation,
}

/// What may be written after the tokens of a declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    /// The name of the element being declared.
    DeclaredElement,
    /// `EMPTY`, `ANY` or a group.
    Content,
    /// A name in a content model; `mixed` when `#PCDATA` may come.
    Particle {
        mixed: bool,
    },
    /// The element an `<!ATTLIST>` is for.
    AttlistElement,
    AttributeType,
    NotationName,
    AttributeDefault,
    ExternalKeyword,
    Nothing,
}

/// What may come next in a declaration: `tokens` are those before the place.
fn expected(keyword: &str, tokens: &[Token], text: &str) -> Expected {
    let word = |t: &Token| text.get(t.range.clone()).unwrap_or_default();
    match keyword {
        "ELEMENT" => match tokens.len() {
            0 => Expected::DeclaredElement,
            1 => Expected::Content,
            n => match tokens.last().map(|t| t.kind) {
                Some(Kind::Punctuation('(')) => Expected::Particle { mixed: n == 2 },
                Some(Kind::Punctuation('|' | ',')) => Expected::Particle { mixed: false },
                _ => Expected::Nothing,
            },
        },
        "ATTLIST" => {
            if tokens.is_empty() {
                return Expected::AttlistElement;
            }
            // Name, type, default, name, …
            let mut state = 0u8;
            let (mut depth, mut notation) = (0usize, false);
            for token in tokens.iter().skip(1) {
                match token.kind {
                    Kind::Punctuation('(') => depth = depth.saturating_add(1),
                    Kind::Punctuation(')') => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            (state, notation) = (2, false);
                        }
                    }
                    _ if depth > 0 => {}
                    Kind::Word => match (state, word(token)) {
                        (0, _) => state = 1,
                        (1, "NOTATION") => notation = true,
                        (1, _) => state = 2,
                        (_, "#FIXED") => state = 3,
                        (2, "#REQUIRED" | "#IMPLIED") => state = 0,
                        _ => return Expected::Nothing,
                    },
                    Kind::Literal if state >= 2 => state = 0,
                    // What a parameter entity stands for is not known here.
                    Kind::ParameterReference => return Expected::Nothing,
                    _ => {}
                }
            }
            match state {
                _ if depth > 0 => {
                    if notation && matches!(tokens.last().map(|t| t.kind), Some(Kind::Punctuation('(' | '|'))) {
                        Expected::NotationName
                    } else {
                        Expected::Nothing
                    }
                }
                1 if !notation => Expected::AttributeType,
                2 => Expected::AttributeDefault,
                _ => Expected::Nothing,
            }
        }
        "ENTITY" => {
            if tokens.last().is_some_and(|t| word(t) == "NDATA") {
                return Expected::NotationName;
            }
            // `name` or `% name` come before the keyword of an external identifier.
            let parameter = matches!(tokens.first().map(|t| t.kind), Some(Kind::Punctuation('%')));
            if tokens.len() == if parameter { 2 } else { 1 } { Expected::ExternalKeyword } else { Expected::Nothing }
        }
        "NOTATION" => {
            if tokens.len() == 1 {
                Expected::ExternalKeyword
            } else {
                Expected::Nothing
            }
        }
        _ => Expected::Nothing,
    }
}

/// The name around `offset` of `text`, and where it is.
fn word_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let before = text.get(..offset)?;
    let start = offset - before.chars().rev().take_while(|c| is_name_char(*c) || *c == '#').map(char::len_utf8).sum::<usize>();
    let end = offset + text.get(offset..)?.chars().take_while(|c| is_name_char(*c)).map(char::len_utf8).sum::<usize>();
    (start < end).then_some(start..end)
}

/// Whether the name at `offset` of `text` (which starts at a declaration, or before the first) is the one being declared there.
pub(crate) fn declares(text: &str, offset: usize, named: Named) -> bool {
    let around = around(text, offset);
    let keyword = around.keyword.as_deref();
    match (named, around.tokens.as_slice()) {
        (Named::Element, []) => keyword == Some("ELEMENT"),
        (Named::Entity, []) => keyword == Some("ENTITY"),
        (Named::ParameterEntity, [marker]) => keyword == Some("ENTITY") && marker.kind == Kind::Punctuation('%'),
        (Named::Notation, []) => keyword == Some("NOTATION"),
        _ => false,
    }
}

/// What the name at `offset` refers to.
pub(crate) fn reference_at(text: &str, offset: usize) -> Option<(Named, Range<usize>)> {
    let word = word_at(text, offset)?;
    if !text.get(word.clone())?.starts_with(is_name_start_char) {
        return None;
    }
    let before = text.get(..word.start)?.chars().next_back();
    let around = around(text, word.start);
    if around.comment {
        return None;
    }
    match before {
        Some('%') => return Some((Named::ParameterEntity, word)),
        Some('&') => return Some((Named::Entity, word)),
        _ if around.literal => return None,
        _ => {}
    }
    let keyword = around.keyword.as_deref()?;
    // The punctuation right before the word is in the tokens; `%` at the end of them would be a declaration's marker.
    let kind = match expected(keyword, &around.tokens, text) {
        Expected::DeclaredElement | Expected::AttlistElement | Expected::Particle { .. } => Named::Element,
        Expected::NotationName => Named::Notation,
        _ => match (keyword, around.tokens.as_slice()) {
            // The name being declared is its own definition.
            ("ENTITY", []) => Named::Entity,
            ("ENTITY", [marker]) if marker.kind == Kind::Punctuation('%') => Named::ParameterEntity,
            ("NOTATION", []) => Named::Notation,
            _ => return None,
        },
    };
    Some((kind, word))
}

/// Where the name `name` is in the declaration at `range` of `text`: the first time it is written there as a whole word.
pub(crate) fn name_in(text: &str, range: Range<usize>, name: &str) -> Range<usize> {
    let declaration = text.get(range.clone()).unwrap_or_default();
    let mut from = 0;
    while let Some(found) = declaration.get(from..).and_then(|d| d.find(name)) {
        let start = from + found;
        let end = start + name.len();
        let before = declaration.get(..start).and_then(|d| d.chars().next_back());
        let after = declaration.get(end..).and_then(|d| d.chars().next());
        if !before.is_some_and(is_name_char) && !after.is_some_and(is_name_char) {
            return range.start + start..range.start + end;
        }
        from = end;
    }
    range.start..range.start
}

/// Where the name under `offset` in the DTD file `text` (at `location`) is declared. The modules it brings in are read with `resolver`.
pub fn definition(text: &str, location: &str, offset: usize, resolver: &Resolver) -> Result<Option<Definition>, String> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES {
        return Err("the text is too large to analyse".to_owned());
    }
    let Some((named, word)) = text.is_char_boundary(offset).then(|| reference_at(text, offset)).flatten() else { return Ok(None) };
    let name = text.get(word).unwrap_or_default();
    let mut loader = ResolvingSubsetLoader::new(resolver);
    let parsed = parse_dtd_file(text, location, &mut loader);
    let dtd = &parsed.dtd;
    let (kind, place): (_, Option<&Place>) = match named {
        Named::Element => (DefinitionKind::Element, dtd.element(name).map(|d| &d.place)),
        Named::ParameterEntity => (DefinitionKind::Entity, dtd.parameter_entity(name).map(|d| &d.place)),
        Named::Entity => (DefinitionKind::Entity, dtd.general_entity(name).map(|d| &d.place)),
        Named::Notation => (DefinitionKind::Notation, dtd.notations.iter().find(|n| n.name == name).map(|d| &d.place)),
    };
    let Some(place) = place else { return Ok(None) };
    // Source 1 is the file itself.
    let found_in = if place.source <= 1 { location.to_owned() } else { parsed.sources.get(place.source).cloned().unwrap_or_default() };
    let defined_in = if place.source <= 1 { Some(text) } else { loader.texts().iter().find(|(l, _)| *l == found_in).map(|(_, t)| t.as_str()) };
    let Some(defined_in) = defined_in.filter(|t| place.range.end <= t.len()) else {
        return Err(format!("the definition is in {found_in}, whose text could not be placed"));
    };
    let span = name_in(defined_in, place.range.clone(), name);
    let buffer = Buffer::from_text(defined_in);
    let (from, to) = (buffer.position(span.start), buffer.position(span.end));
    Ok(Some(Definition {
        kind,
        name: name.to_owned(),
        selected: defined_in.get(span.clone()).unwrap_or_default().to_owned(),
        location: found_in,
        start: span.start,
        end: span.end,
        line: from.line,
        column: from.col,
        end_line: to.line,
        end_column: to.col,
    }))
}

/// The most bytes of a declaration with its parameter entity references replaced.
const MAX_EXPANDED: usize = 64 * 1024;

/// `declaration` with each reference to an internal parameter entity replaced by what it stands for, with a space on each side
/// (XML 1.0 §4.4.8). References that are not declared here stay. None when the result would be too long.
fn expand(declaration: &str, dtd: &Dtd) -> Option<String> {
    let mut out = String::new();
    let mut rest = declaration;
    while let Some(at) = rest.find('%') {
        let (before, from) = rest.split_at_checked(at)?;
        out.push_str(before);
        let after = from.get(1..)?;
        let length = word_length(after);
        let name = after.get(..length)?;
        let value =
            (length > 0 && after.get(length..).is_some_and(|r| r.starts_with(';'))).then(|| dtd.parameter_entity(name)).flatten().and_then(|e| {
                match &e.value {
                    EntityValue::Internal(value) => Some(value),
                    EntityValue::External(_) => None,
                }
            });
        match value {
            Some(value) => {
                out.push(' ');
                out.push_str(value);
                out.push(' ');
                rest = after.get(length + 1..)?;
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
        if out.len() > MAX_EXPANDED {
            return None;
        }
    }
    out.push_str(rest);
    (out.len() <= MAX_EXPANDED).then_some(out)
}

fn referenced_elements<'a>(particle: &'a Particle, depth: usize, out: &mut BTreeSet<&'a str>) {
    if depth > MAX_GROUP_DEPTH {
        return;
    }
    match &particle.kind {
        ParticleKind::Name(name) => {
            out.insert(name);
        }
        ParticleKind::Choice(particles) | ParticleKind::Sequence(particles) => {
            particles.iter().for_each(|p| referenced_elements(p, depth + 1, out));
        }
    }
}

fn shown(value: &EntityValue) -> String {
    let text = match value {
        EntityValue::Internal(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
        EntityValue::External(id) => id.system.clone().or_else(|| id.public.clone()).unwrap_or_default(),
    };
    match text.char_indices().nth(MAX_SHOWN) {
        Some((at, _)) => format!("{}…", text.get(..at).unwrap_or_default()),
        None => text,
    }
}

fn plain(label: &str, detail: &str) -> DtdItem {
    DtdItem { label: label.to_owned(), insert: label.to_owned(), cursor: label.len(), detail: detail.to_owned() }
}

/// The elements of the DTD: those declared, or with `missing`, those that are named and not declared yet.
fn elements(dtd: &Dtd, missing: bool) -> Vec<DtdItem> {
    let declared: BTreeSet<&str> = dtd.elements.iter().map(|e| e.name.as_str()).collect();
    let mut named: BTreeSet<&str> = dtd.attlists.iter().map(|a| a.element.as_str()).collect();
    for element in &dtd.elements {
        match &element.spec {
            xmlcraft_dtd::ContentSpec::Children(particle) => referenced_elements(particle, 0, &mut named),
            xmlcraft_dtd::ContentSpec::Mixed(names) => named.extend(names.iter().map(String::as_str)),
            xmlcraft_dtd::ContentSpec::Empty | xmlcraft_dtd::ContentSpec::Any => {}
        }
    }
    let undeclared = named.difference(&declared).map(|name| plain(name, "not declared yet"));
    if missing {
        return undeclared.collect();
    }
    declared.iter().map(|name| plain(name, "element")).chain(undeclared).collect()
}

/// What may be written at `offset` of the DTD file `text` (at `location`): none when nothing is to be offered there. Without `explicit`
/// (a person did not ask) only a name that is being typed, or a reference just begun, is completed. The modules the file brings in are
/// read with `resolver`, from this computer only.
pub fn complete(text: &str, location: &str, offset: usize, explicit: bool, resolver: &Resolver) -> Option<DtdCompletion> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES || !text.is_char_boundary(offset) {
        return None;
    }
    let before = text.get(..offset)?;
    let typed: usize = before.chars().rev().take_while(|c| is_name_char(*c) || *c == '#').map(char::len_utf8).sum();
    let start = offset - typed;
    let previous = text.get(..start)?.chars().next_back();
    let reference = matches!(previous, Some('%' | '&')) && !text.get(..start)?.ends_with("% ");
    // `<!` begins a declaration.
    let opening = text.get(..start)?.ends_with("<!");
    if !(explicit || typed > 0 || reference) {
        return None;
    }
    let state = around(text, if reference { start - 1 } else { start });
    if state.comment {
        return None;
    }
    let parsed = std::cell::OnceCell::new();
    let dtd = || {
        parsed.get_or_init(|| {
            // The declaration being typed is left out: half-written, it would hide the one after it.
            let without = state.start.and_then(|from| {
                let next = text.get(offset..)?.find("<!").map_or(text.len(), |i| offset + i);
                Some(format!("{}{}", text.get(..from)?, text.get(next..)?))
            });
            let mut loader = ResolvingSubsetLoader::new(resolver).local_only();
            parse_dtd_file(without.as_deref().unwrap_or(text), location, &mut loader).dtd
        })
    };
    let mut items: Vec<DtdItem> = if opening {
        ["ELEMENT", "ATTLIST", "ENTITY", "NOTATION"].iter().map(|k| plain(k, "declaration")).collect()
    } else if reference {
        let closed = text.get(offset..).is_some_and(|r| r.starts_with(';'));
        let dtd = dtd();
        let entities = if previous == Some('%') { &dtd.parameter_entities } else { &dtd.general_entities };
        if previous == Some('&') && !(state.literal && state.keyword.is_some()) {
            return None;
        }
        let mut seen = BTreeSet::new();
        entities
            .iter()
            .filter(|e| e.notation.is_none() && seen.insert(e.name.as_str()))
            .map(|e| {
                let insert = if closed { e.name.clone() } else { format!("{};", e.name) };
                DtdItem { label: e.name.clone(), cursor: insert.len(), insert, detail: shown(&e.value) }
            })
            .collect()
    } else if state.literal {
        return None;
    } else {
        // What a parameter entity stands for counts as written there: the declaration is read again with the references replaced.
        let written =
            state.tokens.iter().any(|t| t.kind == Kind::ParameterReference).then(|| expand(text.get(state.start?..start)?, dtd())).flatten();
        let again = written.as_deref().map(|w| around(w, w.len()));
        let (keyword, tokens, source) = match (&again, &written) {
            (Some(again), Some(written)) => (again.keyword.as_deref(), &again.tokens, written.as_str()),
            _ => (state.keyword.as_deref(), &state.tokens, text),
        };
        match expected(keyword?, tokens, source) {
            Expected::DeclaredElement => elements(dtd(), true),
            Expected::AttlistElement => elements(dtd(), false),
            Expected::Particle { mixed } => {
                let pcdata = mixed.then(|| plain("#PCDATA", "character data"));
                pcdata.into_iter().chain(elements(dtd(), false)).collect()
            }
            Expected::Content => {
                vec![plain("EMPTY", "no content"), plain("ANY", "any content"), plain("(#PCDATA)", "character data")]
            }
            Expected::AttributeType => ["CDATA", "ID", "IDREF", "IDREFS", "NMTOKEN", "NMTOKENS", "ENTITY", "ENTITIES", "NOTATION"]
                .iter()
                .map(|t| plain(t, "attribute type"))
                .collect(),
            Expected::AttributeDefault => ["#REQUIRED", "#IMPLIED", "#FIXED"].iter().map(|d| plain(d, "attribute default")).collect(),
            Expected::NotationName => {
                let dtd = dtd();
                let names: BTreeSet<&str> = dtd.notations.iter().map(|n| n.name.as_str()).collect();
                names.into_iter().map(|n| plain(n, "notation")).collect()
            }
            Expected::ExternalKeyword => ["SYSTEM", "PUBLIC"].iter().map(|k| plain(k, "external identifier")).collect(),
            Expected::Nothing => return None,
        }
    };
    // Keep what fits what is typed.
    let partial = text.get(start..offset)?.to_lowercase();
    items.retain(|i| i.label.to_lowercase().contains(&partial) && i.label != text.get(start..offset).unwrap_or_default());
    items.sort_by_key(|i| !i.label.to_lowercase().starts_with(&partial));
    items.truncate(MAX_ITEMS);
    (!items.is_empty()).then_some(DtdCompletion { replace: start..offset, items })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use xmlcraft_resolve::{Buffers, Environment, FileAccess, FixedClock, Policy};

    use super::*;

    struct Files(HashMap<String, Vec<u8>>);

    impl FileAccess for Files {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    struct NoBuffers;

    impl Buffers for NoBuffers {
        fn text(&self, _: &str) -> Option<Arc<str>> {
            None
        }
    }

    pub(crate) fn resolver(files: &[(&str, &str)]) -> Resolver {
        let files = files.iter().map(|(n, t)| (n.to_string(), t.as_bytes().to_vec())).collect();
        let env =
            Environment { buffers: Arc::new(NoBuffers), files: Arc::new(Files(files)), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
    }

    const DTD: &str = "<!ENTITY % inline \"em | strong\">\n\
                       <!ENTITY % common SYSTEM \"common.mod\">\n\
                       %common;\n\
                       <!ENTITY name \"XmlCraft\">\n\
                       <!NOTATION png PUBLIC \"image/png\">\n\
                       <!ENTITY logo SYSTEM \"logo.png\" NDATA png>\n\
                       <!ELEMENT doc (title, para*)>\n\
                       <!ELEMENT para (#PCDATA | %inline;)*>\n\
                       <!ATTLIST para id ID #IMPLIED kind NOTATION (png) #IMPLIED title CDATA \"&name;\">\n\
                       <!ELEMENT title (#PCDATA)>\n";
    const COMMON: &str = "<!ELEMENT em (#PCDATA)>\n<!ELEMENT strong (#PCDATA)>\n";

    /// The kind, the selected text, the line and the file of what `marked` (the caret at `¦`) names.
    fn found(marked: &str) -> Option<(DefinitionKind, String, usize, String)> {
        let offset = marked.find('¦').expect("a marker");
        let text = marked.replacen('¦', "", 1);
        let resolver = resolver(&[("/w/common.mod", COMMON)]);
        definition(&text, "/w/doc.dtd", offset, &resolver).expect("runs").map(|d| (d.kind, d.selected, d.line, d.location))
    }

    fn marked(before: &str, after: &str) -> String {
        DTD.replacen(&format!("{before}{after}"), &format!("{before}¦{after}"), 1)
    }

    #[test]
    fn a_name_is_followed_to_its_declaration_also_in_a_module() {
        let here = "/w/doc.dtd".to_owned();
        assert_eq!(found(&marked("(tit", "le, para")), Some((DefinitionKind::Element, "title".to_owned(), 9, here.clone())));
        assert_eq!(found(&marked("title, pa", "ra*")), Some((DefinitionKind::Element, "para".to_owned(), 7, here.clone())));
        assert_eq!(found(&marked("<!ATTLIST pa", "ra id")), Some((DefinitionKind::Element, "para".to_owned(), 7, here.clone())));
        assert_eq!(found(&marked("| %inl", "ine;")), Some((DefinitionKind::Entity, "inline".to_owned(), 0, here.clone())));
        assert_eq!(found(&marked("%comm", "on;\n")), Some((DefinitionKind::Entity, "common".to_owned(), 1, here.clone())));
        assert_eq!(found(&marked("\"&na", "me;")), Some((DefinitionKind::Entity, "name".to_owned(), 3, here.clone())));
        assert_eq!(found(&marked("NDATA p", "ng>")), Some((DefinitionKind::Notation, "png".to_owned(), 4, here.clone())));
        assert_eq!(found(&marked("NOTATION (p", "ng)")), Some((DefinitionKind::Notation, "png".to_owned(), 4, here)));
        // Declared in the module a parameter entity brings in.
        let text = "<!ENTITY % common SYSTEM \"common.mod\">\n%common;\n<!ELEMENT p (str¦ong)>";
        assert_eq!(found(text), Some((DefinitionKind::Element, "strong".to_owned(), 1, "/w/common.mod".to_owned())));
        // Keywords, comments, literals and unknown names lead nowhere.
        assert_eq!(found(&marked("(#PCD", "ATA | %")), None);
        assert_eq!(found(&marked("id I", "D #")), None);
        assert_eq!(found("<!-- <!ELEMENT p (a¦)> --><!ELEMENT a EMPTY>"), None);
        assert_eq!(found("<!ENTITY e \"a¦\"><!ELEMENT a EMPTY>"), None);
        assert_eq!(found("<!ELEMENT p (miss¦ing)>"), None);
        assert_eq!(found("<!ELEMENT p EMP¦TY>"), None);
    }

    /// What is offered at `¦`, and what it replaces.
    fn offered(marked: &str, explicit: bool) -> Option<(Vec<String>, String)> {
        let offset = marked.find('¦').expect("a marker");
        let text = marked.replacen('¦', "", 1);
        let resolver = resolver(&[("/w/common.mod", COMMON)]);
        complete(&text, "/w/doc.dtd", offset, explicit, &resolver)
            .map(|c| (c.items.into_iter().map(|i| i.insert).collect(), text[c.replace].to_owned()))
    }

    #[test]
    fn what_may_be_written_depends_on_the_place_in_the_declaration() {
        let declared = "<!ENTITY % common SYSTEM \"common.mod\">\n%common;\n<!ELEMENT doc (title, para)>\n<!NOTATION png SYSTEM \"p\">\n";
        let at = |tail: &str, explicit: bool| offered(&format!("{declared}{tail}"), explicit).map(|(items, _)| items.join(" "));
        assert_eq!(at("<!ELEMENT p (st¦", false).as_deref(), Some("strong"));
        // The declaration being typed does not hide the one after it, and the names still to be declared come with the declared ones.
        assert_eq!(
            offered(&format!("{declared}<!ELEMENT x (¦\n<!ELEMENT z EMPTY>"), true).map(|(i, _)| i.join(" ")).as_deref(),
            Some("#PCDATA doc em strong z para title")
        );
        assert_eq!(at("<!ELEMENT ¦", true).as_deref(), Some("para title"));
        assert_eq!(at("<!ATTLIST d¦", false).as_deref(), Some("doc"));
        assert_eq!(at("<!ELEMENT p E¦", false).as_deref(), Some("EMPTY"));
        assert_eq!(at("<!ATTLIST doc a ID¦", false).as_deref(), Some("IDREF IDREFS"));
        assert_eq!(at("<!ATTLIST doc a CDATA #¦", false).as_deref(), Some("#REQUIRED #IMPLIED #FIXED"));
        assert_eq!(at("<!ATTLIST doc a (x|y) \"x\" b N¦", false).as_deref(), Some("NMTOKEN NMTOKENS NOTATION ENTITY ENTITIES"));
        assert_eq!(at("<!ATTLIST doc a NOTATION (¦", true).as_deref(), Some("png"));
        assert_eq!(at("<!ENTITY e SYSTEM \"f\" NDATA p¦", false).as_deref(), Some("png"));
        assert_eq!(at("<!ENTITY e S¦", false).as_deref(), Some("SYSTEM"));
        assert_eq!(at("<!EL¦", false).as_deref(), Some("ELEMENT"));
        // A reference: the parameter entities after `%`, the general ones after `&` in a literal.
        assert_eq!(offered(&format!("{declared}%¦"), false), Some((vec!["common;".to_owned()], String::new())));
        assert_eq!(offered(&format!("{declared}%com¦;"), false), Some((vec!["common".to_owned()], "com".to_owned())));
        assert_eq!(at("<!ENTITY a \"1\">\n<!ENTITY b \"&¦", false).as_deref(), Some("a;"));
        // Nothing where a new name is written, in a comment, or unasked between things.
        for tail in ["<!ENTITY % n¦", "<!ENTITY % ¦", "<!ATTLIST doc na¦", "<!-- st¦", "<!ELEMENT p (¦", "<!ELEMENT p ¦", "x &¦"] {
            assert_eq!(at(tail, false), None, "{tail}");
        }
        for text in ["", "<", "<!", "<!ELEMENT é (é", "%", "&", "<![ %x; [ <!ELEMENT a (b)> ]]>"] {
            for offset in 0..=text.len() {
                let resolver = resolver(&[]);
                let _ = complete(text, "", offset, true, &resolver);
                let _ = definition(text, "", offset, &resolver);
            }
        }
    }

    #[test]
    fn what_a_parameter_entity_stands_for_counts_in_a_declaration() {
        let text = "<!ENTITY % needs \"id ID #REQUIRED\">\n<!ELEMENT a EMPTY>\n<!ATTLIST a %needs; kind ";
        let found = complete(text, "", text.len(), true, &resolver(&[])).expect("offers");
        assert!(found.items.iter().any(|i| i.label == "CDATA"), "{:?}", found.items);
        // One that is not declared says nothing about what comes next.
        let text = "<!ATTLIST a %gone; kind ";
        assert_eq!(complete(text, "", text.len(), true, &resolver(&[])), None);
    }
}
