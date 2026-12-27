//! What a RELAX NG schema allows at a place in a document, as choices, and the text of an element of it.

use xmlcraft_relaxng::{AllowedElement, Schema, Spot};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode};

use crate::choices::{AttributeChoice, Choices, ElementChoice, Place, attribute_end, locate, name_of, range_of};
use crate::repair::{Insertions, MAX_WAYS};
use crate::scope::{Declaration, Scope, declaration_text};
use crate::snippet::{MAX_SNIPPET_BYTES, MAX_SNIPPET_DEPTH, Snippet, escape_attribute, first_value};

fn namespace(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

/// The namespace declarations in scope in the content (and the start tag) of `element`.
fn scope_of(element: &SyntaxNode) -> Scope {
    let mut chain: Vec<SyntaxNode> = element.ancestors().filter(|n| n.kind() == SyntaxKind::Element).collect();
    chain.reverse();
    let mut scope = Scope::default();
    for node in chain {
        if let Some(start) = node.children().find(|c| c.kind() == SyntaxKind::StartTag) {
            scope.declare_in(&start);
        }
    }
    scope
}

fn element_choice(allowed: &AllowedElement, scope: &Scope) -> ElementChoice {
    let written = scope.write(namespace(&allowed.namespace), &allowed.local, false);
    ElementChoice {
        name: written.name,
        mandatory: allowed.mandatory,
        empty: allowed.empty,
        id: Some(allowed.definition),
        declare: written.declare,
        blocked: allowed.blocked,
    }
}

/// The ways to make the content of `parent` fit: one element put before its child `before`, or, with none, the shortest run that
/// completes it at its end.
pub(crate) fn insertions(parent: &SyntaxNode, before: Option<&SyntaxNode>, schema: &Schema) -> Insertions {
    let Some(root) = parent.ancestors().last() else { return Insertions::default() };
    let at = match before {
        Some(child) => range_of(child).start,
        // Before the end tag; an element with none takes its content at its end.
        None => parent.children().find(|c| c.kind() == SyntaxKind::EndTag).map_or_else(|| range_of(parent).end, |end| range_of(&end).start),
    };
    let Some(allowed) = schema.at(&root, Spot::Content(parent, at)) else { return Insertions::default() };
    let scope = scope_of(parent);
    let choice = |allowed: &AllowedElement| {
        let mut choice = element_choice(allowed, &scope);
        choice.mandatory = true;
        choice
    };
    let ways: Vec<Vec<ElementChoice>> = match before {
        Some(_) => allowed.elements.iter().filter(|e| e.leads_on).map(|e| vec![choice(e)]).take(MAX_WAYS).collect(),
        None if allowed.to_finish.is_empty() => Vec::new(),
        None => vec![allowed.to_finish.iter().map(choice).collect()],
    };
    Insertions { ways, scope: scope.declarations().to_vec() }
}

/// The values the text of `element` can be.
pub(crate) fn text_values(element: &SyntaxNode, schema: &Schema) -> Vec<String> {
    let Some(root) = element.ancestors().last() else { return Vec::new() };
    let Some(start) = element.children().find(|c| c.kind() == SyntaxKind::StartTag) else { return Vec::new() };
    // (An element with children has no text of its own to set.)
    schema.at(&root, Spot::Content(element, range_of(&start).end)).map(|allowed| allowed.values).unwrap_or_default()
}

/// What `schema` allows at `offset` of the document `root` is the tree of.
pub fn rng_choices_at(root: &SyntaxNode, offset: usize, schema: &Schema) -> Choices {
    let mut out = Choices::default();
    let first = root.children().find(|c| c.kind() == SyntaxKind::Element);
    // Before the root element (or where there is none): what the schema may start with.
    if first.as_ref().is_none_or(|e| offset <= range_of(e).start) {
        out.root_written = first.is_some();
        // Ahead of the `<` of a root that is there, nothing can be written as another.
        if first.is_none_or(|e| offset == range_of(&e).start)
            && let Some(allowed) = schema.at(root, Spot::Root)
        {
            let scope = Scope::default();
            out.elements = allowed.elements.iter().map(|e| element_choice(e, &scope)).collect();
        }
        return out;
    }
    let Some((element, place)) = locate(root, offset) else { return out };
    let Some(shown) = name_of(&element) else { return out };
    if matches!(place, Place::Nowhere) {
        out.root_written = true;
        return out;
    }
    let in_start_tag = matches!(place, Place::StartTag);
    out.element = Some(shown.clone());
    out.in_start_tag = in_start_tag;
    let scope = scope_of(&element);
    out.scope = scope.declarations().to_vec();
    let start = element.children().find(|c| c.kind() == SyntaxKind::StartTag);
    // The attributes are offered in the content too, as for the other grammars.
    if let (Some(start), Some(allowed)) = (&start, schema.at(root, Spot::StartTag(&element))) {
        out.attributes = allowed
            .attributes
            .into_iter()
            .map(|a| {
                let written = scope.write(namespace(&a.namespace), &a.local, true);
                AttributeChoice { name: written.name, mandatory: a.required, used: a.used, values: a.values, list: a.list, declare: written.declare }
            })
            .collect();
        out.attribute_at = Some(attribute_end(start));
    }
    if in_start_tag {
        return out;
    }
    out.parent = Some(shown);
    if let Some(allowed) = schema.at(root, Spot::Content(&element, offset)) {
        out.elements = allowed.elements.iter().map(|e| element_choice(e, &scope)).collect();
        out.values = allowed.values;
    }
    out
}

/// The element `choice` (from the choices at a place whose namespace declarations are `scope`) as it is written when it is put in:
/// with the attributes it must have and, with `mandatory`, the children it must have (and theirs, to a depth).
pub fn rng_element_snippet(schema: &Schema, scope: &[Declaration], choice: &ElementChoice, mandatory: bool) -> Snippet {
    let mut text = String::new();
    let mut caret = None;
    let scope = Scope::from_declarations(scope);
    match choice.id {
        Some(definition) => {
            write_element(schema, definition, &choice.name, choice.declare.as_ref(), &scope, mandatory, 0, &mut text, &mut caret);
        }
        None => {
            let declare = choice.declare.as_ref().map(declaration_text).unwrap_or_default();
            text = format!("<{}{declare}></{}>", choice.name, choice.name);
            caret = Some(text.len().saturating_sub(choice.name.len() + 3));
        }
    }
    let caret = caret.unwrap_or(text.len());
    Snippet { text, caret }
}

#[allow(clippy::too_many_arguments)] // the state of one recursive walk: what is written, where, in which scope
fn write_element(
    schema: &Schema,
    definition: usize,
    name: &str,
    declare: Option<&Declaration>,
    scope: &Scope,
    mandatory: bool,
    depth: usize,
    out: &mut String,
    caret: &mut Option<usize>,
) {
    let needs = schema.needs(definition);
    let mut inner = scope.with(declare);
    let mut declarations = declare.map(declaration_text).unwrap_or_default();
    let mut attributes = String::new();
    if mandatory || depth == 0 {
        for (ns, local, value) in &needs.attributes {
            let written = inner.write(namespace(ns), local, true);
            if let Some(extra) = &written.declare {
                declarations.push_str(&declaration_text(extra));
                inner = inner.with(Some(extra));
            }
            attributes.push_str(&format!(" {}=\"{}\"", written.name, escape_attribute(value)));
        }
    }
    let tag = format!("{name}{declarations}{attributes}");
    if needs.empty {
        out.push_str(&format!("<{tag}/>"));
        if caret.is_none() {
            *caret = Some(first_value(out, name));
        }
        return;
    }
    out.push_str(&format!("<{tag}>"));
    if caret.is_none() {
        // In the first attribute that needs a value, else in the content.
        *caret = Some(first_value(out, name));
    }
    if mandatory && depth < MAX_SNIPPET_DEPTH {
        for child in &needs.children {
            if out.len() >= MAX_SNIPPET_BYTES {
                break;
            }
            let written = inner.write(namespace(&child.namespace), &child.local, false);
            write_element(schema, child.definition, &written.name, written.declare.as_ref(), &inner, true, depth + 1, out, &mut Some(0));
        }
    }
    out.push_str(&format!("</{name}>"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmlcraft_relaxng::{NoLoader, Syntax, compile};

    const SCHEMA: &str = r#"default namespace = "urn:book"
namespace x = "http://www.w3.org/1999/xlink"
start = element book { element title { text }, element para { attribute role { "a" | "b" }?, attribute x:href { text }?, text }*, element index { element term { attribute id { text }, text }+ }? }"#;

    fn schema() -> Schema {
        compile(SCHEMA, "book.rnc", Syntax::Compact, &mut NoLoader).schema.expect("a correct schema")
    }

    /// The choices where `|` stands.
    fn at(document: &str) -> Choices {
        let offset = document.find('|').expect("a place");
        let root = xmlcraft_syntax::parse(&document.replacen('|', "", 1)).syntax();
        rng_choices_at(&root, offset, &schema())
    }

    fn names(choices: &Choices) -> Vec<&str> {
        choices.elements.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn choices_are_written_as_the_document_writes_names() {
        let empty = at("|");
        assert_eq!(names(&empty), ["book"]);
        assert_eq!(empty.elements.first().and_then(|e| e.declare.clone()), Some((None, "urn:book".to_owned())));
        let content = at(r#"<b:book xmlns:b="urn:book"><b:title/>|</b:book>"#);
        assert_eq!(names(&content), ["b:para", "b:index"]);
        assert_eq!(content.parent.as_deref(), Some("b:book"));
        let tag = at(r#"<book xmlns="urn:book"><title/><para |/></book>"#);
        assert!(tag.in_start_tag);
        let attributes: Vec<(&str, bool)> = tag.attributes.iter().map(|a| (a.name.as_str(), a.declare.is_some())).collect();
        assert_eq!(attributes, [("role", false), ("ns1:href", true)], "a namespace that is not in scope is declared");
        assert!(tag.attribute_at.is_some());
    }

    #[test]
    fn an_element_is_written_with_what_it_must_have() {
        let schema = schema();
        let choices = at(r#"<book xmlns="urn:book"><title/>|</book>"#);
        let index = choices.elements.iter().find(|e| e.name == "index").expect("index");
        let snippet = rng_element_snippet(&schema, &choices.scope, index, true);
        assert_eq!(snippet.text, r#"<index><term id=""></term></index>"#);
        let root = at("|");
        let book = root.elements.first().expect("book");
        let snippet = rng_element_snippet(&schema, &root.scope, book, false);
        assert_eq!(snippet.text, r#"<book xmlns="urn:book"></book>"#);
    }
}
