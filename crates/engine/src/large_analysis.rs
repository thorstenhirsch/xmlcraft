//! Large-file mode: an XML document too large for a syntax tree. Its well-formedness, its outline and what can be folded come from what
//! the parser reports as it reads; its DOCTYPE, schema hints and namespace are read from the head of the text, up to the end of the root
//! element's start tag. Nothing is checked against a DTD or a schema.

use std::ops::Range;

use xmlcraft_syntax::{Events, Limits, SyntaxKind, parse, read_events};

use crate::analysis::{Analysis, DoctypeIds, MAX_OUTLINE_ITEMS, OutlineItem, OutlineKind, Piece, count_children, label_of, preview_of};
use crate::folding::{FoldKind, FoldRange, Lines, MAX_FOLD_RANGES, element_fold, span_fold};
use crate::language::Language;

/// The longest head of a text read into a tree for its DOCTYPE and its root element's declarations.
const MAX_HEAD: usize = 16 * 1024 * 1024;
/// The most places kept for folds while reading (some are of ranges that start on a line already taken).
const MAX_FOLD_SLOTS: usize = 2 * MAX_FOLD_RANGES;
/// The most pieces of a leaf element's text looked at for its preview.
const MAX_PIECES: usize = 1000;

/// An element that is open.
#[derive(Default)]
struct Element {
    start: usize,
    /// Its place in the outline, when it has one.
    item: Option<usize>,
    start_tag: Option<Range<usize>>,
    end_tag: Option<Range<usize>>,
    end_name: Option<Range<usize>>,
    has_elements: bool,
    has_text: bool,
    /// The places of the element's text, and whether each is in a CDATA section.
    pieces: Vec<(Range<usize>, bool)>,
    /// The first `id`, `name` or `key` of the start tag, and its `match` and `mode` (what a template rule is known by).
    label: Option<String>,
    pattern: Option<String>,
    mode: Option<String>,
}

/// A node that is open.
struct Node {
    kind: SyntaxKind,
    start: usize,
    /// The place kept for what it folds.
    fold: Option<usize>,
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    nodes: Vec<Node>,
    elements: Vec<Element>,
    items: Vec<OutlineItem>,
    truncated: bool,
    lines: Lines<'a>,
    folds: Vec<Option<FoldRange>>,
    folds_truncated: bool,
    /// The name of the attribute being read, and its value.
    attribute: (Option<Range<usize>>, Option<Range<usize>>),
    template: Option<String>,
    /// Where the root element's start tag ends, and the first DOCTYPE (which a broken document may have after it).
    head: Option<usize>,
    doctype_end: Option<usize>,
}

impl Reader<'_> {
    fn parent(&self) -> Option<SyntaxKind> {
        self.nodes.last().map(|n| n.kind)
    }

    fn attribute_done(&mut self) {
        let (Some(name), Some(value)) = std::mem::take(&mut self.attribute) else { return };
        let (Some(name), Some(element)) = (self.text.get(name), self.elements.last_mut()) else { return };
        let slot = match name {
            "id" | "name" | "key" => &mut element.label,
            "match" => &mut element.pattern,
            "mode" => &mut element.mode,
            _ => return,
        };
        if slot.is_none() {
            *slot = self.text.get(value).and_then(label_of);
        }
    }

    /// The start tag of the innermost element is complete: its label is known.
    fn start_tag_done(&mut self, range: Range<usize>) {
        if self.head.is_none() {
            self.head = Some(range.end);
        }
        let Some(element) = self.elements.last_mut() else { return };
        if element.start_tag.is_some() {
            return;
        }
        if let Some(item) = element.item.and_then(|i| self.items.get_mut(i)) {
            item.start_tag = range.clone();
            item.label = element.label.take().or_else(|| {
                let pattern = element.pattern.take().filter(|_| self.template.as_deref() == Some(item.name.as_str()))?;
                Some(match element.mode.take() {
                    Some(mode) => format!("{pattern} ({mode})"),
                    None => pattern,
                })
            });
        }
        element.start_tag = Some(range);
    }

    fn element_done(&mut self, fold: Option<usize>) {
        let Some(element) = self.elements.pop() else { return };
        let range = element.start..self.at;
        if let (Some(slot), Some(start_tag), Some(end_tag)) = (fold, &element.start_tag, &element.end_tag) {
            let level = self.elements.len() + 1;
            self.keep(slot, element_fold(&self.lines, start_tag.end, end_tag.clone(), level));
        } else if let Some(slot) = fold {
            self.keep(slot, None);
        }
        let Some(item) = element.item.and_then(|i| self.items.get_mut(i)) else { return };
        item.range = range;
        item.end_tag = element.end_tag;
        item.end_name_range = element.end_name;
        (item.kind, item.preview) = if element.has_elements {
            (OutlineKind::Element, String::new())
        } else if !element.has_text {
            (OutlineKind::Empty, String::new())
        } else {
            let preview = preview_of(element.pieces.iter().filter_map(|(range, cdata)| {
                let text = self.text.get(range.clone())?;
                Some(if *cdata { Piece::Verbatim(text) } else { Piece::Written(text) })
            }));
            (if preview.is_empty() { OutlineKind::Empty } else { OutlineKind::Leaf }, preview)
        };
    }

    /// Fill the place kept for a fold; a place at the end that is of no use is given back.
    fn keep(&mut self, slot: usize, range: Option<FoldRange>) {
        if range.is_none() && slot + 1 == self.folds.len() {
            self.folds.pop();
        } else if let Some(place) = self.folds.get_mut(slot) {
            *place = range;
        }
    }
}

impl Events for Reader<'_> {
    fn start(&mut self, kind: SyntaxKind) {
        let mut fold = None;
        if matches!(kind, SyntaxKind::Element | SyntaxKind::Comment | SyntaxKind::CData | SyntaxKind::ProcessingInstruction | SyntaxKind::Doctype) {
            if self.folds.len() < MAX_FOLD_SLOTS {
                fold = Some(self.folds.len());
                self.folds.push(None);
            } else {
                self.folds_truncated = true;
            }
        }
        match kind {
            SyntaxKind::Element => {
                if let Some(parent) = self.elements.last_mut() {
                    parent.has_elements = true;
                    parent.pieces = Vec::new();
                }
                if self.items.len() >= MAX_OUTLINE_ITEMS {
                    self.truncated = true;
                }
                self.elements.push(Element { start: self.at, ..Element::default() });
            }
            SyntaxKind::Attribute => self.attribute = (None, None),
            SyntaxKind::AttrValue => self.attribute.1 = Some(self.at..self.at),
            _ => {}
        }
        self.nodes.push(Node { kind, start: self.at, fold });
    }

    fn finish(&mut self) {
        let Some(node) = self.nodes.pop() else { return };
        let range = node.start..self.at;
        match node.kind {
            SyntaxKind::Element => self.element_done(node.fold),
            SyntaxKind::StartTag => self.start_tag_done(range),
            SyntaxKind::EndTag => {
                if let Some(element) = self.elements.last_mut() {
                    element.end_tag.get_or_insert(range);
                }
            }
            SyntaxKind::AttrValue => self.attribute.1 = Some(range),
            SyntaxKind::Attribute => self.attribute_done(),
            SyntaxKind::Comment | SyntaxKind::CData | SyntaxKind::ProcessingInstruction | SyntaxKind::Doctype => {
                // (One inside an element is not the document's.)
                if node.kind == SyntaxKind::Doctype && self.elements.is_empty() {
                    self.doctype_end.get_or_insert(range.end);
                }
                if let Some(slot) = node.fold {
                    let kind = match node.kind {
                        SyntaxKind::Comment => FoldKind::Comment,
                        SyntaxKind::CData => FoldKind::Cdata,
                        SyntaxKind::ProcessingInstruction => FoldKind::ProcessingInstruction,
                        _ => FoldKind::Doctype,
                    };
                    self.keep(slot, span_fold(&self.lines, range, self.elements.len() + 1, kind));
                }
            }
            _ => {}
        }
    }

    fn token(&mut self, kind: SyntaxKind, text: &str) {
        let range = self.at..self.at.saturating_add(text.len());
        self.at = range.end;
        match (kind, self.parent()) {
            (SyntaxKind::Name, Some(SyntaxKind::StartTag)) => {
                let depth = self.elements.len().saturating_sub(1);
                let Some(element) = self.elements.last_mut() else { return };
                if element.item.is_none() && element.start_tag.is_none() && self.items.len() < MAX_OUTLINE_ITEMS {
                    element.item = Some(self.items.len());
                    self.items.push(OutlineItem {
                        depth,
                        name: text.to_owned(),
                        label: None,
                        range: element.start..range.end,
                        name_range: range.clone(),
                        start_tag: element.start..range.end,
                        end_tag: None,
                        end_name_range: None,
                        kind: OutlineKind::Empty,
                        children: 0,
                        preview: String::new(),
                    });
                }
            }
            (SyntaxKind::Name, Some(SyntaxKind::Attribute)) => {
                self.attribute.0.get_or_insert(range);
            }
            (SyntaxKind::Name, Some(SyntaxKind::EndTag)) => {
                if let Some(element) = self.elements.last_mut() {
                    element.end_name.get_or_insert(range);
                }
            }
            (SyntaxKind::Text | SyntaxKind::CharRef | SyntaxKind::EntityRef | SyntaxKind::Whitespace, Some(SyntaxKind::Element)) => {
                let Some(element) = self.elements.last_mut().filter(|e| !e.has_elements) else { return };
                element.has_text |= kind != SyntaxKind::Whitespace && !text.trim().is_empty();
                if element.pieces.len() < MAX_PIECES {
                    element.pieces.push((range, false));
                }
            }
            (SyntaxKind::CdataText, Some(SyntaxKind::CData)) => {
                let inside = self.nodes.len().checked_sub(2).and_then(|i| self.nodes.get(i)).map(|n| n.kind);
                let Some(element) = self.elements.last_mut().filter(|e| !e.has_elements && inside == Some(SyntaxKind::Element)) else { return };
                element.has_text |= !text.trim().is_empty();
                if element.pieces.len() < MAX_PIECES {
                    element.pieces.push((range, true));
                }
            }
            _ => {}
        }
    }
}

/// Analyse `text`, an XML document too large for a syntax tree.
pub(crate) fn analyze_large(text: &str, version: u64, limits: &Limits) -> Analysis {
    let mut reader = Reader {
        text,
        at: 0,
        nodes: Vec::new(),
        elements: Vec::new(),
        items: Vec::new(),
        truncated: false,
        lines: Lines::new(text),
        folds: Vec::new(),
        folds_truncated: false,
        attribute: (None, None),
        template: crate::xslt_complete::xslt_prefix(text).map(|p| if p.is_empty() { "template".to_owned() } else { format!("{p}:template") }),
        head: None,
        doctype_end: None,
    };
    let syntax = read_events(text, limits, &mut reader);
    let Reader { mut items, truncated, folds, mut folds_truncated, head, doctype_end, .. } = reader;
    count_children(&mut items);
    // Of ranges that start on the same line only the outer one is there.
    let mut ranges: Vec<FoldRange> = Vec::new();
    for range in folds.into_iter().flatten() {
        if ranges.last().is_none_or(|last| last.first_line < range.first_line) {
            if ranges.len() >= MAX_FOLD_RANGES {
                folds_truncated = true;
                break;
            }
            ranges.push(range);
        }
    }
    // (Without a root element the whole text is the head.)
    let head = Some(head.map_or(text.len(), |end| end.max(doctype_end.unwrap_or(0))))
        .filter(|end| *end <= MAX_HEAD)
        .and_then(|end| text.get(..end))
        .map(parse);
    let tree = head.as_ref().map(xmlcraft_syntax::Parse::syntax);
    let mut diagnostics = match &tree {
        Some(tree) => xmlcraft_dtd::problems_in_text(tree, text, &syntax),
        None => syntax,
    };
    diagnostics.sort_by_key(|d| (d.span.start, d.span.end));
    let parts = tree.as_ref().and_then(xmlcraft_dtd::doctype_parts);
    Analysis {
        version,
        language: Language::Xml,
        diagnostics,
        outline: items,
        outline_truncated: truncated,
        folds: ranges,
        folds_truncated,
        fold_anchors: Vec::new(),
        doctype: parts.as_ref().map(|p| p.range.clone()),
        doctype_ids: parts.map(|p| DoctypeIds { public: p.public, system: p.system }),
        schema_hints: tree.as_ref().map(xmlcraft_validate::schema_hints).unwrap_or_default(),
        root_namespace: tree.as_ref().and_then(xmlcraft_validate::root_namespace),
        skipped: None,
        large: true,
        relaxng: None,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::analysis::{MAX_ANALYSED_BYTES, Skipped, analyze, analyze_as};
    use crate::folding::fold_anchors;

    /// What large-file mode says about `text`, made to look like the analysis with a tree.
    fn large(text: &str) -> Analysis {
        let mut analysis = analyze_large(text, 1, &Limits::default());
        assert!(analysis.large);
        analysis.large = false;
        analysis.fold_anchors = fold_anchors(text, &analysis.folds);
        analysis
    }

    #[test]
    fn large_file_mode_says_what_the_tree_says() {
        for text in [
            "<a/>",
            "<?xml version=\"1.0\"?>\n<!DOCTYPE r [\n<!ENTITY e 'x'>\n<!ELEMENT r ANY>\n]>\n<r>&e;\n</r>\n",
            "<r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"r.xsd\" xmlns=\"urn:r\">\n  <a id=\"1\">one</a>\n  <b name='' key=\"k\">\n    <![CDATA[ x ]]>\n  </b>\n  <c>  <!-- a\n comment --> </c>\n  <?pi over\n lines?>\n</r>",
            "<xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">\n<xsl:template match=\"/\" mode=\"m\">\n<x/>\n</xsl:template>\n</xsl:stylesheet>",
            "<r><p id=\"a&amp;b\">&#65; &lt; &own;</p><q><![CDATA[&amp;]]></q></r>",
            // Broken: unclosed and stray tags, a bare ampersand, an undeclared prefix, an attribute twice.
            "<r>\n<a>\n<p:b x='1' x='2'>\n</r></q>& <",
            "",
            "text only",
            "<r></r><s>\n</s>",
        ] {
            assert_eq!(large(text), analyze(text, 1), "{text:?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(600))]
        #[test]
        fn and_on_any_pieces_of_markup(pieces in prop::collection::vec(prop::sample::select(vec![
            "<a", "<b", "</a>", "</b>", ">", "/>", " id=\"1\"", " match='m'", " x", "=", "\"", "'", "\n", "  ", "text", "&amp;", "&", "<",
            "<!--", "-->", "<![CDATA[", "]]>", "<?p ", "?>", "<!DOCTYPE r>", "é", "xmlns:p=\"u\"", "p:c",
        ]), 0..60)) {
            let text = pieces.concat();
            prop_assert_eq!(large(&text), analyze(&text, 1));
        }
    }

    #[test]
    fn a_document_over_the_limit_is_still_checked_and_outlined() {
        let row = "<row id=\"1\"><name>Widget</name><price>9.90</price></row>\n";
        let mut text = String::with_capacity(MAX_ANALYSED_BYTES + 4096);
        text.push_str("<rows>\n");
        while text.len() <= MAX_ANALYSED_BYTES {
            text.push_str(row);
        }
        text.push_str("<broken></rows>\n");
        let analysis = analyze(&text, 3);
        assert_eq!((analysis.large, analysis.skipped, analysis.version), (true, None, 3));
        assert_eq!(analysis.error_count(), 1, "{:?}", analysis.diagnostics);
        assert_eq!((analysis.outline[0].name.as_str(), analysis.outline_truncated), ("rows", true));
        assert_eq!((analysis.outline[1].label.as_deref(), analysis.outline[2].preview.as_str()), (Some("1"), "Widget"));
        assert_eq!(analysis.folds[0].first_line, 0);
        // What large-file mode does not read is still left alone.
        assert_eq!(analyze_as(Language::Dtd, &text, 1).skipped, Some(Skipped::TooLarge));
    }
}
