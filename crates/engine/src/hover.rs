//! What a hover tip says about a name in an XML document: the element or attribute there, with its type or content, the values it
//! may have and what the schema's annotation says. The facts come from [`crate::schema_info`] (an XML Schema) or from the grammar
//! of a DTD; what the pointer is on is found from the text of the tag around it.

use xmlcraft_grammar::{AttributeDefault, AttributeType, Content, Grammar, Name, Occurs, Particle, ParticleKind};
use xmlcraft_schema_view::Info;

/// The most characters of an annotation a tip shows.
const MAX_DOCUMENTATION: usize = 600;
/// The most characters of a content model or a list of attributes.
const MAX_MODEL: usize = 300;
/// The most values listed.
const MAX_VALUES: usize = 8;
/// The furthest the `<` of a tag is looked for before the place.
const MAX_TAG: usize = 4096;
/// How deeply the groups of a content model are written out.
const MAX_DEPTH: usize = 24;

/// What a tip says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hover {
    /// `price : xs:decimal`.
    pub title: String,
    /// `occurs 1..∞`, `content: (title, author+)`.
    pub facts: Vec<String>,
    pub values: Vec<String>,
    /// There are more values than `values` lists.
    pub more_values: bool,
    pub documentation: Option<String>,
}

impl Hover {
    /// The tip as plain lines.
    pub fn text(&self) -> String {
        let mut lines = vec![self.title.clone()];
        lines.extend(self.facts.iter().cloned());
        if !self.values.is_empty() {
            let more = if self.more_values { ", …" } else { "" };
            lines.push(format!("values: {}{more}", self.values.join(", ")));
        }
        lines.extend(self.documentation.iter().cloned());
        lines.join("\n")
    }
}

/// The tag a place of a text is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagPlace<'a> {
    /// The element's name, as written.
    pub element: &'a str,
    /// The attribute whose name or value the place is on.
    pub attribute: Option<&'a str>,
}

fn ends_name(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/' | b'<' | b'"' | b'\'')
}

/// Whether the end of `before` is inside a comment or a CDATA section, which hold what looks like markup and is none.
pub(crate) fn inside_comment_or_cdata(before: &[u8]) -> bool {
    let inside = |opens: &[u8], closes: &[u8]| {
        let last = |needle: &[u8]| before.windows(needle.len()).rposition(|w| w == needle);
        last(opens).is_some_and(|start| last(closes).is_none_or(|end| end < start))
    };
    inside(b"<!--", b"-->") || inside(b"<![CDATA[", b"]]>")
}

/// The start or end tag of `text` that the byte at `offset` is in: none in text, comments, instructions and declarations.
pub fn tag_at(text: &str, offset: usize) -> Option<TagPlace<'_>> {
    let bytes = text.as_bytes();
    let here = bytes.get(..offset.checked_add(1)?)?;
    let floor = offset.saturating_sub(MAX_TAG);
    let window = here.get(floor..)?;
    if inside_comment_or_cdata(window) {
        return None;
    }
    let open = window.iter().rposition(|&b| b == b'<')?.checked_add(floor)?;
    let mut at = open.checked_add(1)?;
    if matches!(bytes.get(at), Some(b'!' | b'?')) {
        return None;
    }
    if bytes.get(at) == Some(&b'/') {
        at += 1;
    }
    let end_of_name = |from: usize| bytes.get(from..).and_then(|rest| rest.iter().position(|&b| ends_name(b))).map_or(bytes.len(), |n| from + n);
    let skip_space = |mut from: usize| {
        while bytes.get(from).is_some_and(u8::is_ascii_whitespace) {
            from += 1;
        }
        from
    };
    let name_end = end_of_name(at);
    let element = text.get(at..name_end).filter(|name| !name.is_empty())?;
    let in_element = Some(TagPlace { element, attribute: None });
    if offset < name_end {
        return in_element;
    }
    at = name_end;
    // Attribute by attribute, to the place.
    loop {
        at = skip_space(at);
        if offset < at {
            return in_element;
        }
        match bytes.get(at) {
            None => return None,
            Some(b'>') => return (offset == at).then_some(TagPlace { element, attribute: None }),
            Some(b'/') => {
                if offset == at {
                    return in_element;
                }
                at += 1;
                continue;
            }
            Some(_) => {}
        }
        let start = at;
        let attribute_end = end_of_name(at);
        if attribute_end == start {
            // A quote or `<` where a name should be: the tag is broken here.
            return None;
        }
        let attribute = text.get(start..attribute_end)?;
        at = skip_space(attribute_end);
        if bytes.get(at) == Some(&b'=') {
            at = skip_space(at + 1);
        }
        if let Some(&quote @ (b'"' | b'\'')) = bytes.get(at) {
            let close = bytes.get(at + 1..).and_then(|rest| rest.iter().position(|&b| b == quote))?;
            at = at + 1 + close + 1;
        }
        if offset < at.max(attribute_end) {
            return Some(TagPlace { element, attribute: Some(attribute) });
        }
    }
}

/// `text` cut to `most` characters, with "…" when something was left out.
fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or(text).trim_end()),
        None => text.to_owned(),
    }
}

/// The tip for what an XML Schema says about an element or attribute.
pub fn from_schema(info: &Info) -> Hover {
    let title = match &info.type_label {
        Some(of) => format!("{} : {of}", info.name),
        None => info.name.clone(),
    };
    let mut facts = Vec::new();
    if let Some(occurs) = &info.occurs {
        facts.push(if occurs.contains("..") || occurs.parse::<u32>().is_ok() { format!("occurs {occurs}") } else { occurs.clone() });
    }
    if let Some(content) = &info.content {
        facts.push(format!("content: {}", cut(content, MAX_MODEL)));
    }
    if let Some(value) = &info.default {
        facts.push(format!("default \"{}\"", cut(value, MAX_MODEL)));
    }
    if let Some(value) = &info.fixed {
        facts.push(format!("fixed \"{}\"", cut(value, MAX_MODEL)));
    }
    if !info.attributes.is_empty() {
        let list: Vec<String> = info.attributes.iter().map(|a| if a.required { format!("{} (required)", a.name) } else { a.name.clone() }).collect();
        facts.push(format!("attributes: {}", cut(&list.join(", "), MAX_MODEL)));
    }
    Hover {
        title,
        facts,
        values: info.values.iter().take(MAX_VALUES).map(|v| cut(v, 60)).collect(),
        more_values: info.more_values || info.values.len() > MAX_VALUES,
        documentation: info.documentation.as_deref().or(info.type_documentation.as_deref()).map(|d| cut(d, MAX_DOCUMENTATION)),
    }
}

/// The tip for what a DTD declares about the element or attribute of `place`; none when it declares nothing of that name.
pub fn from_dtd(grammar: &Grammar, place: TagPlace<'_>) -> Option<Hover> {
    let element = grammar.element(&Name::local(place.element))?;
    if let Some(name) = place.attribute {
        let attribute = element.attribute(&Name::local(name))?;
        let (of, values): (&str, &[String]) = match &attribute.ty {
            AttributeType::Cdata => ("CDATA", &[]),
            AttributeType::Id => ("ID", &[]),
            AttributeType::Idref => ("IDREF", &[]),
            AttributeType::Idrefs => ("IDREFS", &[]),
            AttributeType::Entity => ("ENTITY", &[]),
            AttributeType::Entities => ("ENTITIES", &[]),
            AttributeType::Nmtoken => ("NMTOKEN", &[]),
            AttributeType::Nmtokens => ("NMTOKENS", &[]),
            AttributeType::Notation(values) => ("NOTATION", values),
            AttributeType::Enumeration(values) => ("one of", values),
        };
        let fact = match &attribute.default {
            AttributeDefault::Required => "required".to_owned(),
            AttributeDefault::Implied => "optional".to_owned(),
            AttributeDefault::Fixed(v) => format!("fixed \"{}\"", cut(v, MAX_MODEL)),
            AttributeDefault::Default(v) => format!("default \"{}\"", cut(v, MAX_MODEL)),
        };
        return Some(Hover {
            title: format!("{name} : {of}"),
            facts: vec![fact],
            values: values.iter().take(MAX_VALUES).map(|v| cut(v, 60)).collect(),
            more_values: values.len() > MAX_VALUES,
            documentation: None,
        });
    }
    let content = match &element.content {
        Content::Empty => "EMPTY".to_owned(),
        Content::Any => "ANY".to_owned(),
        Content::Mixed(names) if names.is_empty() => "(#PCDATA)".to_owned(),
        Content::Mixed(names) => {
            let mut out = "(#PCDATA".to_owned();
            for name in names {
                if out.len() > MAX_MODEL * 4 {
                    break;
                }
                out.push_str(" | ");
                out.push_str(&name.local);
            }
            out + ")*"
        }
        Content::Elements(model) => {
            let mut out = String::new();
            write_particle(&model.particle, 0, &mut out);
            if out.starts_with('(') { out } else { format!("({out})") }
        }
    };
    let mut facts = vec![format!("content: {}", cut(&content, MAX_MODEL))];
    if !element.attributes.is_empty() {
        let list: Vec<String> = element
            .attributes
            .iter()
            .map(|a| if a.default == AttributeDefault::Required { format!("{} (required)", a.name) } else { a.name.to_string() })
            .collect();
        facts.push(format!("attributes: {}", cut(&list.join(", "), MAX_MODEL)));
    }
    Some(Hover { title: place.element.to_owned(), facts, ..Hover::default() })
}

/// A content model as a DTD writes it. It stops when what is written is longer than a tip shows.
fn write_particle(particle: &Particle, depth: usize, out: &mut String) {
    if depth > MAX_DEPTH || out.len() > MAX_MODEL * 4 {
        out.push('…');
        return;
    }
    match &particle.kind {
        ParticleKind::Term { term, .. } => out.push_str(&term.to_string()),
        ParticleKind::Sequence(parts) | ParticleKind::Choice(parts) => {
            let between = if matches!(particle.kind, ParticleKind::Choice(_)) { " | " } else { ", " };
            out.push('(');
            for (index, part) in parts.iter().enumerate() {
                if out.len() > MAX_MODEL * 4 {
                    out.push('…');
                    break;
                }
                if index > 0 {
                    out.push_str(between);
                }
                write_particle(part, depth + 1, out);
            }
            out.push(')');
        }
    }
    let Occurs { min, max } = particle.occurs;
    match (min, max) {
        (1, Some(1)) => {}
        (0, Some(1)) => out.push('?'),
        (0, None) => out.push('*'),
        (1, None) => out.push('+'),
        (min, max) => {
            let max = max.map_or_else(|| "∞".to_owned(), |m| m.to_string());
            out.push_str(&format!("{{{min},{max}}}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on<'a>(text: &'a str, needle: &str) -> Option<(&'a str, Option<&'a str>)> {
        tag_at(text, text.find(needle).expect("the needle")).map(|p| (p.element, p.attribute))
    }

    #[test]
    fn what_the_pointer_is_on_is_read_from_its_tag() {
        let text = "<!-- <no> --><a:book id=\"x>1\" lang='en'>text<sub /></a:book>";
        assert_eq!(on(text, "a:book"), Some(("a:book", None)));
        assert_eq!(on(text, "id="), Some(("a:book", Some("id"))));
        assert_eq!(on(text, ">1\""), Some(("a:book", Some("id"))), "a > inside a value is part of it");
        assert_eq!(on(text, "en'"), Some(("a:book", Some("lang"))));
        assert_eq!(on(text, "text"), None);
        assert_eq!(on(text, "no>"), None, "a comment is no tag");
        assert_eq!(on("<a><![CDATA[ <b> ]]><c/></a>", "b> "), None, "nor is a CDATA section");
        assert_eq!(on("<a><![CDATA[ <b> ]]><c/></a>", "c/"), Some(("c", None)));
        assert_eq!(on(text, "sub"), Some(("sub", None)));
        assert_eq!(on(text, "/a:book"), Some(("a:book", None)));
        for broken in ["<", "<a ", "<a b=\"", "<a \"x\">", "é<é é=é>é"] {
            for offset in 0..=broken.len() + 1 {
                let _ = tag_at(broken, offset);
            }
        }
    }

    #[test]
    fn a_dtd_declaration_is_written_as_the_dtd_would() {
        let doctype = "<!DOCTYPE library [<!ELEMENT library (book+, note?)><!ELEMENT book (#PCDATA)><!ELEMENT note EMPTY>\
                       <!ATTLIST book id ID #REQUIRED kind (a|b) \"a\">]>";
        let mut loader = xmlcraft_dtd::NoLoader;
        let grammar = crate::schema::read(doctype, 0, "", &mut loader).expect("a grammar");
        let tip = |element, attribute| from_dtd(&grammar, TagPlace { element, attribute }).map(|h| h.text());
        assert_eq!(tip("library", None).as_deref(), Some("library\ncontent: (book+, note?)"));
        assert_eq!(tip("book", None).as_deref(), Some("book\ncontent: (#PCDATA)\nattributes: id (required), kind"));
        assert_eq!(tip("book", Some("kind")).as_deref(), Some("kind : one of\ndefault \"a\"\nvalues: a, b"));
        assert_eq!(tip("nothing", None), None);
    }
}
