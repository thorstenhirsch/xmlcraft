//! Entry Helpers for an HTML page: the elements that may start where the caret is, the attributes of the element there, and the common
//! character references. A page has no grammar to read, so what may go where is the content models of the WHATWG HTML Living Standard,
//! simplified: by the elements around the place, not by the order of what is there already.

use xmlcraft_complete::{AttributeChoice, Choices, ElementChoice, EntityChoice, Snippet};
use xmlcraft_html::data::{ELEMENTS, GLOBAL_ATTRIBUTES, attribute_values, attributes_of, is_void};
use xmlcraft_html::{Document, Element, parse};

/// Phrasing content: what may go in running text.
const PHRASING: &[&str] = &[
    "a", "abbr", "audio", "b", "bdi", "bdo", "br", "button", "canvas", "cite", "code", "data", "datalist", "del", "dfn", "em", "embed", "i",
    "iframe", "img", "input", "ins", "kbd", "label", "map", "mark", "math", "meter", "noscript", "object", "output", "picture", "progress", "q",
    "ruby", "s", "samp", "script", "select", "slot", "small", "span", "strong", "sub", "sup", "svg", "template", "textarea", "time", "u", "var",
    "video", "wbr",
];

/// What flow content has beside phrasing content.
const FLOW_ONLY: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "dialog",
    "div",
    "dl",
    "fieldset",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "table",
    "ul",
];

/// The elements that hold phrasing content only.
const HOLDS_PHRASING: &[&str] = &[
    "abbr", "b", "bdi", "bdo", "button", "cite", "code", "data", "dfn", "em", "h1", "h2", "h3", "h4", "h5", "h6", "i", "kbd", "label", "legend",
    "mark", "meter", "output", "p", "pre", "progress", "q", "rp", "rt", "s", "samp", "small", "span", "strong", "sub", "summary", "sup", "time", "u",
    "var",
];

/// What no `a` and no `button` may have inside it.
const INTERACTIVE: &[&str] = &["a", "button", "details", "embed", "iframe", "input", "label", "select", "textarea"];

/// The attributes an element is useless or wrong without.
const NEEDED: &[(&str, &[&str])] = &[("bdo", &["dir"]), ("img", &["src", "alt"]), ("map", &["name"]), ("optgroup", &["label"]), ("track", &["src"])];

const REFERENCES: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{A0}'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("euro", '€'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("hellip", '…'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("larr", '←'),
    ("rarr", '→'),
    ("times", '×'),
    ("divide", '÷'),
    ("plusmn", '±'),
    ("deg", '°'),
    ("middot", '·'),
    ("bull", '•'),
    ("sect", '§'),
    ("para", '¶'),
];

/// Where the caret is.
struct Place<'a> {
    /// The elements around it, the outermost first.
    around: Vec<&'a Element>,
    /// The element whose start tag it is in.
    in_tag: Option<&'a Element>,
    /// The index of the innermost element around it.
    parent: Option<usize>,
    /// In a comment, or in an end tag: nothing goes there.
    nowhere: bool,
}

fn place<'a>(document: &'a Document, text: &str, offset: usize) -> Place<'a> {
    let inside = |from: usize, to: usize| from < offset && offset < to;
    let nowhere = document.comments.iter().any(|c| inside(c.start, c.end))
        || document.elements.iter().any(|e| e.end_tag.as_ref().is_some_and(|t| inside(t.start, t.end)));
    let in_tag = document.elements.iter().find(|e| {
        // (A tag that was not finished holds the caret at its end too.)
        let unfinished = !text.get(e.start_tag.clone()).is_some_and(|t| t.ends_with('>'));
        e.start_tag.start < offset && (offset < e.start_tag.end || (unfinished && offset == e.start_tag.end))
    });
    let holds = |e: &Element| {
        let end = e.end_tag.as_ref().map_or(e.span.end, |t| t.start);
        !is_void(&e.name) && e.span != e.start_tag && e.start_tag.end <= offset && offset <= end
    };
    // The innermost: the deepest of those that hold the place, and the later of two as deep (an end tag left out).
    let parent = document
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| holds(e) && in_tag.is_none_or(|t| e.depth < t.depth))
        .max_by_key(|(_, e)| (e.depth, e.start_tag.start))
        .map(|(i, _)| i);
    let mut around = Vec::new();
    let mut at = parent;
    while let Some(e) = at.and_then(|i| document.elements.get(i)) {
        around.push(e);
        // (A parent comes before its children, so this ends.)
        at = e.parent.filter(|p| Some(*p) < at);
    }
    around.reverse();
    Place { around, in_tag, parent, nowhere }
}

/// The names of the elements that may start at a place inside `around`.
fn allowed(around: &[&Element]) -> Vec<&'static str> {
    let flow = || PHRASING.iter().chain(FLOW_ONLY).copied().collect::<Vec<_>>();
    // An element with a transparent content model holds what its parent may.
    let mut rest = around;
    while let Some((last, before)) = rest.split_last() {
        if !matches!(last.name.as_str(), "a" | "del" | "ins" | "map" | "slot" | "canvas" | "object" | "audio" | "video") {
            break;
        }
        rest = before;
    }
    let model = rest.last().map(|e| e.name.as_str());
    let mut names: Vec<&'static str> = match model {
        None => flow(),
        Some("html") => vec!["head", "body"],
        Some("head") => vec!["base", "link", "meta", "noscript", "script", "style", "template", "title"],
        Some("ul" | "ol" | "menu") => vec!["li", "script", "template"],
        Some("dl") => vec!["dt", "dd", "div", "script", "template"],
        Some("table") => vec!["caption", "colgroup", "thead", "tbody", "tfoot", "tr", "script", "template"],
        Some("thead" | "tbody" | "tfoot") => vec!["tr", "script", "template"],
        Some("tr") => vec!["td", "th", "script", "template"],
        Some("colgroup") => vec!["col", "template"],
        Some("select") => vec!["option", "optgroup", "hr", "script", "template"],
        Some("optgroup") => vec!["option", "script", "template"],
        Some("datalist") => PHRASING.iter().copied().chain(["option"]).collect(),
        Some("picture") => vec!["source", "img", "script", "template"],
        Some("ruby") => PHRASING.iter().copied().chain(["rp", "rt"]).collect(),
        Some("fieldset") => flow().into_iter().chain(["legend"]).collect(),
        Some("details") => flow().into_iter().chain(["summary"]).collect(),
        Some("figure") => flow().into_iter().chain(["figcaption"]).collect(),
        Some("script" | "style" | "textarea" | "title" | "option" | "iframe") => Vec::new(),
        Some(name) if HOLDS_PHRASING.contains(&name) => PHRASING.to_vec(),
        Some(_) => flow(),
    };
    let within = |outer: &[&str]| around.iter().any(|e| outer.contains(&e.name.as_str()));
    if within(&["a", "button"]) {
        names.retain(|n| !INTERACTIVE.contains(n));
    }
    if within(&["form"]) {
        names.retain(|n| *n != "form");
    }
    // What a transparent element holds besides.
    match around.last().map(|e| e.name.as_str()) {
        Some("audio" | "video") => names.extend(["source", "track"]),
        Some("map") => names.push("area"),
        _ => {}
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// The choices at byte `offset` of the HTML `text`.
pub fn choices_at(text: &str, offset: usize) -> Choices {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return Choices::default();
    }
    let document = parse(text);
    let place = place(&document, text, offset);
    if place.nowhere {
        return Choices::default();
    }
    let parent = place.around.last().map(|e| e.name.clone());
    let element = place.in_tag.or_else(|| place.around.last().copied());
    let mut choices = Choices { parent: parent.clone(), element: element.map(|e| e.name.clone()), ..Choices::default() };
    choices.in_start_tag = place.in_tag.is_some();
    if let Some(element) = element {
        let given: Vec<&str> = element.attributes.iter().map(|a| a.name.as_str()).collect();
        let needed = NEEDED.iter().find(|(name, _)| *name == element.name).map_or(&[][..], |(_, attributes)| attributes);
        let own = attributes_of(&element.name);
        for name in own.iter().chain(GLOBAL_ATTRIBUTES.iter().filter(|g| !own.contains(g))) {
            choices.attributes.push(AttributeChoice {
                name: (*name).to_owned(),
                mandatory: needed.contains(name),
                used: given.iter().any(|g| g.eq_ignore_ascii_case(name)),
                values: attribute_values(&element.name, name).iter().map(|v| (*v).to_owned()).collect(),
                list: false,
                declare: None,
            });
        }
        // Where a new attribute goes: before the `>` or `/>` of the start tag.
        let tag = text.get(element.start_tag.clone()).unwrap_or_default();
        let body = tag.strip_suffix("/>").or_else(|| tag.strip_suffix('>')).unwrap_or(tag).trim_end();
        choices.attribute_at = Some(element.start_tag.start.saturating_add(body.len()));
    }
    let foreign = place.around.iter().any(|e| e.foreign);
    if choices.in_start_tag || foreign {
        return choices;
    }
    // What the parent has already, for the elements there is one of.
    let children: Vec<&str> = document.elements.iter().filter(|e| e.parent == place.parent).map(|e| e.name.as_str()).collect();
    let has_html = document.elements.iter().any(|e| e.name == "html");
    choices.root_written = place.around.is_empty() && has_html;
    // A whole page has nothing beside `html`; a fragment or an empty file may start one.
    let mut names = if place.around.is_empty() && has_html { Vec::new() } else { allowed(&place.around) };
    if place.around.is_empty() && !has_html {
        names.push("html");
        names.sort_unstable();
    }
    for name in names {
        let once = matches!(
            (parent.as_deref(), name),
            (Some("html"), "head" | "body")
                | (Some("head"), "title" | "base")
                | (Some("table"), "caption" | "thead" | "tfoot")
                | (Some("fieldset"), "legend")
                | (Some("details"), "summary")
                | (Some("figure"), "figcaption")
        );
        if once && children.contains(&name) {
            continue;
        }
        let mandatory = matches!((parent.as_deref(), name), (Some("html"), "head" | "body") | (Some("head"), "title"));
        choices.elements.push(ElementChoice { name: name.to_owned(), mandatory, empty: is_void(name), id: None, declare: None, blocked: false });
    }
    choices.entities = REFERENCES.iter().map(|(name, c)| EntityChoice { name: (*name).to_owned(), value: Some(c.to_string()) }).collect();
    choices
}

/// What putting the element `name` writes: its tags, the attributes it needs, and the caret where the first thing to fill in is.
pub fn element_snippet(name: &str) -> Snippet {
    let mut text = format!("<{name}");
    let mut caret = None;
    for (element, attributes) in NEEDED {
        if *element == name {
            for attribute in *attributes {
                text.push(' ');
                text.push_str(attribute);
                text.push_str("=\"");
                caret.get_or_insert(text.len());
                text.push('"');
            }
        }
    }
    text.push('>');
    if !is_void(name) && ELEMENTS.iter().any(|e| e.name == name) {
        caret.get_or_insert(text.len());
        text.push_str("</");
        text.push_str(name);
        text.push('>');
    }
    Snippet { caret: caret.unwrap_or(text.len()), text }
}

/// What adding the attribute `name` to a start tag writes: a boolean one has no value.
pub fn attribute_snippet(name: &str) -> Snippet {
    if crate::html_complete::BOOLEAN.contains(&name) {
        let text = format!(" {name}");
        return Snippet { caret: text.len(), text };
    }
    let text = format!(" {name}=\"\"");
    Snippet { caret: text.len().saturating_sub(1), text }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(marked: &str) -> Choices {
        let offset = marked.find('|').expect("a caret");
        choices_at(&marked.replacen('|', "", 1), offset)
    }

    fn elements(c: &Choices) -> Vec<&str> {
        c.elements.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn what_may_start_at_a_place_depends_on_what_is_around_it() {
        assert_eq!(elements(&at("<ul>|</ul>")), ["li", "script", "template"]);
        assert_eq!(elements(&at("<table><tr><td>1</td>|</tr></table>")), ["script", "td", "template", "th"]);
        let p = at("<p>a |</p>");
        assert!(elements(&p).contains(&"em") && !elements(&p).contains(&"div"), "{:?}", elements(&p));
        let div = at("<div>|</div>");
        assert!(elements(&div).contains(&"div") && elements(&div).contains(&"em") && !elements(&div).contains(&"li"));
        // A link holds what its parent may, but nothing to click; an end tag left out still holds the place.
        let a = at("<p><a href=x>|</a></p>");
        assert!(elements(&a).contains(&"em") && !elements(&a).contains(&"div") && !elements(&a).contains(&"button"), "{:?}", elements(&a));
        assert_eq!(at("<ul><li>a|<li>b</ul>").parent.as_deref(), Some("li"));
        assert!(elements(&at("<form><div>|</div></form>")).iter().all(|n| *n != "form"));
        assert_eq!(elements(&at("<video src=v>|</video>")).iter().filter(|n| matches!(**n, "source" | "track")).count(), 2);
        assert!(at("<script>|</script>").elements.is_empty());
        assert!(at("<svg><g>|</g></svg>").elements.is_empty());
        assert!(at("<!-- | -->").elements.is_empty() && at("<!-- | -->").attributes.is_empty());
    }

    #[test]
    fn a_page_is_offered_its_parts_once() {
        let c = at("<html>|</html>");
        assert_eq!(elements(&c), ["body", "head"]);
        assert!(c.elements.iter().all(|e| e.mandatory));
        assert_eq!(elements(&at("<html><head></head>|</html>")), ["body"]);
        let head = at("<head><title>t</title>|</head>");
        assert!(!elements(&head).contains(&"title") && elements(&head).contains(&"meta"));
        assert!(elements(&at("|<html></html>")).is_empty());
        assert!(elements(&at("|")).contains(&"html") && elements(&at("|")).contains(&"p"));
    }

    #[test]
    fn in_a_start_tag_the_attributes_of_the_element_are_offered_and_placed_before_its_end() {
        for marked in ["<p><img src=a |></p>", "<p><img src=a |/></p>"] {
            let c = at(marked);
            assert!(c.in_start_tag && c.elements.is_empty() && c.entities.is_empty());
            assert_eq!((c.element.as_deref(), c.parent.as_deref(), c.attribute_at), (Some("img"), Some("p"), Some(13)), "{marked}");
            let src = c.attributes.iter().find(|a| a.name == "src").expect("src");
            assert!(src.used && src.mandatory);
            assert!(!c.attributes.iter().find(|a| a.name == "alt").expect("alt").used);
        }
        // A tag still being typed.
        assert_eq!(at("<input type=text |").element.as_deref(), Some("input"));
        let input = at("<input |>");
        let kind = input.attributes.iter().find(|a| a.name == "type").expect("type");
        assert!(kind.values.iter().any(|v| v == "checkbox"));
    }

    #[test]
    fn the_text_written_puts_the_caret_where_something_is_to_be_filled_in() {
        let marked = |s: Snippet| format!("{}|{}", &s.text[..s.caret], &s.text[s.caret..]);
        assert_eq!(marked(element_snippet("div")), "<div>|</div>");
        assert_eq!(marked(element_snippet("br")), "<br>|");
        assert_eq!(marked(element_snippet("img")), "<img src=\"|\" alt=\"\">");
        assert_eq!(marked(element_snippet("optgroup")), "<optgroup label=\"|\"></optgroup>");
        assert_eq!(marked(attribute_snippet("href")), " href=\"|\"");
        assert_eq!(marked(attribute_snippet("disabled")), " disabled|");
    }

    #[test]
    fn no_text_and_no_caret_makes_it_panic() {
        for text in ["<", "<a", "<a ", "<a b=\"", "<!--", "<é ü=\"é\">é</é>", "<<<", "</p>", "<p></p></p>", "<ul><li><ul><li></ul>", ""] {
            for offset in 0..=text.len() + 1 {
                let c = choices_at(text, offset);
                assert!(c.attribute_at.is_none_or(|at| at <= text.len() && text.is_char_boundary(at)), "{text:?} at {offset}");
            }
        }
    }
}
