//! Completion in an HTML document: after `<` the elements, after the name in a start tag the attributes the element takes, and inside the
//! quotes of an attribute the values it lists. The place of the caret is found by reading the text before it (a tag that is being typed
//! has no tree yet); what may be offered is the table of `xmlcraft_html::data`.

use std::ops::Range;

use xmlcraft_html::data::{ELEMENTS, GLOBAL_ATTRIBUTES, attribute_values, attributes_of};

use crate::html_choices;
use crate::tag_context::{Place, tag_context};

/// The most items offered.
pub const MAX_ITEMS: usize = 300;

/// What is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlKind {
    Element,
    Attribute,
    Value,
}

/// One thing to offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlItem {
    pub label: String,
    /// What is written in place of `replace`, and where the caret goes in it (bytes from its start).
    pub insert: String,
    pub cursor: usize,
    pub detail: String,
}

/// What is offered at a place and what it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlCompletion {
    pub kind: HtmlKind,
    pub replace: Range<usize>,
    pub items: Vec<HtmlItem>,
}

/// Attributes that are there or not and have no value to write.
pub(crate) const BOOLEAN: &[&str] = &[
    "allowfullscreen",
    "async",
    "autofocus",
    "autoplay",
    "checked",
    "controls",
    "default",
    "defer",
    "disabled",
    "formnovalidate",
    "hidden",
    "inert",
    "ismap",
    "itemscope",
    "loop",
    "multiple",
    "muted",
    "nomodule",
    "novalidate",
    "open",
    "playsinline",
    "readonly",
    "required",
    "reversed",
    "selected",
];

/// [`complete`], and where completion was asked for (`explicit`) between tags, with nothing typed yet, the elements that can go there
/// (those Entry Helpers lists), each as it would be put in.
pub fn complete_at(text: &str, offset: usize, explicit: bool) -> Option<HtmlCompletion> {
    if let Some(found) = complete(text, offset) {
        return Some(found);
    }
    if !explicit {
        return None;
    }
    let choices = html_choices::choices_at(text, offset);
    if choices.in_start_tag {
        return None;
    }
    // Not right after a `<` or `</`: there a name is being written, and `complete` had nothing for it.
    let before = text.get(..offset)?;
    if before.ends_with('<') || before.ends_with("</") {
        return None;
    }
    let items: Vec<HtmlItem> = choices
        .elements
        .iter()
        .take(MAX_ITEMS)
        .map(|e| {
            let snippet = html_choices::element_snippet(&e.name);
            HtmlItem {
                label: e.name.clone(),
                insert: snippet.text,
                cursor: snippet.caret,
                detail: if e.empty { "void".to_owned() } else { String::new() },
            }
        })
        .collect();
    (!items.is_empty()).then_some(HtmlCompletion { kind: HtmlKind::Element, replace: offset..offset, items })
}

/// What to offer at `offset` of an HTML `text`; none when the caret is not at an element name, an attribute name or an attribute value
/// of a tag being written.
pub fn complete(text: &str, offset: usize) -> Option<HtmlCompletion> {
    let context = tag_context(text, offset)?;
    let element = context.element.to_ascii_lowercase();
    match context.place {
        Place::Name { typed, replace } => {
            // The name of the element is being typed.
            let partial = typed.to_ascii_lowercase();
            let mut items: Vec<HtmlItem> = ELEMENTS
                .iter()
                .filter(|e| !e.obsolete && e.name.starts_with(&partial))
                .map(|e| {
                    let (insert, cursor) =
                        if e.void { (format!("<{}>", e.name), e.name.len() + 2) } else { (format!("<{0}></{0}>", e.name), e.name.len() + 2) };
                    HtmlItem { label: e.name.to_owned(), insert, cursor, detail: if e.void { "void".to_owned() } else { String::new() } }
                })
                .collect();
            items.truncate(MAX_ITEMS);
            Some(HtmlCompletion { kind: HtmlKind::Element, replace, items })
        }
        Place::Value { attribute, typed, replace } => {
            let (attribute, lower) = (attribute.to_ascii_lowercase(), typed.to_ascii_lowercase());
            let mut items: Vec<HtmlItem> = attribute_values(&element, &attribute)
                .iter()
                .filter(|v| v.to_ascii_lowercase().starts_with(&lower))
                .map(|v| HtmlItem { label: (*v).to_owned(), insert: (*v).to_owned(), cursor: v.len(), detail: String::new() })
                .collect();
            items.truncate(MAX_ITEMS);
            Some(HtmlCompletion { kind: HtmlKind::Value, replace, items })
        }
        Place::Attribute { typed, replace, given } => {
            let partial = typed.to_ascii_lowercase();
            let given: Vec<String> = given.iter().map(|g| g.to_ascii_lowercase()).collect();
            let mut names: Vec<&str> = attributes_of(&element).iter().chain(GLOBAL_ATTRIBUTES.iter()).copied().collect();
            names.dedup();
            let mut items: Vec<HtmlItem> = names
                .into_iter()
                .filter(|n| n.starts_with(&partial) && !given.iter().any(|g| g == n))
                .map(|n| {
                    let (insert, cursor) = if BOOLEAN.contains(&n) { (n.to_owned(), n.len()) } else { (format!("{n}=\"\""), n.len() + 2) };
                    let detail = if attributes_of(&element).contains(&n) { String::new() } else { "global".to_owned() };
                    HtmlItem { label: n.to_owned(), insert, cursor, detail }
                })
                .collect();
            items.truncate(MAX_ITEMS);
            Some(HtmlCompletion { kind: HtmlKind::Attribute, replace, items })
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(marked: &str) -> Option<HtmlCompletion> {
        let offset = marked.find('|').expect("a caret");
        complete(&marked.replacen('|', "", 1), offset)
    }

    fn labels(c: &HtmlCompletion) -> Vec<&str> {
        c.items.iter().map(|i| i.label.as_str()).collect()
    }

    #[test]
    fn after_an_open_bracket_the_elements_that_fit_what_was_typed_are_offered_with_their_text() {
        let c = at("<p>x</p><|").expect("completion");
        assert_eq!((c.kind, c.replace.clone()), (HtmlKind::Element, 8..9));
        assert!(labels(&c).contains(&"div") && labels(&c).contains(&"br") && !labels(&c).contains(&"font"), "obsolete elements are not offered");
        let c = at("<b|").expect("completion");
        assert_eq!(labels(&c), ["b", "base", "bdi", "bdo", "blockquote", "body", "br", "button"]);
        let br = c.items.iter().find(|i| i.label == "br").expect("br");
        assert_eq!((br.insert.as_str(), br.cursor, br.detail.as_str()), ("<br>", 4, "void"));
        let b = c.items.iter().find(|i| i.label == "b").expect("b");
        assert_eq!((b.insert.as_str(), b.cursor), ("<b></b>", 3));
        let c = at("<DI|V>").expect("completion");
        // (Any case; the rest of the name is replaced; the obsolete `dir` is not offered.)
        assert_eq!((labels(&c), c.replace.clone()), (vec!["dialog", "div"], 0..4));
    }

    #[test]
    fn asked_for_between_tags_the_elements_that_can_go_there_are_offered() {
        let marked = "<table>\n  |\n</table>";
        let offset = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        assert_eq!(complete_at(&text, offset, false), None, "not while typing");
        let c = complete_at(&text, offset, true).expect("completion");
        assert_eq!((c.kind, c.replace.clone()), (HtmlKind::Element, offset..offset));
        assert!(labels(&c).contains(&"tr") && !labels(&c).contains(&"div"), "{:?}", labels(&c));
        let tr = c.items.iter().find(|i| i.label == "tr").expect("tr");
        assert_eq!((tr.insert.as_str(), tr.cursor), ("<tr></tr>", 4));
        for marked in ["<!-- | -->", "<title>|</title>", "<p>a</|", "<a href=\"x\"| >"] {
            let offset = marked.find('|').expect("a caret");
            assert_eq!(complete_at(&marked.replacen('|', "", 1), offset, true), None, "{marked}");
        }
        assert_eq!(complete_at("é", 1, true), None, "not a boundary");
    }

    #[test]
    fn in_a_start_tag_the_attributes_the_element_takes_are_offered_without_those_it_has() {
        let c = at("<a hr|").expect("completion");
        assert_eq!((c.kind, c.replace.clone()), (HtmlKind::Attribute, 3..5));
        assert_eq!(labels(&c), ["href", "hreflang"]);
        assert_eq!(c.items[0].insert, "href=\"\"");
        assert_eq!(c.items[0].cursor, 6);
        let c = at("<a href=\"x\" |").expect("completion");
        assert!(labels(&c).contains(&"target") && labels(&c).contains(&"id") && !labels(&c).contains(&"href"), "{:?}", labels(&c));
        let id = c.items.iter().find(|i| i.label == "id").expect("id");
        assert_eq!(id.detail, "global");
        let c = at("<input dis|").expect("completion");
        assert_eq!(c.items[0].insert, "disabled", "a boolean attribute has no value to write");
        assert_eq!(labels(&at("<div cl|").expect("completion")), ["class"]);
    }

    #[test]
    fn inside_the_quotes_of_an_attribute_its_values_are_offered_and_replaced_whole() {
        let c = at("<input type=\"ch|\">").expect("completion");
        assert_eq!((c.kind, labels(&c)), (HtmlKind::Value, vec!["checkbox"]));
        assert_eq!(c.replace, 13..15);
        let c = at("<input type=\"|\">").expect("completion");
        assert!(labels(&c).contains(&"radio") && labels(&c).len() > 10);
        let c = at("<a target=_b|").expect("completion");
        assert_eq!((labels(&c), c.replace.clone()), (vec!["_blank"], 10..12));
        let c = at("<div dir=\"l|tr\">").expect("completion");
        assert_eq!((labels(&c), c.replace.clone()), (vec!["ltr"], 10..13), "the rest of the value is replaced too");
        assert!(labels(&at("<div id=\"x|\">").expect("completion")).is_empty(), "no values listed for id");
    }

    #[test]
    fn nothing_is_offered_in_text_end_tags_comments_declarations_or_between_attribute_and_name() {
        for marked in ["<p>text|</p>", "<p>a</|", "<!-- <b| -->", "<!DOCTYPE h|", "<p>1 > 2 |", "<a href=\"x\"|"] {
            assert_eq!(at(marked), None, "{marked}");
        }
        assert_eq!(complete("é", 1), None, "not a boundary");
        assert_eq!(complete("<a", 99), None);
        // A `>` inside a quoted value does not end the tag.
        assert!(at("<a title=\"a>b\" hr|").is_some());
    }

    #[test]
    fn no_text_and_no_caret_makes_it_panic() {
        for text in ["<", "<a", "<a ", "<a =", "<a b=\"", "<a b='c", "<!--", "<é ü=\"", "<<<", "<a b=c d=\"e", ""] {
            for offset in 0..=text.len() + 1 {
                let _ = complete(text, offset);
            }
        }
    }
}
