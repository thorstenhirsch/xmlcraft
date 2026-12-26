//! The names a DTD file declares and refers to: where the one at the caret is written in the file, renaming it everywhere there, and
//! what a tip says of it. Elements, parameter entities, general entities and notations each have names of their own, so a name is
//! followed only as the kind it is at the caret.

use std::ops::Range;

use xmlcraft_dtd::{Place, ResolvingSubsetLoader, parse_dtd_file};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{is_name_char, is_name_start_char};
use xmlcraft_text::Edit;

use crate::dtd_assist::{Named, declares, reference_at};
use crate::hover::Hover;

/// The most places of one name that are followed.
pub const MAX_OCCURRENCES: usize = 10_000;
/// The most characters of one declaration shown in a tip, the most declarations, and the most of a comment.
const MAX_DECLARATION: usize = 300;
const MAX_DECLARATIONS: usize = 6;
const MAX_COMMENT: usize = 600;

/// The name at the caret and where it is written in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrences {
    /// "element", "parameter entity", "entity" or "notation".
    pub kind: &'static str,
    pub name: String,
    /// The places, in the order of the text.
    pub ranges: Vec<Range<usize>>,
    /// Which of them are the declarations of the name.
    pub declarations: Vec<usize>,
    /// The file is longer than what was looked through, or the name is written more often than is followed.
    pub partial: bool,
}

/// Why a name cannot be renamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotOnAName,
    NotAName,
    Unchanged,
    /// This file only uses the name: renaming it here would leave it undeclared.
    DeclaredElsewhere,
    /// The new name is declared already, as the same kind of thing.
    Taken,
    /// Not all places could be followed.
    TooMany,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::NotOnAName => "the caret is not on the name of an element, an entity or a notation",
            Refusal::NotAName => "that is not a name",
            Refusal::Unchanged => "that is the name it has",
            Refusal::DeclaredElsewhere => "this file only uses the name: rename it in the file that declares it",
            Refusal::Taken => "that name is declared already",
            Refusal::TooMany => "the name is written too often to be renamed safely",
        })
    }
}

fn kind_name(named: Named) -> &'static str {
    match named {
        Named::Element => "element",
        Named::ParameterEntity => "parameter entity",
        Named::Entity => "entity",
        Named::Notation => "notation",
    }
}

/// Where each declaration begins: each `<!` that is not in a comment, a processing instruction or a literal.
fn declaration_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut inside = false;
    let mut at = 0;
    while let Some(rest) = text.get(at..).filter(|r| !r.is_empty()) {
        let skip = |end: &str, from: usize| rest.get(from..).and_then(|r| r.find(end)).map_or(rest.len(), |i| from + i + end.len());
        if rest.starts_with("<!--") {
            at += skip("-->", 4);
        } else if rest.starts_with("<?") {
            at += skip("?>", 2);
        } else if rest.starts_with("<![") {
            inside = false;
            at += 3;
        } else if rest.starts_with("<!") {
            starts.push(at);
            inside = true;
            at += 2;
        } else {
            let Some(c) = rest.chars().next() else { break };
            match c {
                '"' | '\'' if inside => at += skip(if c == '"' { "\"" } else { "'" }, 1),
                '>' => {
                    inside = false;
                    at += 1;
                }
                _ => at += c.len_utf8(),
            }
        }
    }
    starts
}

/// The places `name` is written as the kind `named`.
fn places(text: &str, named: Named, name: &str) -> (Vec<Range<usize>>, Vec<usize>, bool) {
    let starts = declaration_starts(text);
    let (mut ranges, mut declarations) = (Vec::new(), Vec::new());
    for (at, _) in text.match_indices(name) {
        let end = at + name.len();
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(end..).and_then(|t| t.chars().next());
        if before.is_some_and(is_name_char) || after.is_some_and(is_name_char) {
            continue;
        }
        // Read from the declaration it is in, not from the start of the file.
        let base = starts.partition_point(|start| *start <= at).checked_sub(1).and_then(|i| starts.get(i)).copied().unwrap_or(0);
        let Some(rest) = text.get(base..) else { continue };
        if reference_at(rest, at - base).is_some_and(|(kind, word)| kind == named && word == (at - base..end - base)) {
            if ranges.len() >= MAX_OCCURRENCES {
                return (ranges, declarations, true);
            }
            if declares(rest, at - base, named) {
                declarations.push(ranges.len());
            }
            ranges.push(at..end);
        }
    }
    (ranges, declarations, false)
}

/// The name at `offset` of the DTD file `text`, and where else in the file it is written.
pub fn occurrences(text: &str, offset: usize) -> Option<Occurrences> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES || !text.is_char_boundary(offset) {
        return None;
    }
    let (named, word) = reference_at(text, offset)?;
    let name = text.get(word)?.to_owned();
    let (ranges, declarations, partial) = places(text, named, &name);
    Some(Occurrences { kind: kind_name(named), name, ranges, declarations, partial })
}

/// The edits that give the name at `offset` the name `new` everywhere in the file, and what was renamed.
pub fn rename(text: &str, offset: usize, new: &str) -> Result<(Occurrences, Vec<Edit>), Refusal> {
    let found = occurrences(text, offset).ok_or(Refusal::NotOnAName)?;
    if !(new.chars().next().is_some_and(is_name_start_char) && new.chars().all(is_name_char)) {
        return Err(Refusal::NotAName);
    }
    if new == found.name {
        return Err(Refusal::Unchanged);
    }
    if found.partial {
        return Err(Refusal::TooMany);
    }
    if found.declarations.is_empty() {
        return Err(Refusal::DeclaredElsewhere);
    }
    let named = reference_at(text, offset).ok_or(Refusal::NotOnAName)?.0;
    if !places(text, named, new).1.is_empty() {
        return Err(Refusal::Taken);
    }
    let edits = found.ranges.iter().map(|range| Edit::replace(range.clone(), new)).collect();
    Ok((found, edits))
}

/// White space collapsed, and cut to `most` characters.
pub(crate) fn one_line(text: &str, most: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match joined.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", joined.get(..end).unwrap_or(&joined)),
        None => joined,
    }
}

/// The comment written right before the declaration at `start`: what DTDs document their declarations with.
pub(crate) fn comment_before(text: &str, start: usize) -> Option<String> {
    let before = text.get(..start)?.trim_end();
    let inner = before.strip_suffix("-->")?;
    let comment = inner.get(inner.rfind("<!--")? + 4..)?;
    // The lines keep their breaks; the indentation goes.
    let lines: Vec<&str> = comment.lines().map(str::trim).collect();
    let text = lines.join("\n").trim().to_owned();
    (!text.is_empty()).then(|| match text.char_indices().nth(MAX_COMMENT) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or(&text)),
        None => text,
    })
}

/// What a tip says of the name at `offset` of the DTD file `text` at `location`: the declarations of it, as written, and the
/// comment before the first. The modules the file brings in are read with `resolver`.
pub fn describe(text: &str, location: &str, offset: usize, resolver: &Resolver) -> Option<Hover> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES || !text.is_char_boundary(offset) {
        return None;
    }
    let (named, word) = reference_at(text, offset)?;
    let name = text.get(word)?;
    // (Read while the pointer rests: what is on this computer, never the web.)
    let mut loader = ResolvingSubsetLoader::new(resolver).local_only();
    let parsed = parse_dtd_file(text, location, &mut loader);
    let dtd = &parsed.dtd;
    let places: Vec<&Place> = match named {
        Named::Element => {
            dtd.element(name).map(|d| &d.place).into_iter().chain(dtd.attlists.iter().filter(|a| a.element == name).map(|a| &a.place)).collect()
        }
        Named::ParameterEntity => dtd.parameter_entity(name).map(|d| &d.place).into_iter().collect(),
        Named::Entity => dtd.general_entity(name).map(|d| &d.place).into_iter().collect(),
        Named::Notation => dtd.notations.iter().find(|n| n.name == name).map(|d| &d.place).into_iter().collect(),
    };
    let title = format!("{} {name}", kind_name(named));
    let mut tip = Hover { title, facts: Vec::new(), values: Vec::new(), more_values: false, documentation: None };
    let mut elsewhere: Vec<&str> = Vec::new();
    for place in places.iter().take(MAX_DECLARATIONS) {
        // Source 1 is the file itself.
        let written_in = if place.source <= 1 {
            Some(text)
        } else {
            let source = parsed.sources.get(place.source).map(String::as_str).unwrap_or_default();
            if !elsewhere.contains(&source) {
                elsewhere.push(source);
            }
            loader.texts().iter().find(|(l, _)| l == source).map(|(_, t)| t.as_str())
        };
        let Some(written_in) = written_in else { continue };
        let Some(declaration) = written_in.get(place.range.clone()) else { continue };
        if tip.documentation.is_none() {
            tip.documentation = comment_before(written_in, place.range.start);
        }
        tip.facts.push(one_line(declaration, MAX_DECLARATION));
    }
    if tip.facts.is_empty() {
        tip.facts.push("not declared in this DTD".to_owned());
    }
    for source in elsewhere {
        let file = source.rsplit(['/', '\\']).next().unwrap_or(source);
        tip.facts.push(format!("declared in {file}"));
    }
    Some(tip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtd_assist::tests::resolver;
    use xmlcraft_text::Buffer;

    const DTD: &str = "<!-- A shelf of books.\n     And nothing else. -->\n<!ELEMENT shelf (book | box)*>\n<!ENTITY % common \"id ID #REQUIRED\">\n\
                       <!ELEMENT book (title, note*)>\n<!ATTLIST book %common; kind (book|pamphlet) \"book\">\n<!ELEMENT title (#PCDATA)>\n\
                       <!ELEMENT note (#PCDATA | book)*>\n<!-- book is not renamed here -->\n<!ENTITY book \"a &book; of its own\">\n";

    /// The offset of the `n`th `needle`.
    fn at(needle: &str, n: usize) -> usize {
        DTD.match_indices(needle).nth(n).expect("there").0
    }

    fn renamed(offset: usize, new: &str) -> String {
        let (_, edits) = rename(DTD, offset, new).expect("renames");
        let mut buffer = Buffer::from_text(DTD);
        for edit in edits.iter().rev() {
            buffer.apply(edit).expect("applies");
        }
        buffer.text()
    }

    #[test]
    fn a_name_is_followed_as_what_it_is() {
        let element = occurrences(DTD, at("book | box", 0)).expect("a name");
        assert_eq!((element.kind, element.name.as_str(), element.ranges.len()), ("element", "book", 4), "{element:?}");
        assert_eq!(element.declarations.len(), 1);
        let new = renamed(at("book | box", 0), "tome");
        assert!(new.contains("(tome | box)*") && new.contains("<!ELEMENT tome (title, note*)>") && new.contains("<!ATTLIST tome %common;"), "{new}");
        assert!(new.contains("(#PCDATA | tome)*") && new.contains("kind (book|pamphlet) \"book\""), "a value is no element: {new}");
        assert!(new.contains("<!-- book is not renamed here -->") && new.contains("<!ENTITY book \"a &book; of its own\">"), "{new}");
        let entity = renamed(at("&book;", 0) + 1, "work");
        assert!(entity.contains("<!ENTITY work \"a &work; of its own\">") && entity.contains("<!ELEMENT book "), "{entity}");
        let parameter = renamed(at("common", 1), "ids");
        assert!(parameter.contains("<!ENTITY % ids \"id ID #REQUIRED\">") && parameter.contains("<!ATTLIST book %ids;"), "{parameter}");
    }

    #[test]
    fn what_cannot_be_renamed_says_why() {
        let refused = |offset: usize, new: &str| rename(DTD, offset, new).expect_err("refused");
        assert_eq!(refused(at("book | box", 0), "note"), Refusal::Taken);
        assert_eq!(refused(at("book | box", 0), "book"), Refusal::Unchanged);
        assert_eq!(refused(at("book | box", 0), "a b"), Refusal::NotAName);
        assert_eq!(refused(at("box", 0), "crate"), Refusal::DeclaredElsewhere);
        assert_eq!(refused(at("pamphlet", 0), "x"), Refusal::NotOnAName);
        assert_eq!(refused(at("nothing", 0), "x"), Refusal::NotOnAName);
        assert_eq!(occurrences(DTD, DTD.len() + 9), None);
        assert_eq!(occurrences("", 0), None);
    }

    #[test]
    fn the_tip_shows_the_declarations_as_written_and_the_comment_before_them() {
        let resolver = resolver(&[]);
        let tip = describe(DTD, "", at("shelf (", 0), &resolver).expect("a tip");
        assert_eq!(tip.title, "element shelf");
        assert_eq!(tip.facts, ["<!ELEMENT shelf (book | box)*>"]);
        assert_eq!(tip.documentation.as_deref(), Some("A shelf of books.\nAnd nothing else."));
        let book = describe(DTD, "", at("book | box", 0), &resolver).expect("a tip");
        assert_eq!(book.facts, ["<!ELEMENT book (title, note*)>", "<!ATTLIST book %common; kind (book|pamphlet) \"book\">"]);
        let missing = describe(DTD, "", at("box", 0), &resolver).expect("a tip");
        assert_eq!(missing.facts, ["not declared in this DTD"]);
        assert_eq!(describe(DTD, "", at("pamphlet", 0), &resolver), None);
    }
}
