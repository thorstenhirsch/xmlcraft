//! The analysis of a DTD file on its own (`.dtd`, `.mod`, `.ent`): it is read as an external subset (XML 1.0 §2.8, `extSubset`), not as
//! an XML document. Its problems are the DTD reader's (`xmlcraft-dtd`), at their places in the text; its outline is what it declares,
//! in the order of the text; what can be folded is its comments, its declarations and conditional sections that go over lines.
//!
//! Nothing outside the text is read here: a module that references another through an external parameter entity is read with it when
//! the file is validated (F8, [`crate::validation`]). So the notes that something was not read, and that a parameter entity is not
//! declared where it may be declared in what was not read, are left to the validation.

use std::ops::Range;

use xmlcraft_dtd::{NoLoader, parse_dtd_file};
use xmlcraft_syntax::Code;

use crate::analysis::{Analysis, MAX_OUTLINE_ITEMS, OutlineItem, OutlineKind, Piece, preview_of};
use crate::folding::{FoldKind, FoldRange, Lines, MAX_FOLD_RANGES, span_fold};
use crate::language::Language;

/// Conditional sections nest at most this deep for folding (deeper ones are not offered as folds; the reader has its own limit).
const MAX_SECTION_DEPTH: usize = 256;

/// The source of the file itself in what [`parse_dtd_file`] gives.
const FILE: usize = 1;

pub(crate) fn analyze_dtd(text: &str, version: u64) -> Analysis {
    let parsed = parse_dtd_file(text, "", &mut NoLoader);
    let mut diagnostics: Vec<_> = parsed
        .diagnostics
        .into_iter()
        .filter(|d| d.source == FILE && !is_about_what_was_not_read(d.diagnostic.code) && !d.diagnostic.code.is_validity())
        .map(|d| {
            let mut diagnostic = d.diagnostic;
            let start = diagnostic.span.start.min(text.len());
            diagnostic.span = start..diagnostic.span.end.clamp(start, text.len());
            diagnostic
        })
        .collect();
    diagnostics.sort_by_key(|d| (d.span.start, d.span.end));
    let outline = outline(&parsed.dtd, text);
    let outline_truncated = outline.len() >= MAX_OUTLINE_ITEMS;
    let (folds, folds_truncated) = folds(text);
    Analysis {
        version,
        language: Language::Dtd,
        diagnostics,
        outline,
        outline_truncated,
        folds,
        folds_truncated,
        fold_anchors: Vec::new(),
        doctype: None,
        doctype_ids: None,
        schema_hints: Vec::new(),
        root_namespace: None,
        skipped: None,
        large: false,
        relaxng: None,
    }
}

/// A note that depends on what is outside the file (which the validation reads).
pub(crate) fn is_about_what_was_not_read(code: Code) -> bool {
    matches!(code, Code::DtdExternalNotRead | Code::DtdUndeclaredPeUnread)
}

/// What the file declares, in the order of the text: elements, attribute lists, entities, parameter entities and notations.
fn outline(dtd: &xmlcraft_dtd::Dtd, text: &str) -> Vec<OutlineItem> {
    let mut found: Vec<(Range<usize>, String, &'static str)> = Vec::new();
    let mut add = |place: &xmlcraft_dtd::Place, name: String, label: &'static str| {
        if place.source == FILE && found.len() < MAX_OUTLINE_ITEMS {
            found.push((place.range.clone(), name, label));
        }
    };
    for e in &dtd.elements {
        add(&e.place, e.name.clone(), "element");
    }
    for a in &dtd.attlists {
        add(&a.place, a.element.clone(), "attributes");
    }
    for e in &dtd.general_entities {
        add(&e.place, e.name.clone(), "entity");
    }
    for e in &dtd.parameter_entities {
        add(&e.place, e.name.clone(), "parameter entity");
    }
    for n in &dtd.notations {
        add(&n.place, n.name.clone(), "notation");
    }
    found.sort_by_key(|(range, ..)| (range.start, range.end));
    found
        .into_iter()
        .map(|(range, name, label)| {
            let start = range.start.min(text.len());
            let range = start..range.end.clamp(start, text.len());
            let name_range = name_in(text, &range, &name);
            let preview = text
                .get(name_range.end.max(range.start)..range.end)
                .map(|rest| preview_of([Piece::Verbatim(rest.strip_suffix('>').unwrap_or(rest))]))
                .unwrap_or_default();
            let name = if label == "parameter entity" { format!("%{name};") } else { name };
            OutlineItem {
                depth: 0,
                name,
                label: Some(label.to_owned()),
                range: range.clone(),
                name_range,
                start_tag: range,
                end_tag: None,
                end_name_range: None,
                kind: OutlineKind::Leaf,
                children: 0,
                preview,
            }
        })
        .collect()
}

/// Where `name` is written in the declaration at `range`: after its keyword (`<!ELEMENT name`). A declaration that came from the text
/// of a parameter entity is where the reference is, and its name may not be there: then the start of the range.
fn name_in(text: &str, range: &Range<usize>, name: &str) -> Range<usize> {
    let none = range.start..range.start;
    let Some(declaration) = text.get(range.clone()) else { return none };
    // (A declaration starts `<!KEYWORD`: the name is after the first white space.)
    let Some(after_keyword) = declaration.find(|c: char| c.is_ascii_whitespace()) else { return none };
    let Some(rest) = declaration.get(after_keyword..) else { return none };
    match rest.find(name) {
        Some(at) if !name.is_empty() => {
            let start = range.start.saturating_add(after_keyword).saturating_add(at);
            start..start.saturating_add(name.len())
        }
        _ => none,
    }
}

/// What can be folded: comments, processing instructions, declarations and conditional sections that go over lines, in the order they
/// start (one for each line, the outermost). One pass over the text; literals are skipped inside declarations, so a `>` in a value does
/// not end one.
fn folds(text: &str) -> (Vec<FoldRange>, bool) {
    let lines = Lines::new(text);
    let bytes = text.as_bytes();
    let mut found: Vec<FoldRange> = Vec::new();
    let mut truncated = false;
    // The starts of the conditional sections that are open, and how many more are open past the depth that is kept.
    let mut sections: Vec<usize> = Vec::new();
    let mut too_deep = 0usize;
    let mut push = |range: Option<FoldRange>, found: &mut Vec<FoldRange>| {
        if let Some(range) = range {
            if found.len() >= MAX_FOLD_RANGES {
                truncated = true;
            } else {
                found.push(range);
            }
        }
    };
    let mut at = 0usize;
    while at < bytes.len() {
        let rest = bytes.get(at..).unwrap_or_default();
        let level = sections.len().saturating_add(1);
        if rest.starts_with(b"<!--") {
            let end = find(bytes, at.saturating_add(4), b"-->").map_or(bytes.len(), |e| e.saturating_add(3));
            push(span_fold(&lines, at..end, level, FoldKind::Comment), &mut found);
            at = end;
        } else if rest.starts_with(b"<![") {
            if sections.len() < MAX_SECTION_DEPTH {
                sections.push(at);
            } else {
                too_deep = too_deep.saturating_add(1);
            }
            at = at.saturating_add(3);
        } else if rest.starts_with(b"]]>") {
            let end = at.saturating_add(3);
            if too_deep > 0 {
                too_deep -= 1;
            } else if let Some(start) = sections.pop() {
                push(span_fold(&lines, start..end, sections.len().saturating_add(1), FoldKind::Section), &mut found);
            }
            at = end;
        } else if rest.starts_with(b"<?") {
            let end = find(bytes, at.saturating_add(2), b"?>").map_or(bytes.len(), |e| e.saturating_add(2));
            push(span_fold(&lines, at..end, level, FoldKind::ProcessingInstruction), &mut found);
            at = end;
        } else if rest.starts_with(b"<!") {
            let end = declaration_end(bytes, at.saturating_add(2));
            push(span_fold(&lines, at..end, level, FoldKind::Declaration), &mut found);
            at = end;
        } else {
            at = at.saturating_add(1);
        }
    }
    // A section closes after what is in it: the order of the text is the order of the first lines, the outer one first.
    found.sort_by_key(|r| (r.first_line, std::cmp::Reverse(r.last_line)));
    found.dedup_by_key(|r| r.first_line);
    (found, truncated)
}

/// Where `needle` is in `bytes` at or after `from`.
fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let hay = bytes.get(from..)?;
    hay.windows(needle.len()).position(|w| w == needle).map(|p| p.saturating_add(from))
}

/// Where the declaration whose keyword starts at `from` ends: after its `>`, a quoted literal skipped; at a `<` that starts something
/// else (a declaration left open), or the end of the text.
fn declaration_end(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    let mut quote: Option<u8> = None;
    while let Some(&b) = bytes.get(at) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return at.saturating_add(1),
            None if b == b'<' => return at,
            None => {}
        }
        at = at.saturating_add(1);
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze_as;

    const NOTE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <!-- A note -->\n\
        <!ENTITY % text \"#PCDATA\">\n\
        <!ENTITY copy \"&#169;\">\n\
        <!ELEMENT note (to, body)>\n\
        <!ELEMENT to (%text;)*>\n\
        <!ELEMENT body (#PCDATA | b)*>\n\
        <!ELEMENT b (#PCDATA)>\n\
        <!ATTLIST note\n  id ID #IMPLIED\n  lang CDATA \"en>\">\n\
        <![INCLUDE[\n<!ELEMENT extra EMPTY>\n]]>\n\
        <![IGNORE[\n<!ELEMENT gone EMPTY>\n]]>\n\
        <!NOTATION gif SYSTEM \"image/gif\">\n";

    #[test]
    fn a_valid_dtd_file_has_no_problems_and_its_declarations_are_its_outline() {
        let a = analyze_as(Language::Dtd, NOTE, 3);
        assert_eq!((a.language, a.version), (Language::Dtd, 3));
        assert_eq!(a.diagnostics, Vec::new(), "{:?}", a.diagnostics);
        let items: Vec<(&str, &str)> = a.outline.iter().map(|i| (i.name.as_str(), i.label.as_deref().unwrap_or(""))).collect();
        assert_eq!(
            items,
            [
                ("%text;", "parameter entity"),
                ("copy", "entity"),
                ("note", "element"),
                ("to", "element"),
                ("body", "element"),
                ("b", "element"),
                ("note", "attributes"),
                ("extra", "element"),
                ("gif", "notation"),
            ]
        );
        for item in &a.outline {
            let written = NOTE.get(item.name_range.clone()).unwrap_or_default();
            assert_eq!(item.name.trim_start_matches('%').trim_end_matches(';'), written, "{item:?}");
        }
        let body = a.outline.iter().find(|i| i.name == "body").map(|i| i.preview.as_str());
        assert_eq!(body, Some("(#PCDATA | b)*"));
    }

    #[test]
    fn problems_are_reported_where_they_are_and_not_as_an_xml_document_would_have_them() {
        let text = "<!ELEMENT a (b, c>\n<!ELEMENT b EMPTY>\n<!ATTLIST b x CDATA>\n";
        let a = analyze_as(Language::Dtd, text, 1);
        assert!(!a.diagnostics.is_empty());
        assert!(a.diagnostics.iter().all(|d| d.code.key().starts_with("dtd.")), "{:?}", a.diagnostics);
        let lines: Vec<usize> = a.diagnostics.iter().map(|d| text.get(..d.span.start).unwrap_or_default().matches('\n').count()).collect();
        assert_eq!(lines.first(), Some(&0), "the open group is on the first line: {:?}", a.diagnostics);
        assert!(lines.contains(&2), "the attribute with no default is on the third line: {:?}", a.diagnostics);
        assert!(!lines.contains(&1), "the second line is right: {:?}", a.diagnostics);
    }

    #[test]
    fn a_module_that_uses_what_another_declares_is_not_wrong_by_itself() {
        // (A module of a larger DTD uses parameter entities its driver declares, and loads others.)
        let text = "<!ENTITY % common SYSTEM \"common.mod\">\n%common;\n<!ELEMENT p (%inline;)*>\n";
        let a = analyze_as(Language::Dtd, text, 1);
        assert_eq!(a.diagnostics, Vec::new());
    }

    #[test]
    fn comments_declarations_and_sections_over_lines_fold() {
        let a = analyze_as(Language::Dtd, NOTE, 1);
        let folds: Vec<(usize, usize, FoldKind)> = a.folds.iter().map(|f| (f.first_line, f.last_line, f.kind)).collect();
        assert_eq!(folds, [(8, 10, FoldKind::Declaration), (11, 13, FoldKind::Section), (14, 16, FoldKind::Section)]);
    }

    #[test]
    fn broken_and_odd_texts_are_read_without_a_panic() {
        for text in [
            "",
            "<",
            "<!",
            "<![",
            "]]>",
            "<!--",
            "<?",
            "<!ELEMENT",
            "<!ATTLIST a b CDATA '",
            "%;",
            "%a",
            "é<!ELEMENT é ANY>",
            "<![INCLUDE[<![IGNORE[",
        ] {
            let a = analyze_as(Language::Dtd, text, 1);
            for d in &a.diagnostics {
                assert!(d.span.start <= d.span.end && d.span.end <= text.len(), "{text:?}: {d:?}");
            }
        }
        let deep = "<![INCLUDE[".repeat(1000) + &"]]>".repeat(1000);
        let _ = analyze_as(Language::Dtd, &deep, 1);
    }
}
