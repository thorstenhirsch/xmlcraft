//! Large-file mode for JSON and JSON Lines: a text too large to be kept as a tree. Its problems, its outline and what can be folded
//! come from what the reader tells as it goes, and are those the analysis of a smaller text has. Nothing is checked against a schema.

use std::ops::Range;

use xmlcraft_json_syntax::{Code, Diagnostic, Key, Listener, Options, Value, lines, read};

use crate::analysis::{Analysis, MAX_OUTLINE_ITEMS, OutlineItem, OutlineKind, count_children};
use crate::folding::{FoldKind, FoldRange, Lines, MAX_FOLD_RANGES};
use crate::json_analysis::{kind_of, label_of};
use crate::language::{JsonFlavor, Language};

/// The most places kept for folds while reading.
const MAX_FOLD_SLOTS: usize = 2 * MAX_FOLD_RANGES;

/// An object or array that is open.
struct Frame {
    object: bool,
    start: usize,
    /// How many values it has had (what an item of an array is numbered by).
    items: usize,
    /// Its place in the outline, when it has one.
    item: Option<usize>,
    /// It is the value of a line of JSON Lines (whose item has no closing bracket of its own).
    line: bool,
    /// The place kept for its fold.
    fold: Option<usize>,
}

struct Reader<'a> {
    text: &'a str,
    lines: Lines<'a>,
    /// Where the text being read starts in the whole text (a line of JSON Lines).
    base: usize,
    /// The number of that line, for JSON Lines: its value is an item of the outline.
    line: Option<usize>,
    open: Vec<Frame>,
    outline: Vec<OutlineItem>,
    outline_truncated: bool,
    folds: Vec<Option<FoldRange>>,
    folds_truncated: bool,
}

/// What a value is called in the outline, and where: none for the value of a text, and for the scalars of an array.
struct Named {
    depth: usize,
    name: String,
    name_range: Range<usize>,
}

impl Reader<'_> {
    /// The place in the outline of a value that starts at `start`, as `key` or as the next item of what is open.
    fn place(&mut self, start: usize, key: Option<Key<'_>>, container: bool) -> Option<Named> {
        // (The lines of JSON Lines are items themselves: what is in them is a level further in.)
        let depth = self.open.len().saturating_sub(1) + usize::from(self.line.is_some());
        let base = self.base;
        let Some(parent) = self.open.last_mut() else {
            let number = self.line?;
            return Some(Named { depth: 0, name: format!("#{number}"), name_range: base..base });
        };
        let index = parent.items;
        parent.items = parent.items.saturating_add(1);
        match key {
            Some(key) if parent.object => Some(Named { depth, name: key.name.to_owned(), name_range: base + key.span.start..base + key.span.end }),
            // The items of an array of scalars would drown the outline; the containers and their places are enough.
            _ if container => Some(Named { depth, name: format!("[{index}]"), name_range: start..start }),
            _ => None,
        }
    }

    /// Put `item` in the outline; its place in it.
    fn push(&mut self, item: OutlineItem) -> Option<usize> {
        if self.outline.len() >= MAX_OUTLINE_ITEMS {
            self.outline_truncated = true;
            return None;
        }
        self.outline.push(item);
        Some(self.outline.len() - 1)
    }

    /// The fold of the object or array `frame`, which ends at `end`, when it goes over lines and is closed.
    fn fold_of(&self, frame: &Frame, end: usize) -> Option<FoldRange> {
        let closer = if frame.object { '}' } else { ']' };
        let text = self.text.get(frame.start..end)?;
        if text.len() < 2 || !text.ends_with(closer) {
            return None;
        }
        let (first, close) = (self.lines.line_of(frame.start), self.lines.line_of(end - 1));
        if close <= first {
            return None;
        }
        let line = self.lines.text_of(close)?;
        let before_blank = self.lines.is_blank(line.start, end - 1).unwrap_or(false);
        // With something before the bracket on its line, that line is hidden with the content, and what follows it must be nothing
        // but a comma.
        let after = self.text.get(end.min(line.end)..line.end).unwrap_or_default().trim();
        let last = if before_blank {
            close - 1
        } else if after.is_empty() || after == "," {
            close
        } else {
            return None;
        };
        let kind = if frame.object { FoldKind::Object } else { FoldKind::Array };
        (last > first).then_some(FoldRange { first_line: first, last_line: last, end_line: close, level: self.open.len() + 1, kind })
    }
}

impl Listener for Reader<'_> {
    fn open(&mut self, object: bool, start: usize, key: Option<Key<'_>>) {
        let start = self.base + start;
        let line = self.line.is_some() && self.open.is_empty();
        let named = self.place(start, key, true);
        let item = named.and_then(|named| {
            let range = start..start;
            self.push(OutlineItem {
                depth: named.depth,
                name: named.name,
                preview: String::new(),
                label: None,
                range,
                name_range: named.name_range,
                start_tag: start..start + 1,
                end_tag: None,
                end_name_range: None,
                kind: if object { OutlineKind::Object } else { OutlineKind::Array },
                children: 0,
            })
        });
        let fold = (self.folds.len() < MAX_FOLD_SLOTS).then(|| {
            self.folds.push(None);
            self.folds.len() - 1
        });
        self.open.push(Frame { object, start, items: 0, item, line, fold });
    }

    fn close(&mut self, end: usize) {
        let end = self.base + end;
        let Some(frame) = self.open.pop() else { return };
        let closer = if frame.object { '}' } else { ']' };
        let closed = self.text.get(frame.start..end).is_some_and(|t| t.len() > 1 && t.ends_with(closer));
        if let Some(item) = frame.item.and_then(|at| self.outline.get_mut(at)) {
            item.range = frame.start..end;
            item.end_tag = (closed && !frame.line).then(|| end.saturating_sub(1)..end);
        }
        let fold = self.fold_of(&frame, end);
        match (frame.fold, fold) {
            (Some(at), Some(fold)) => {
                if let Some(slot) = self.folds.get_mut(at) {
                    *slot = Some(fold);
                }
            }
            // Nothing to fold: the place is given back when it is the last one (most values are on a line of their own).
            (Some(at), None) => {
                if at + 1 == self.folds.len() {
                    self.folds.pop();
                }
            }
            (None, Some(_)) => self.folds_truncated = true,
            (None, None) => {}
        }
    }

    fn scalar(&mut self, value: &Value, key: Option<Key<'_>>) {
        let span = self.base + value.span.start..self.base + value.span.end;
        let Some(named) = self.place(span.start, key, false) else { return };
        let label = label_of(value);
        // (The value of a line of JSON Lines has its own place, and is shown by its first byte; a member's starts with its name.)
        let line = self.open.is_empty();
        let range = if line { span.clone() } else { named.name_range.start.min(span.start)..span.end.max(named.name_range.end) };
        self.push(OutlineItem {
            depth: named.depth,
            name: named.name,
            preview: label.clone().unwrap_or_default(),
            label,
            range,
            name_range: named.name_range,
            start_tag: if line { span.start..(span.start + 1).min(span.end) } else { span },
            end_tag: None,
            end_name_range: None,
            kind: kind_of(&value.data),
            children: 0,
        });
    }
}

/// Analyse `text`, JSON of `flavor`, without keeping a tree of it.
pub(crate) fn analyze_large_json(text: &str, version: u64, flavor: JsonFlavor) -> Analysis {
    let options = Options { dialect: flavor.dialect(), ..Options::default() };
    let mut reader = Reader {
        text,
        lines: Lines::new(text),
        base: 0,
        line: None,
        open: Vec::new(),
        outline: Vec::new(),
        outline_truncated: false,
        folds: Vec::new(),
        folds_truncated: false,
    };
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut capped = false;
    if flavor == JsonFlavor::Lines {
        for (range, content) in lines(text) {
            reader.base = range.start;
            reader.line = Some(reader.lines.line_of(range.start) + 1);
            reader.open.clear();
            let found = read(content, &options, &mut reader);
            // The cap is for the whole text, not for each line.
            let room = options.max_diagnostics.saturating_sub(diagnostics.len());
            capped |= found.len() > room;
            diagnostics.extend(found.into_iter().take(room).map(|mut d| {
                d.span = d.span.start + range.start..d.span.end + range.start;
                d
            }));
        }
    } else {
        diagnostics = read(text, &options, &mut reader);
    }
    let Reader { mut outline, outline_truncated, folds: slots, mut folds_truncated, .. } = reader;
    count_children(&mut outline);
    diagnostics.sort_by_key(|d| (d.span.start, d.span.end));
    if capped {
        diagnostics.push(Diagnostic::new(Code::TooManyDiagnostics, text.len()..text.len(), vec![]));
    }
    // One mark to click on a line: of folds that start on the same line only the outer one, which came first, is kept.
    let mut folds: Vec<FoldRange> = Vec::new();
    for fold in slots.into_iter().flatten() {
        if folds.last().is_some_and(|last| last.first_line >= fold.first_line) {
            continue;
        }
        if folds.len() >= MAX_FOLD_RANGES {
            folds_truncated = true;
            break;
        }
        folds.push(fold);
    }
    Analysis { diagnostics, outline, outline_truncated, folds, folds_truncated, large: true, ..Analysis::empty(version, Language::Json(flavor)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze_as;

    /// The large reading says about a text what the reading that keeps a tree says.
    fn same(flavor: JsonFlavor, text: &str) {
        let tree = analyze_as(Language::Json(flavor), text, 1);
        let mut large = analyze_large_json(text, 1, flavor);
        assert!(large.large);
        large.large = false;
        large.fold_anchors.clone_from(&tree.fold_anchors);
        assert_eq!(large.diagnostics, tree.diagnostics, "{text:?}");
        assert_eq!(large.outline, tree.outline, "{text:?}");
        assert_eq!(large.folds, tree.folds, "{text:?}");
    }

    #[test]
    fn a_large_text_is_read_as_a_smaller_one_is() {
        for text in [
            "",
            "  ",
            "1",
            "\"a\"",
            "[]",
            "{}",
            r#"{"a": 1, "b": [1, 2, {"c": null}], "d": {}, "e": "x"}"#,
            "{\n  \"a\": {\n    \"b\": [\n      1,\n      [2,\n 3]\n    ]\n  },\n  \"c\": true\n}\n",
            "[{\n\"a\": 1\n}, {\n\"a\": 2\n}]",
            "[[\n1\n]]",
            // Broken ones: unclosed, a missing value, a wrong bracket, a name twice, trailing commas and content.
            "{\"a\": [1, {\"b\": 2",
            "{\"a\": , \"b\" 2, c: 3,}",
            "[1, 2}, 3] 4",
            "{\"a\": 1, \"a\": 2, \"a\": 3}",
            "[,1,,]",
            "{\"a\"",
            "{1: 2}",
            "tru",
        ] {
            for flavor in [JsonFlavor::Json, JsonFlavor::Jsonc, JsonFlavor::Json5] {
                same(flavor, text);
            }
        }
    }

    #[test]
    fn large_json_lines_are_read_as_smaller_ones_are() {
        for text in ["", "{\"a\": 1}\n\n[1, {\"b\": 2}]\r\n3\n\"s\"\n", "{\"a\": \nx\n{}", "[\n]\n"] {
            same(JsonFlavor::Lines, text);
        }
    }

    proptest::proptest! {
        /// Whatever the text, the two readings say the same about it.
        #[test]
        fn whatever_the_text_the_two_readings_agree(
            pieces in proptest::collection::vec(
                proptest::sample::select(&["{", "}", "[", "]", ",", ":", "\"a\"", "\"b\"", "1", "true", " ", "\n", "/*", "*/", "//", "'", "\"", "x", "é", "\\"][..]),
                0..40,
            )
        ) {
            let text = pieces.concat();
            for flavor in [JsonFlavor::Json, JsonFlavor::Jsonc, JsonFlavor::Json5, JsonFlavor::Lines] {
                same(flavor, &text);
            }
        }
    }

    #[test]
    fn deep_and_wide_texts_are_read_without_a_tree() {
        same(JsonFlavor::Json, &format!("{}1{}", "[".repeat(600), "]".repeat(600)));
        let wide: Vec<String> = (0..2_000).map(|i| format!("\"k{}\": {i}", i % 1_500)).collect();
        same(JsonFlavor::Json, &format!("{{\n{}\n}}", wide.join(",\n")));
    }
}
