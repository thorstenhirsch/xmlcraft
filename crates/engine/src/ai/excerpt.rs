//! The parts of a document that a question about its problems needs, with their line numbers.

use std::ops::Range;

use xmlcraft_syntax::Diagnostic;

/// A document up to this long is sent whole; of a longer one, only the places around the problems.
pub const WHOLE_DOCUMENT_BYTES: usize = 16 * 1024;

/// The most of a document that is sent.
const MAX_EXCERPT_BYTES: usize = 60 * 1024;

/// How far around a problem a long document is shown: this many lines, and no more than this many bytes on each side (a minified
/// document is one line).
const CONTEXT_LINES: usize = 12;
const CONTEXT_BYTES: usize = 1500;

/// Where each line of `text` starts.
pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

/// The line (from 0) that `offset` is on.
pub(crate) fn line_at(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|s| *s <= offset).saturating_sub(1)
}

pub(crate) fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

pub(crate) fn ceil_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

/// The parts of `text` to send for `problems`, ascending and apart.
pub(crate) fn excerpts(text: &str, starts: &[usize], problems: &[Diagnostic]) -> Vec<Range<usize>> {
    if text.len() <= WHOLE_DOCUMENT_BYTES {
        return std::iter::once(0..text.len()).collect();
    }
    // The start of the document says what it is: the root element and its namespaces.
    let head_end = starts.get(5).copied().unwrap_or(text.len()).min(CONTEXT_BYTES);
    let mut ranges: Vec<Range<usize>> = std::iter::once(0..floor_boundary(text, head_end)).collect();
    for p in problems {
        let at = floor_boundary(text, p.span.start);
        let line = line_at(starts, at);
        let first = starts.get(line.saturating_sub(CONTEXT_LINES)).copied().unwrap_or(0);
        let last = starts.get(line.saturating_add(CONTEXT_LINES + 1)).copied().unwrap_or(text.len());
        let from = floor_boundary(text, first.max(at.saturating_sub(CONTEXT_BYTES)));
        let to = ceil_boundary(text, last.min(at.saturating_add(CONTEXT_BYTES)));
        ranges.push(from..to);
    }
    ranges.sort_by_key(|r| r.start);
    let mut joined: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => joined.push(range),
        }
    }
    let mut room = MAX_EXCERPT_BYTES;
    joined.retain_mut(|range| {
        let end = floor_boundary(text, range.end.min(range.start.saturating_add(room)));
        room = room.saturating_sub(end.saturating_sub(range.start));
        range.end = end;
        range.end > range.start
    });
    joined
}

/// The excerpts of `text` with each line's number before it.
pub(crate) fn numbered(text: &str, starts: &[usize], ranges: &[Range<usize>]) -> String {
    let mut out = String::new();
    for (i, range) in ranges.iter().enumerate() {
        if i > 0 {
            out.push_str("…\n");
        }
        let Some(part) = text.get(range.clone()) else { continue };
        let first = line_at(starts, range.start);
        for (n, line) in part.split_inclusive('\n').enumerate() {
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            out.push_str(&format!("{}| {line}\n", first + n + 1));
        }
    }
    out
}
