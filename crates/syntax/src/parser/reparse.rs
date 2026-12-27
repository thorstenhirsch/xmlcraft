//! Reading again only what changed: the element around an edit in place of the whole text, for a document large enough that reading it
//! all after every pause in typing is felt.
//!
//! The result is the one [`super::parse_with`] gives, or nothing: whenever an edit could bear on anything outside the element it is in
//! (markup that no longer closes, a DOCTYPE, a limit that counts over the whole text) the caller reads the whole text.

use std::ops::Range;
use std::sync::Arc;

use rowan::{NodeOrToken, TextRange, TextSize};

use super::{Carried, Limits, Open, Parse, Parser, Tree};
use crate::diagnostic::{Code, Diagnostic};
use crate::kinds::{SyntaxKind, SyntaxNode};

/// How many elements around the change are tried, from the smallest outwards.
const TRIED: usize = 3;

/// How much is compared at once when looking for the change.
const STEP: usize = 4096;

/// The parse of `text`, made from `previous` (the parse of `previous_text` with the same `limits`) by reading again only the element
/// around what differs. `None` when that could give anything but what [`super::parse_with`] gives for `text`: then read the whole text.
pub fn reparse(previous: &Parse, previous_text: &str, text: &str, limits: &Limits) -> Option<Parse> {
    let root = previous.syntax();
    if usize::from(root.text_range().len()) != previous_text.len() || text.len() > limits.max_bytes {
        return None;
    }
    if previous_text == text {
        return Some(previous.clone());
    }
    // Limits count over the whole text, and the declarations of a DOCTYPE bear on everything after it.
    if previous.diagnostics.iter().any(|d| matches!(d.code, Code::TooLarge | Code::TooManyDiagnostics | Code::NestingTooDeep))
        || previous_text.contains("<!DOCTYPE")
        || text.contains("<!DOCTYPE")
    {
        return None;
    }
    let change = changed(previous_text, text);
    let covered = TextRange::new(TextSize::try_from(change.start).ok()?, TextSize::try_from(change.end).ok()?);
    let mut around = match root.covering_element(covered) {
        NodeOrToken::Node(node) => Some(node),
        NodeOrToken::Token(token) => token.parent(),
    };
    let mut tried = 0;
    while let Some(node) = around {
        around = node.parent();
        let old = range_of(&node);
        // The change has to be inside the element's own tags: at either edge it is the parent's.
        if old.start >= change.start || change.end >= old.end || !closed_inside_an_element(&node, previous_text) {
            continue;
        }
        let length = old.len().checked_add(text.len())?.checked_sub(previous_text.len())?;
        // Reading most of the text again saves nothing, and the parents are longer still.
        if length > text.len() / 2 || tried == TRIED {
            break;
        }
        tried += 1;
        if let Some(parse) = read_again(previous, &node, previous_text, text, old.start..old.start.checked_add(length)?, limits) {
            return Some(parse);
        }
    }
    None
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

/// Where `new` differs from `old`, as a range of `old`: what is before it starts both, and what is after it ends both.
fn changed(old: &str, new: &str) -> Range<usize> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let shorter = a.len().min(b.len());
    let same = a.as_chunks::<STEP>().0.iter().zip(b.as_chunks::<STEP>().0).take_while(|(x, y)| x == y).count() * STEP;
    let mut start = same + a.iter().skip(same).zip(b.iter().skip(same)).take_while(|(x, y)| x == y).count();
    while start > 0 && !old.is_char_boundary(start) {
        start -= 1;
    }
    let same = a.as_rchunks::<STEP>().1.iter().rev().zip(b.as_rchunks::<STEP>().1.iter().rev()).take_while(|(x, y)| x == y).count() * STEP;
    let tail = same + a.iter().rev().skip(same).zip(b.iter().rev().skip(same)).take_while(|(x, y)| x == y).count();
    // What starts both is not counted again as what ends both.
    let mut tail = tail.min(shorter.saturating_sub(start));
    while tail > 0 && !old.is_char_boundary(old.len() - tail) {
        tail -= 1;
    }
    start..old.len() - tail
}

/// Whether `node` is an element inside another, ended by its own end tag (or its `/>`): then what follows it is read the same whatever
/// is in it.
fn closed_inside_an_element(node: &SyntaxNode, text: &str) -> bool {
    if node.kind() != SyntaxKind::Element || node.parent().is_none_or(|p| p.kind() != SyntaxKind::Element) {
        return false;
    }
    let name_of = |tag: &SyntaxNode| {
        let token = tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
        text.get(usize::from(token.text_range().start())..usize::from(token.text_range().end()))
    };
    let ends = |tag: &SyntaxNode, with: &str| text.get(range_of(tag)).is_some_and(|t| t.ends_with(with));
    let Some(start) = node.first_child().filter(|c| c.kind() == SyntaxKind::StartTag) else { return false };
    match node.last_child() {
        Some(end) if end.kind() == SyntaxKind::EndTag => ends(&end, ">") && name_of(&start).is_some() && name_of(&start) == name_of(&end),
        Some(only) => only == start && ends(&start, "/>"),
        None => false,
    }
}

/// What the parser knows where `node` starts: how deep it is and the namespaces its ancestors declare, found by reading their start
/// tags as it read them. The elements open there are stood in for by nameless ones, which no end tag can close.
fn context(node: &SyntaxNode, previous_text: &str, limits: &Limits) -> Option<Carried> {
    let mut tags: Vec<SyntaxNode> = node
        .ancestors()
        .skip(1)
        .filter(|a| a.kind() == SyntaxKind::Element)
        .filter_map(|a| a.first_child().filter(|c| c.kind() == SyntaxKind::StartTag))
        .collect();
    tags.reverse();
    let mut carried = Carried::default();
    for tag in &tags {
        let mut parser = Parser::resume(previous_text.get(range_of(tag))?, limits, Tree::new(), carried);
        parser.body();
        carried = parser.into_carried();
    }
    if carried.open.len() != tags.len() {
        return None;
    }
    carried.open = tags.iter().map(|_| Open { name: Arc::from(""), span: 0..0, nested: false }).collect();
    carried.open_names.clear();
    carried.diags.clear();
    carried.depth = 0;
    Some(carried)
}

/// The parse of `text` with `node` of the old tree read again from `new` (its place in the new text), if that place is one well-formed
/// element and nothing else.
fn read_again(previous: &Parse, node: &SyntaxNode, previous_text: &str, text: &str, new: Range<usize>, limits: &Limits) -> Option<Parse> {
    let fragment = text.get(new.clone())?;
    let mut carried = context(node, previous_text, limits)?;
    carried.base = new.start;
    let around = carried.open.len();
    let mut parser = Parser::resume(fragment, limits, Tree::new(), carried);
    parser.begin();
    parser.body();
    // No problem, nothing left open, and nothing closed that was not opened here.
    if !parser.c.diags.is_empty() || parser.c.open.len() != around || parser.tree.depth != 1 {
        return None;
    }
    let read = SyntaxNode::new_root(parser.tree.into_green());
    let mut parts = read.children_with_tokens();
    let (Some(NodeOrToken::Node(element)), None) = (parts.next(), parts.next()) else { return None };
    if element.kind() != SyntaxKind::Element || usize::from(element.text_range().len()) != fragment.len() {
        return None;
    }
    let old = range_of(node);
    let mut diagnostics = Vec::with_capacity(previous.diagnostics.len());
    for found in &previous.diagnostics {
        if found.span.end <= old.start {
            diagnostics.push(found.clone());
        } else if found.span.start >= old.end {
            let span = found.span.start - old.end + new.end..found.span.end.checked_sub(old.end)?.checked_add(new.end)?;
            diagnostics.push(Diagnostic { span, ..found.clone() });
        } else if found.span.start < old.start || found.span.end > old.end {
            return None;
        }
    }
    let green = node.replace_with(element.green().to_owned());
    Some(Parse { green, diagnostics })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::parser::parse;

    /// The partial read, if there is one, held against the whole one.
    fn check(before: &str, after: &str) -> bool {
        let previous = parse(before);
        let Some(partial) = reparse(&previous, before, after, &Limits::default()) else { return false };
        let whole = parse(after);
        assert_eq!(partial.green, whole.green, "the trees differ for {before:?} -> {after:?}");
        assert_eq!(partial.diagnostics, whole.diagnostics, "the problems differ for {before:?} -> {after:?}");
        true
    }

    /// Enough around the elements edited that they are less than half of the text.
    fn page(inner: &str) -> String {
        format!("<r xmlns:p='u' xmlns='d'>\n  <x>{}</x>\n  {inner}\n  <y>{}</y>\n</r>", "a".repeat(200), "b".repeat(200))
    }

    #[test]
    fn what_is_typed_inside_an_element_is_read_alone() {
        for (before, after) in [
            ("<a>one</a>", "<a>one more</a>"),
            ("<a>one</a>", "<a></a>"),
            ("<a k='1'/>", "<a k='12'/>"),
            ("<a>t</a>", "<a><b p:k='v'>é</b>t</a>"),
            ("<a><b>x</b></a>", "<a><b>x &amp; y<!--c--><![CDATA[<]]></b></a>"),
            ("<a><b>x</b></a>", "<a><c>x</c></a>"),
            // The typed markup splits the element: its parent is read.
            ("<a><b>x</b></a>", "<a><b>x</b><b>y</b></a>"),
        ] {
            assert!(check(&page(before), &page(after)), "{before} -> {after}");
        }
    }

    #[test]
    fn problems_outside_the_element_are_kept_and_moved() {
        let broken = |a: &str| format!("<r>\n <q:z/>\n <m>{a}</m>\n <pad>{}</pad>\n <n>&nope;</n>\n</r>", "a".repeat(100));
        assert!(check(&broken("1"), &broken("123456")));
        let previous = parse(&broken("1"));
        assert_eq!(previous.diagnostics().len(), 2, "there is something to move");
    }

    #[test]
    fn what_bears_on_the_rest_of_the_text_is_not_read_alone() {
        for (before, after) in [
            ("<a>x</a>", "<a>x<!--</a>"),
            ("<a>x</a>", "<a>x<b></a>"),
            ("<a>x</a>", "<a>x</r></a>"),
            ("<a>x</a>", "<a>x</b>"),
            ("<a>x</a>", "<a>x</a"),
            ("<a>x</a>", "<a>&nope;</a>"),
            ("<a>x</a>", "<a><q:b/></a>"),
            ("<a k='1'>x</a>", "<a k='1>x</a>"),
        ] {
            assert!(!check(&page(before), &page(after)), "{before} -> {after}");
        }
        // The document element itself, and a document with a DOCTYPE.
        assert!(!check("<r>one</r>", "<r>two</r>"));
        assert!(!check("<!DOCTYPE r><r><a>1</a><b>aaaaaaaaaaaaaaaa</b></r>", "<!DOCTYPE r><r><a>2</a><b>aaaaaaaaaaaaaaaa</b></r>"));
        // An unclosed element whose end is typed changes more than its own slice.
        check(&page("<a><b>x</a>"), &page("<a><b>x</b></a>"));
    }

    #[test]
    fn the_change_is_found_on_character_boundaries() {
        assert_eq!(changed("abc", "abXc"), 2..2);
        assert_eq!(changed("aaaa", "aaa"), 3..4);
        assert_eq!(changed("é", "è"), 0..2);
        assert_eq!(changed("", "x"), 0..0);
        let long = "x".repeat(3 * STEP);
        assert_eq!(changed(&long, &format!("{long}y")), long.len()..long.len());
        assert_eq!(changed(&format!("y{long}"), &long), 0..1);
    }

    const PIECES: &[&str] = &[
        "<a>",
        "</a>",
        "<b k='1'>",
        "</b>",
        "<c/>",
        "text",
        " ",
        "\n",
        "&amp;",
        "&no;",
        "<!--c-->",
        "<!--",
        "-->",
        "<![CDATA[d]]>",
        "]]>",
        "<?p q?>",
        "<p:a xmlns:p='u'>",
        "</p:a>",
        "<q:d/>",
        "<",
        ">",
        "\"",
        "'",
        "=",
        "/",
        "!",
        "é",
        " k='2'",
        " xmlns='d'",
        "<a x='1' x='2'/>",
    ];

    fn element() -> impl Strategy<Value = String> {
        let leaf = prop_oneof![
            Just("t".to_owned()),
            Just("<c/>".to_owned()),
            Just("&amp;".to_owned()),
            Just("<!--c-->".to_owned()),
            (0..PIECES.len()).prop_map(|i| PIECES.get(i).copied().unwrap_or_default().to_owned()),
        ];
        leaf.prop_recursive(4, 40, 4, |inner| {
            (
                prop_oneof![Just("a"), Just("b"), Just("p:a")],
                prop_oneof![Just(""), Just(" k='v'"), Just(" xmlns:q='w'")],
                prop::collection::vec(inner, 0..4),
            )
                .prop_map(|(name, attributes, children)| format!("<{name}{attributes}>{}</{name}>", children.concat()))
        })
    }

    fn edited(before: &str, at: usize, length: usize, put: &str) -> String {
        let mut start = at % (before.len() + 1);
        while !before.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + length).min(before.len());
        while !before.is_char_boundary(end) {
            end += 1;
        }
        let mut after = before.to_owned();
        after.replace_range(start..end, put);
        after
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]

        #[test]
        fn a_partial_read_gives_what_a_whole_one_does(
            parts in prop::collection::vec(element(), 1..6),
            edits in prop::collection::vec((any::<usize>(), 0usize..6, prop_oneof![Just(""), Just("z"), (0..PIECES.len()).prop_map(|i| PIECES.get(i).copied().unwrap_or_default())]), 1..4),
        ) {
            let mut before = format!("<r xmlns:p='u'>{}</r>", parts.concat());
            for (at, length, put) in edits {
                let after = edited(&before, at, length, put);
                check(&before, &after);
                before = after;
            }
        }

        #[test]
        fn and_so_it_does_for_any_text(
            before in prop::collection::vec(0..PIECES.len(), 0..30),
            at in any::<usize>(),
            length in 0usize..6,
            put in 0..PIECES.len(),
        ) {
            let text: String = before.iter().filter_map(|i| PIECES.get(*i).copied()).collect();
            let before = format!("<r><a>{text}</a><b>{}</b></r>", "b".repeat(text.len()));
            check(&before, &edited(&before, at, length, PIECES.get(put).copied().unwrap_or_default()));
        }
    }
}
