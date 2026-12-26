//! The XPath of what is at a place of an XML document: an element, an attribute, a comment, a processing instruction, or a piece of
//! the text of mixed content. The path is one XmlCraft's own XPath window answers as it stands: a name in no namespace is written as
//! it is, a name in a namespace with a prefix the root element declares, and any other (a default namespace, a prefix declared
//! further in) as `*:name`, since an expression has no prefix for it.

use std::collections::HashMap;
use std::ops::Range;

use xmlcraft_syntax::{SyntaxKind, SyntaxNode, decode_references, parse, split_qname};
use xmlcraft_xsd::dom::{self, Dom};

use crate::analysis::MAX_ANALYSED_BYTES;

/// The path of what is at `offset` of the XML document `text`: none when the place is in nothing that has a path (before or after
/// the root element, say), or the document is too large or too deep to be read.
pub fn node_path(text: &str, offset: usize) -> Option<String> {
    if text.len() > MAX_ANALYSED_BYTES {
        return None;
    }
    let tree = parse(text).syntax();
    let dom = dom::build(&tree);
    if dom.truncated.is_some() {
        return None;
    }
    let prefixes: Vec<(String, String)> =
        dom.root().map(|r| dom.in_scope(r).into_iter().filter_map(|(p, uri)| p.map(|p| (p, uri))).collect()).unwrap_or_default();
    // The innermost element at the place (a caret right after an element's end is still its, as for the other element commands).
    let Some(at) = dom.elements.iter().rposition(|e| e.range.start <= offset && offset <= e.range.end) else {
        return leaf_of(&tree, offset).map(|leaf| format!("/{leaf}"));
    };
    let element = dom.elements.get(at)?;
    let path = element_path(&dom, at, &prefixes)?;
    // (In the start tag: an attribute, its closing quote included, or else the element.)
    let attribute = element.attrs.iter().find(|a| a.name_range.start <= offset && offset <= a.value_range.end.saturating_add(1));
    if let Some(attribute) = attribute {
        let (mut test, any) = name_test(attribute.namespace.as_deref(), &attribute.local, &attribute.qname, &prefixes);
        // `*:name` would take another attribute of the same local name too.
        if any
            && let Some(uri) = attribute.namespace.as_deref().filter(|uri| !uri.contains('\''))
            && element.attrs.iter().filter(|a| a.local == attribute.local).count() > 1
        {
            test = format!("*[local-name()='{}' and namespace-uri()='{uri}']", attribute.local);
        }
        return Some(format!("{path}/@{test}"));
    }
    let node = tree.descendants().find(|n| n.kind() == SyntaxKind::Element && range_of(n) == element.range)?;
    Some(match leaf_of(&node, offset) {
        Some(leaf) => format!("{path}/{leaf}"),
        None => path,
    })
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    let range = node.text_range();
    usize::from(range.start())..usize::from(range.end())
}

/// The steps from the root to the element `at`. A step has a position only when the step would else select more than the one.
fn element_path(dom: &Dom, at: usize, prefixes: &[(String, String)]) -> Option<String> {
    let mut steps = Vec::new();
    let mut next = Some(at);
    while let Some(i) = next {
        let element = dom.elements.get(i)?;
        let (test, any) = name_test(element.namespace.as_deref(), &element.local, &element.qname, prefixes);
        let brothers = element.parent.and_then(|p| dom.elements.get(p)).map_or_else(|| vec![i], |p| p.children.clone());
        let (mut total, mut position) = (0usize, 0usize);
        for brother in brothers {
            let same = dom.elements.get(brother).is_some_and(|b| b.local == element.local && (any || b.namespace == element.namespace));
            if same {
                total += 1;
                if brother <= i {
                    position += 1;
                }
            }
        }
        steps.push(if total > 1 { format!("{test}[{position}]") } else { test });
        next = element.parent;
    }
    steps.reverse();
    Some(format!("/{}", steps.join("/")))
}

/// How a step names an element or an attribute, and whether that is `*:name`.
fn name_test(namespace: Option<&str>, local: &str, written: &str, prefixes: &[(String, String)]) -> (String, bool) {
    let Some(uri) = namespace else { return (written.to_owned(), false) };
    let prefix = split_qname(written).and_then(|(prefix, _)| prefix);
    if prefix == Some("xml") {
        return (format!("xml:{local}"), false);
    }
    let usable = prefixes.iter().find(|(p, u)| Some(p.as_str()) == prefix && u == uri).or_else(|| prefixes.iter().find(|(_, u)| u == uri));
    match usable {
        Some((prefix, _)) => (format!("{prefix}:{local}"), false),
        None => (format!("*:{local}"), true),
    }
}

/// A piece of the text of an element: what XPath sees as one text node.
struct Run {
    range: Range<usize>,
    /// It is a node at all (an empty CDATA section alone is none), and has more than white space.
    empty: bool,
    blank: bool,
}

/// The last step for what `offset` is in among the children of `parent` that are no elements: a comment, a processing instruction,
/// or, where there are elements or comments beside it, a piece of text.
fn leaf_of(parent: &SyntaxNode, offset: usize) -> Option<String> {
    let inside = |range: &Range<usize>| range.start < offset && offset < range.end;
    let mut comments = 0usize;
    let mut instructions: HashMap<String, usize> = HashMap::new();
    let (mut comment, mut instruction) = (None, None);
    let mut runs: Vec<Run> = Vec::new();
    let mut open = false;
    let mut mixed = false;
    for child in parent.children_with_tokens() {
        let range = child.text_range();
        let range = usize::from(range.start())..usize::from(range.end());
        let text = match (&child, child.kind()) {
            (rowan::NodeOrToken::Token(token), SyntaxKind::Text | SyntaxKind::Whitespace | SyntaxKind::BareAmp | SyntaxKind::BareLt) => {
                Some(token.text().to_owned())
            }
            (rowan::NodeOrToken::Token(token), SyntaxKind::CharRef | SyntaxKind::EntityRef) => Some(decode_references(token.text())),
            (rowan::NodeOrToken::Node(node), SyntaxKind::CData) => Some(
                node.children_with_tokens()
                    .filter_map(|c| c.into_token())
                    .filter(|t| t.kind() == SyntaxKind::CdataText)
                    .map(|t| t.text().to_owned())
                    .collect(),
            ),
            _ => None,
        };
        if let Some(text) = text {
            let (empty, blank) = (text.is_empty(), text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')));
            match runs.last_mut().filter(|_| open) {
                Some(run) => {
                    run.range.end = range.end;
                    run.empty &= empty;
                    run.blank &= blank;
                }
                None => runs.push(Run { range, empty, blank }),
            }
            open = true;
            continue;
        }
        match (&child, child.kind()) {
            (_, SyntaxKind::Comment) => {
                comments += 1;
                if inside(&range) {
                    comment = Some(comments);
                }
                mixed = true;
                open = false;
            }
            (rowan::NodeOrToken::Node(node), SyntaxKind::ProcessingInstruction) => {
                let target = node.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::PiTarget);
                let target = target.map(|t| t.text().to_owned()).unwrap_or_default();
                let count = instructions.entry(target.clone()).or_default();
                *count += 1;
                if inside(&range) {
                    instruction = Some((target, *count));
                }
                mixed = true;
                open = false;
            }
            (_, SyntaxKind::Element) => {
                mixed = true;
                open = false;
            }
            _ => open = false,
        }
    }
    let numbered = |step: String, position: usize, total: usize| if total > 1 { format!("{step}[{position}]") } else { step };
    if let Some(position) = comment {
        return Some(numbered("comment()".to_owned(), position, comments));
    }
    if let Some((target, position)) = instruction {
        let total = instructions.get(&target).copied().unwrap_or(1);
        return Some(numbered(format!("processing-instruction('{target}')"), position, total));
    }
    // Text alone is what the element says: its path is the element's.
    if !mixed || parent.kind() != SyntaxKind::Element {
        return None;
    }
    let nodes: Vec<&Run> = runs.iter().filter(|run| !run.empty).collect();
    let found = nodes.iter().position(|run| !run.blank && run.range.start <= offset && offset <= run.range.end)?;
    Some(numbered("text()".to_owned(), found + 1, nodes.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmlcraft_query::{Options, Prepared};

    /// The path at `¦` of `marked`, checked to select one node of the document and no more.
    fn at(marked: &str) -> Option<String> {
        let offset = marked.find('¦').expect("a marker");
        let text = marked.replacen('¦', "", 1);
        let path = node_path(&text, offset)?;
        let options = Options { namespaces: crate::xpath::root_namespaces(&text), ..Options::default() };
        let found = Prepared::new(&text).expect("reads").evaluate(&path, &options).expect(&path);
        assert_eq!(found.count, 1, "{path} of {text}");
        Some(path)
    }

    fn path(marked: &str) -> String {
        at(marked).expect("a path")
    }

    #[test]
    fn elements_attributes_comments_and_the_text_of_mixed_content_have_paths() {
        assert_eq!(path("<r><a/><a¦ id='1'/></r>"), "/r/a[2]");
        assert_eq!(path("<r><a/><a i¦d='1'/></r>"), "/r/a[2]/@id");
        assert_eq!(path("<r><a id='1'¦/></r>"), "/r/a/@id");
        assert_eq!(path("<r><a>plain te¦xt</a></r>"), "/r/a");
        assert_eq!(path("<p>one <b>two</b> thr¦ee</p>"), "/p/text()[2]");
        assert_eq!(path("<p><b/>only &amp; this<![CDATA[ one]]> te¦xt</p>"), "/p/text()");
        assert_eq!(path("<r>\n  <a/>\n ¦ <b/>\n</r>"), "/r", "white space is not what is asked for");
        assert_eq!(path("<r>\n  <a/>\n  ¦x<b/>\n</r>"), "/r/text()[2]", "the white space before the first element is a text too");
        assert_eq!(path("<r><!-- a --><x/><!-- ¦b --></r>"), "/r/comment()[2]");
        assert_eq!(path("<r><?go no¦w?></r>"), "/r/processing-instruction('go')");
        assert_eq!(path("<!-- ¦head --><r/>"), "/comment()");
        assert_eq!(path("<r/><?after ¦x?>"), "/processing-instruction('after')");
        assert_eq!(at("\n¦\n<r/>"), None);
    }

    #[test]
    fn a_name_an_expression_has_no_prefix_for_is_written_with_a_star() {
        assert_eq!(path("<r xmlns='urn:r'><a/><a ¦/></r>"), "/*:r/*:a[2]");
        assert_eq!(path("<p:r xmlns:p='urn:r'><p:a¦/></p:r>"), "/p:r/p:a");
        // A default namespace that the root also has a prefix for.
        assert_eq!(path("<r xmlns='urn:r' xmlns:p='urn:r'><a¦/></r>"), "/p:r/p:a");
        assert_eq!(path("<r><q:a xmlns:q='urn:q' q:k='¦1'/></r>"), "/r/*:a/@*:k");
        assert_eq!(path("<r><e xmlns:q='urn:q' k='0' q:k='¦1'/></r>"), "/r/e/@*[local-name()='k' and namespace-uri()='urn:q']");
        assert_eq!(path("<r xml:lang='¦en'/>"), "/r/@xml:lang");
        // The declaration of a namespace is no attribute.
        assert_eq!(path("<r xmlns:p='urn¦:p'/>"), "/r");
        // Two namespaces with the same local name: `*:a` counts both.
        assert_eq!(path("<r xmlns:p='urn:p'><x xmlns='urn:x'><a/></x><a xmlns='urn:one'/><a xmlns='urn:two'¦/></r>"), "/r/*:a[2]");
    }
}
