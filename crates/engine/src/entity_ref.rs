//! The general entity an XML document refers to at a place: what the hover tip says of it, and where Go to Definition leads (the
//! declaration of an internal entity, the file of an external one).

use std::ops::Range;

use xmlcraft_dtd::{EntityDecl, EntityValue, LoadRequest, ResolvingSubsetLoader, SubsetLoader, read_doctype};
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{is_name_char, parse};
use xmlcraft_text::Buffer;

use crate::dtd_assist::name_in;
use crate::dtd_refs::{comment_before, one_line};
use crate::hover::{Hover, inside_comment_or_cdata};
use crate::xsd_definition::{Definition, DefinitionKind};

/// The longest entity name looked for.
const MAX_NAME: usize = 256;
/// The most characters of a value or of a file's content a tip shows.
const MAX_SHOWN: usize = 120;

/// What is known of the entity referred to at a place.
pub struct EntityAt {
    pub hover: Hover,
    pub definition: Definition,
}

/// The name of the general entity reference (`&name;`) that the byte at `offset` of `text` is part of: none for the five predefined
/// entities and character references, and none in a comment or a CDATA section.
pub fn reference_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    if offset >= bytes.len() {
        return None;
    }
    let ampersand = (offset.saturating_sub(MAX_NAME)..=offset).rev().find(|&i| bytes.get(i) == Some(&b'&'))?;
    let start = ampersand.checked_add(1)?;
    let rest = text.get(start..)?;
    let length = rest.char_indices().find(|(i, c)| !is_name_char(*c) || *i > MAX_NAME)?.0;
    let end = start.checked_add(length)?;
    if length == 0 || offset > end || bytes.get(end) != Some(&b';') {
        return None;
    }
    let name = text.get(start..end)?;
    if matches!(name, "lt" | "gt" | "amp" | "quot" | "apos") || inside_comment_or_cdata(bytes.get(..ampersand)?) {
        return None;
    }
    Some(start..end)
}

fn definition_in(text: &str, location: &str, name: &str, span: Range<usize>) -> Definition {
    let buffer = Buffer::from_text(text);
    let (from, to) = (buffer.position(span.start), buffer.position(span.end));
    Definition {
        kind: DefinitionKind::Entity,
        name: name.to_owned(),
        selected: text.get(span.clone()).unwrap_or_default().to_owned(),
        location: location.to_owned(),
        start: span.start,
        end: span.end,
        line: from.line,
        column: from.col,
        end_line: to.line,
        end_column: to.col,
    }
}

/// The start of an external entity's content, on one line, without its text declaration.
fn preview(content: &str) -> String {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let content = match content.strip_prefix("<?xml").and_then(|rest| rest.find("?>").map(|end| (rest, end))) {
        Some((rest, end)) => rest.get(end.saturating_add(2)..).unwrap_or_default(),
        None => content,
    };
    one_line(content.trim_start(), MAX_SHOWN)
}

fn file_name(location: &str) -> &str {
    location.rsplit(['/', '\\']).next().unwrap_or(location)
}

/// What is known of the entity referred to at `offset` of the document `text`, which is at `location`. None when there is no reference
/// there or the document type declaration does not declare it. With `local_only` nothing is downloaded (a tip read while the pointer
/// rests).
pub fn entity_at(text: &str, location: &str, offset: usize, resolver: &Resolver, local_only: bool) -> Option<EntityAt> {
    if text.len() > crate::analysis::MAX_ANALYSED_BYTES {
        return None;
    }
    let name = text.get(reference_at(text, offset)?)?;
    let parsed = parse(text);
    let mut loader = ResolvingSubsetLoader::new(resolver);
    if local_only {
        loader = loader.local_only();
    }
    let (read, _) = read_doctype(&parsed.syntax(), text, location, &mut loader)?;
    let declaration: &EntityDecl = read.dtd.general_entity(name)?;

    // Where it is declared: in the document (source 0) or in a part of the DTD that was read.
    let source = declaration.place.source;
    let declared_at = if source == 0 { location.to_owned() } else { read.sources.get(source)?.clone() };
    let declared_in = if source == 0 { text.to_owned() } else { loader.texts().iter().find(|(l, _)| *l == declared_at).map(|(_, t)| t.clone())? };
    let span = name_in(&declared_in, declaration.place.range.clone(), name);
    let mut definition = definition_in(&declared_in, &declared_at, name, span);
    let documentation = comment_before(&declared_in, declaration.place.range.start);

    let mut facts = Vec::new();
    match (&declaration.value, &declaration.notation) {
        (_, Some(notation)) => facts.push(format!("an unparsed entity ({notation}): it cannot be referred to in text")),
        (EntityValue::Internal(value), None) => facts.push(format!("stands for \"{}\"", one_line(value, MAX_SHOWN))),
        (EntityValue::External(id), None) => {
            let system = id.system.as_deref().unwrap_or_default();
            let base = declaration.location.as_deref().unwrap_or(location);
            match loader.load(&LoadRequest { kind: "external entity", public: id.public.as_deref(), system, base }) {
                Ok(loaded) => {
                    facts.push(format!("the content of {}", file_name(&loaded.location)));
                    facts.push(preview(&loaded.text));
                    // Go to Definition opens the file: that is what the reference stands for.
                    definition = definition_in("", &loaded.location, name, 0..0);
                }
                Err(why) => facts.push(format!("the content of {system}, which could not be read: {why}")),
            }
        }
    }
    facts.retain(|fact| !fact.is_empty());
    let hover = Hover { title: format!("entity {name}"), facts, values: Vec::new(), more_values: false, documentation };
    Some(EntityAt { hover, definition })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtd_assist::tests::resolver;

    #[test]
    fn a_reference_is_found_from_any_of_its_bytes_and_nothing_else_is_one() {
        let text = "<r a=\"&x;\">&chap-1; &amp; &#65; <!-- &x; --> <![CDATA[&x;]]> &; &y </r>";
        let at = |needle: &str, plus: usize| {
            let offset = text.find(needle).expect("there") + plus;
            reference_at(text, offset).map(|r| &text[r])
        };
        assert_eq!(at("&x;", 0), Some("x"));
        assert_eq!([at("&chap-1;", 0), at("&chap-1;", 4), at("&chap-1;", 7)], [Some("chap-1"); 3]);
        assert_eq!(at("&chap-1;", 8), None);
        for other in ["&amp;", "&#65;", "&; ", "&y "] {
            assert_eq!(at(other, 1), None, "{other}");
        }
        assert_eq!(at("<!-- &x;", 5), None);
        assert_eq!(at("CDATA[&x;", 6), None);
        assert_eq!(reference_at("&x;", 3), None);
        assert_eq!(reference_at("", 0), None);
    }

    #[test]
    fn an_internal_entity_says_what_it_stands_for_and_leads_to_its_declaration() {
        let text = "<!DOCTYPE r [\n<!-- The house. -->\n<!ENTITY co \"Acme &amp; Co\">\n<!ELEMENT r ANY>]>\n<r>&co; &no;</r>";
        let offset = text.find("&co;").expect("there") + 1;
        let found = entity_at(text, "", offset, &resolver(&[]), true).expect("declared");
        assert_eq!(found.hover.title, "entity co");
        assert_eq!(found.hover.facts, ["stands for \"Acme &amp; Co\""]);
        assert_eq!(found.hover.documentation.as_deref(), Some("The house."));
        let d = found.definition;
        assert_eq!((d.location.as_str(), &text[d.start..d.end], d.line), ("", "co", 2));
        assert!(entity_at(text, "", text.find("&no;").expect("there"), &resolver(&[]), true).is_none());
    }

    #[test]
    fn an_external_entity_shows_its_file_and_leads_to_it() {
        let text = "<!DOCTYPE r [<!ENTITY chap SYSTEM \"chap.ent\"><!ENTITY gone SYSTEM \"gone.ent\">]>\n<r>&chap;&gone;</r>";
        let files = resolver(&[("/book/chap.ent", "<?xml encoding=\"UTF-8\"?>\n<chapter>\n  One.\n</chapter>\n")]);
        let found = entity_at(text, "/book/main.xml", text.find("&chap;").expect("there"), &files, true).expect("declared");
        assert_eq!(found.hover.facts, ["the content of chap.ent", "<chapter> One. </chapter>"]);
        let d = found.definition;
        assert_eq!((d.location.as_str(), d.start, d.end), ("/book/chap.ent", 0, 0));
        // A file that cannot be read is said, and the declaration is what there is to go to.
        let found = entity_at(text, "/book/main.xml", text.find("&gone;").expect("there"), &files, true).expect("declared");
        assert!(found.hover.facts[0].starts_with("the content of gone.ent, which could not be read"), "{:?}", found.hover.facts);
        assert_eq!(&text[found.definition.start..found.definition.end], "gone");
    }
}
