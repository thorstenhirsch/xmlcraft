//! Which anchor an alias stands for.

use std::collections::HashMap;
use std::ops::Range;

use saphyr_parser::{Event, Parser, Span as YamlSpan, SpannedEventReceiver};

use crate::parser::{Offsets, too_deep};

struct Finder<'a> {
    offsets: &'a Offsets<'a>,
    offset: usize,
    /// Where each anchored node starts, by the number the reader gives its anchor.
    anchored: HashMap<usize, usize>,
    /// The alias at the offset, and where the node it stands for starts.
    found: Option<(Range<usize>, usize)>,
}

impl<'input> SpannedEventReceiver<'input> for Finder<'_> {
    fn on_event(&mut self, event: Event<'input>, span: YamlSpan) {
        let anchor = match event {
            Event::Scalar(_, _, anchor, _) | Event::SequenceStart(anchor, _) | Event::MappingStart(anchor, _) => anchor,
            Event::Alias(id) => {
                let range = self.offsets.span(span);
                if self.found.is_none() && range.start <= self.offset && self.offset <= range.end {
                    self.found = self.anchored.get(&id).map(|start| (range, *start));
                }
                return;
            }
            _ => return,
        };
        if anchor != 0 {
            self.anchored.insert(anchor, self.offsets.span(span).start);
        }
    }
}

/// The `&name` that the alias `*name` at `offset` of `text` stands for: its place; none when there is no alias there.
pub fn anchor_of_alias(text: &str, offset: usize) -> Option<Range<usize>> {
    if too_deep(text).is_some() {
        return None;
    }
    let offsets = Offsets::new(text);
    let mut finder = Finder { offsets: &offsets, offset, anchored: HashMap::new(), found: None };
    // (A text that cannot be read to the end still says what came before.)
    let _ = Parser::new_from_str(text).load(&mut finder, true);
    let (alias, start) = finder.found?;
    let name = text.get(alias)?.trim_start_matches('*').trim();
    if name.is_empty() {
        return None;
    }
    // The anchor is written before its node: the nearest `&name` that ends there.
    let marked = format!("&{name}");
    let mut before = text.get(..start.saturating_add(marked.len()).min(text.len())).unwrap_or(text);
    while let Some(at) = before.rfind(&marked) {
        let end = at + marked.len();
        if text.get(end..).and_then(|t| t.chars().next()).is_none_or(|c| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '{' | '}')) {
            return Some(at..end);
        }
        before = before.get(..at)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the alias whose text is found last in `text` stands for.
    fn anchor(text: &str, alias: &str) -> Option<(usize, String)> {
        let at = text.rfind(alias)? + 1;
        anchor_of_alias(text, at).map(|range| (range.start, text.get(range).unwrap_or_default().to_owned()))
    }

    #[test]
    fn an_alias_leads_to_the_anchor_before_it() {
        let text = "a: &one 1\nb: &map # for x&one\n  k: v\nc: &oneish 2\nd: [*one, *map]\ne: *oneish\n";
        assert_eq!(anchor(text, "*one,"), Some((text.find("&one ").expect("there"), "&one".to_owned())));
        assert_eq!(anchor(text, "*map"), Some((text.find("&map").expect("there"), "&map".to_owned())));
        assert_eq!(anchor(text, "*oneish").map(|a| a.1), Some("&oneish".to_owned()));
        // An anchor that is given again stands for the later value from then on.
        let again = "a: &x 1\nb: *x\nc: &x 2\nd: *x\n";
        assert_eq!(anchor(again, "*x").map(|a| a.0), again.rfind("&x"));
        assert_eq!(anchor_of_alias(again, again.find("*x").expect("there")).map(|r| r.start), again.find("&x"));
    }

    #[test]
    fn what_is_no_alias_leads_nowhere() {
        for text in ["", "a: 1\n", "a: '*x'\n", "# *x\n", "a: *gone\n", "a: &x [*x]\n", "a: [\n"] {
            for offset in 0..=text.len() {
                if let Some(range) = anchor_of_alias(text, offset) {
                    assert!(text.get(range).is_some_and(|t| t.starts_with('&')), "{text:?} {offset}");
                }
            }
        }
        assert!(anchor_of_alias("a: '*x'\n", 5).is_none());
    }
}
