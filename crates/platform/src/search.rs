//! Find across the files of a folder: the files under it that a name pattern admits are read (the same size limit and decoding as
//! opening one; a file that is not text is skipped) and searched with the matcher of the editor, so a text or a regular expression finds
//! the same things here as in one document. A file that is open in the editor is searched as it is there ([`OpenText`]), unsaved edits
//! and all. Files are only read, never changed (replacing is [`crate::replace`]), and the folder is walked as [`crate::walk`] says
//! (links are not followed). The search is bounded in files, hits and the text each hit shows.

use std::ops::Range;
use std::path::{Path, PathBuf};

use xmlcraft_editor::find::{Matcher, Query, QueryError};
use xmlcraft_engine::schemastore::glob_match;
use xmlcraft_text::eol::Eol;

/// A document that is open in the editor: its text is what is searched and replaced, not the file's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenText {
    /// The file it was opened from, as the editor holds it.
    pub path: PathBuf,
    /// The same file by its real path ([`real_path`]), so that it is known however it is spelled (`.`, `..`, relative, through a link).
    real: PathBuf,
    pub text: String,
    /// The line ending the document writes new lines with.
    pub eol: Eol,
    /// Which version of the document `text` is (the editor's state), so that edits worked out from it are only made to that version.
    pub version: u64,
}

impl OpenText {
    pub fn new(path: PathBuf, text: String, eol: Eol, version: u64) -> Self {
        let real = real_path(&path);
        Self { path, real, text, eol, version }
    }

    /// The real path of the file ([`real_path`]).
    pub(crate) fn real(&self) -> &Path {
        &self.real
    }
}

/// The real path of `path`: absolute, with `.`, `..` and links resolved, so that two spellings of one file compare equal. A path that
/// cannot be resolved (it is gone) is taken as it is.
pub fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether the file at `path` is under `folder`, both taken by their real paths ([`real_path`]): how the callers pick the open documents a
/// search or a replace in `folder` reads.
pub fn is_under(path: &Path, folder: &Path) -> bool {
    real_path(path).starts_with(real_path(folder))
}

/// What to look for and where.
#[derive(Clone, Debug)]
pub struct Options {
    pub query: Query,
    /// File name patterns separated by `;` or `,` (`*.xml;*.xsd`); empty: every file.
    pub glob: String,
    /// The most files searched.
    pub max_files: usize,
    /// The most hits listed in all.
    pub max_hits: usize,
    /// The documents open in the editor, searched instead of their files.
    pub open: Vec<OpenText>,
}

impl Options {
    pub fn new(query: Query) -> Self {
        Self { query, glob: String::new(), max_files: 5_000, max_hits: 2_000, open: Vec::new() }
    }

    /// Whether a file with this name is one to search.
    pub(crate) fn admits(&self) -> impl Fn(&str) -> bool + '_ {
        let patterns: Vec<&str> = self.glob.split([';', ',']).map(str::trim).filter(|p| !p.is_empty()).collect();
        move |name: &str| patterns.is_empty() || patterns.iter().any(|p| glob_match(p, name))
    }

    /// The open document that is the file at `path`, if any: the same path, or the same file by its real path.
    pub(crate) fn open_document(&self, path: &Path) -> Option<&OpenText> {
        if self.open.is_empty() {
            return None;
        }
        if let Some(open) = self.open.iter().find(|o| o.path == path) {
            return Some(open);
        }
        let real = real_path(path);
        self.open.iter().find(|o| o.real == real)
    }
}

/// One match: where it is (from 1; the column counts characters), the line it is on (cut after [`MAX_LINE`] characters) and what
/// matched (cut the same way).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    pub column: usize,
    pub text: String,
    pub matched: String,
    /// The match with a little of the text around it, so that what a replacement makes of it can be shown ([`preview`]) without the file.
    window: Option<Window>,
}

/// A match and up to [`WINDOW_CONTEXT`] bytes on either side of it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Window {
    text: String,
    at: Range<usize>,
}

/// How much of the text on either side of a match a hit keeps (bytes), for `\b`, `^` and `$` to see what they see in the file.
const WINDOW_CONTEXT: usize = 64;
/// The longest match a hit keeps for [`preview`] (bytes).
const MAX_WINDOW_MATCH: usize = 4096;

/// The hits of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
    /// The file is open in the editor, and its text there was searched.
    pub open: bool,
}

/// What the search found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The files with hits, in the order of the walk.
    pub files: Vec<FileHits>,
    /// How many files were read.
    pub searched: usize,
    /// Files that were not text (or had bytes that are not valid in their encoding) or could not be read.
    pub skipped: usize,
    /// There is more than was listed: the walk or the number of hits reached its limit.
    pub truncated: bool,
}

/// The longest line shown with a hit, in characters.
pub const MAX_LINE: usize = 200;

/// The first `MAX_LINE` characters of `text`.
pub(crate) fn cut(text: &str) -> String {
    text.chars().take(MAX_LINE).collect()
}

/// Lines and columns of offsets in a text, asked for in increasing order and worked out in one pass.
pub(crate) struct Lines<'t> {
    text: &'t str,
    line: usize,
    line_start: usize,
    scanned: usize,
}

impl<'t> Lines<'t> {
    pub(crate) fn new(text: &'t str) -> Self {
        Self { text, line: 1, line_start: 0, scanned: 0 }
    }

    /// The line (from 1), the column (from 1, in characters) and the line itself (without its ending) of `offset`, which is not before
    /// the offset asked for last.
    pub(crate) fn at(&mut self, offset: usize) -> (usize, usize, &'t str) {
        let text = self.text;
        if let Some(chunk) = text.get(self.scanned..offset) {
            for (i, b) in chunk.bytes().enumerate() {
                if b == b'\n' {
                    self.line += 1;
                    self.line_start = self.scanned + i + 1;
                }
            }
            self.scanned = offset;
        }
        let column = text.get(self.line_start..offset).map_or(1, |s| s.chars().count() + 1);
        let end = text.get(self.line_start..).and_then(|r| r.find('\n')).map_or(text.len(), |n| self.line_start + n);
        (self.line, column, text.get(self.line_start..end).unwrap_or_default().trim_end_matches('\r'))
    }
}

/// The byte offset of `line` and `column` (both from 1, the column in characters) in `text`, if the line has that many characters (a
/// column just after the last character is the end of the line).
pub(crate) fn offset_of(text: &str, line: usize, column: usize) -> Option<usize> {
    // Lines count from 1: a line 0 is no place (not the first line).
    if line == 0 {
        return None;
    }
    let mut start = 0usize;
    for _ in 1..line {
        start = start.checked_add(text.get(start..)?.find('\n')?)?.checked_add(1)?;
    }
    let rest = text.get(start..)?;
    let line_text = rest.split('\n').next().unwrap_or_default();
    let steps = column.checked_sub(1)?;
    let within = line_text.char_indices().map(|(i, _)| i).chain(std::iter::once(line_text.len())).nth(steps)?;
    start.checked_add(within)
}

/// The window of a match, `None` for one longer than [`MAX_WINDOW_MATCH`].
fn window(text: &str, range: &Range<usize>) -> Option<Window> {
    if range.len() > MAX_WINDOW_MATCH {
        return None;
    }
    let mut from = range.start.saturating_sub(WINDOW_CONTEXT);
    while from > 0 && !text.is_char_boundary(from) {
        from -= 1;
    }
    let mut to = range.end.saturating_add(WINDOW_CONTEXT).min(text.len());
    while to < text.len() && !text.is_char_boundary(to) {
        to += 1;
    }
    let around = text.get(from..to)?;
    Some(Window { text: around.to_owned(), at: range.start.checked_sub(from)?..range.end.checked_sub(from)? })
}

/// The hits of `matcher` in `text`, at most `limit` (and whether there were more).
pub fn hits_in(matcher: &Matcher, text: &str, limit: usize) -> (Vec<Hit>, bool) {
    let (ranges, more) = matcher.find_all(text, 0..text.len(), limit);
    let mut hits = Vec::with_capacity(ranges.len());
    let mut lines = Lines::new(text);
    for range in ranges {
        let (line, column, on) = lines.at(range.start);
        let matched = text.get(range.clone()).map(cut).unwrap_or_default();
        hits.push(Hit { line, column, text: cut(on), matched, window: window(text, &range) });
    }
    (hits, more)
}

/// What `replacement` makes of `hit`, a hit of `matcher` (in a regular-expression search `$1` and `${name}` are its groups, as replacing
/// takes them), cut after [`MAX_LINE`] characters. `None` when that cannot be told from what the hit kept of the text (a very long match).
/// What is replaced is always worked out again from the file as it is then; this is what the list shows.
pub fn preview(matcher: &Matcher, hit: &Hit, replacement: &str) -> Option<String> {
    let w = hit.window.as_ref()?;
    let found = matcher.find(&w.text, w.at.start).filter(|found| *found == w.at)?;
    Some(cut(&matcher.expand(&w.text, &found, replacement)))
}

/// Search the files under `root`.
pub fn search_folder(root: &Path, options: &Options) -> Result<Found, QueryError> {
    let matcher = Matcher::new(&options.query)?;
    let walked = crate::walk::files(root, &options.admits(), options.max_files);
    let mut found = Found { truncated: walked.truncated, skipped: walked.unreadable, ..Found::default() };
    let mut total = 0usize;
    for path in &walked.files {
        let open = options.open_document(path);
        let read;
        let text = match open {
            Some(open) => open.text.as_str(),
            None => match read_text(path) {
                Ok(text) => {
                    read = text;
                    read.text.as_str()
                }
                Err(_) => {
                    found.skipped += 1;
                    continue;
                }
            },
        };
        found.searched += 1;
        let room = options.max_hits.saturating_sub(total);
        if room == 0 {
            found.truncated = true;
            break;
        }
        let (hits, more) = hits_in(&matcher, text, room);
        total += hits.len();
        if !hits.is_empty() {
            found.files.push(FileHits { path: path.clone(), hits, open: open.is_some() });
        }
        if more {
            found.truncated = true;
            break;
        }
    }
    Ok(found)
}

/// A file read as text, as opening it reads it.
pub(crate) struct TextFile {
    pub(crate) loaded: crate::files::Loaded,
    pub(crate) detected: xmlcraft_text::encoding::Detected,
    pub(crate) text: String,
    /// Its line breaks are CR: `text` has `\n` for them.
    pub(crate) cr: bool,
}

/// Why a file has no text to search.
#[derive(Debug)]
pub(crate) enum NoText {
    Unreadable(std::io::Error),
    /// Bytes that are not valid in its encoding, or NUL characters: not text.
    NotText,
}

/// Read a file with the size limit and the decoding of opening one. A file with bytes that are not valid in its encoding or with NUL
/// characters is not text.
pub(crate) fn read_text(path: &Path) -> Result<TextFile, NoText> {
    let loaded = crate::files::read_file(path).map_err(NoText::Unreadable)?;
    let detected = xmlcraft_text::encoding::sniff(&loaded.bytes);
    let decoded = xmlcraft_text::encoding::decode(&loaded.bytes, &detected);
    if decoded.lossy || decoded.text.contains('\0') {
        return Err(NoText::NotText);
    }
    // A file with CR endings is read as the editor holds it, so that lines are lines; `cr` says to write them back.
    let (text, cr) = match xmlcraft_text::eol::cr_to_buffer(&decoded.text) {
        Some(text) => (text, true),
        None => (decoded.text, false),
    };
    Ok(TextFile { loaded, detected, text, cr })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::fs;

    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, bytes).expect("writes");
    }

    #[test]
    fn a_hit_says_its_line_its_column_in_characters_and_the_line_it_is_on() {
        let matcher = Matcher::new(&Query::text("needle")).expect("matcher");
        let text = "first\r\n  é needle here\nthird needle needle\n";
        let (hits, more) = hits_in(&matcher, text, 10);
        assert!(!more);
        let places: Vec<(usize, usize, &str, &str)> = hits.iter().map(|h| (h.line, h.column, h.text.as_str(), h.matched.as_str())).collect();
        assert_eq!(places, [(2, 5, "  é needle here", "needle"), (3, 7, "third needle needle", "needle"), (3, 14, "third needle needle", "needle")]);
        let (cut, more) = hits_in(&matcher, text, 2);
        assert_eq!((cut.len(), more), (2, true));
        let long = format!("{} needle", "x".repeat(500));
        assert_eq!(hits_in(&matcher, &long, 5).0[0].text.chars().count(), MAX_LINE);
        assert!(hits_in(&matcher, "", 5).0.is_empty());
    }

    #[test]
    fn a_folder_is_searched_by_file_name_pattern_and_what_is_not_text_is_skipped() {
        let dir = tempfile::tempdir().expect("dir");
        write(dir.path(), "a.xml", b"<a>needle</a>\n");
        write(dir.path(), "b.txt", b"needle too\n");
        write(dir.path(), "sub/c.xml", b"nothing\nneedle\n");
        write(dir.path(), "bin.xml", b"\x00\x01needle\x00");
        write(dir.path(), "bad.xml", b"needle \xff\xfe broken");
        let mut options = Options::new(Query::text("needle"));
        let all = search_folder(dir.path(), &options).expect("searches");
        let names: Vec<String> = all.files.iter().map(|f| f.path.file_name().expect("name").to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.xml", "b.txt", "c.xml"]);
        assert_eq!((all.searched, all.skipped, all.truncated), (5 - 2, 2, false), "the binary and the invalid are skipped");
        options.glob = "*.xml; *.xsd".to_owned();
        let xml = search_folder(dir.path(), &options).expect("searches");
        assert_eq!(xml.files.iter().map(|f| f.hits.len()).sum::<usize>(), 2);
        assert_eq!((xml.files[1].hits[0].line, xml.files[1].hits[0].column, xml.files[1].hits[0].text.as_str()), (2, 1, "needle"));
        let mut regex = Options::new(Query { pattern: "^ne+dle$".to_owned(), regex: true, case_sensitive: true, whole_word: false });
        regex.glob = "c.xml".to_owned();
        assert_eq!(search_folder(dir.path(), &regex).expect("searches").files.len(), 1, "^ and $ match at every line");
    }

    #[test]
    fn a_file_open_in_the_editor_is_searched_as_it_is_there() {
        let dir = tempfile::tempdir().expect("dir");
        write(dir.path(), "a.xml", b"<a>saved</a>\n");
        write(dir.path(), "b.xml", b"<b>saved</b>\n");
        let real = std::fs::canonicalize(dir.path().join("a.xml")).expect("real path");
        let mut options = Options::new(Query::text("unsaved"));
        options.open = vec![OpenText::new(real, "<a>\n  unsaved</a>\n".to_owned(), Eol::Lf, 1)];
        let found = search_folder(dir.path(), &options).expect("searches");
        assert_eq!(found.files.len(), 1);
        let (file, hit) = (&found.files[0], &found.files[0].hits[0]);
        assert_eq!((file.path.file_name().and_then(|n| n.to_str()), file.open, hit.line, hit.column), (Some("a.xml"), true, 2, 3));
        options.query = Query::text("saved");
        let found = search_folder(dir.path(), &options).expect("searches");
        assert_eq!(
            found.files.iter().map(|f| (f.open, f.hits.len())).collect::<Vec<_>>(),
            [(true, 1), (false, 1)],
            "`unsaved` in a.xml, the file in b.xml"
        );
        assert_eq!(found.searched, 2);
    }

    #[test]
    fn an_open_document_is_known_however_its_path_is_spelled() {
        let dir = tempfile::tempdir().expect("dir");
        write(dir.path(), "a.xml", b"<a>saved</a>\n");
        write(dir.path(), "sub/keep.txt", b"");
        // Not the real path: `..` in it, and (on macOS) the temporary folder through its link.
        let spelled = dir.path().join("sub").join("..").join("a.xml");
        let mut options = Options::new(Query::text("unsaved"));
        options.open = vec![OpenText::new(spelled, "<a>unsaved</a>\n".to_owned(), Eol::Lf, 1)];
        let found = search_folder(dir.path(), &options).expect("searches");
        assert_eq!(found.files.iter().map(|f| f.open).collect::<Vec<_>>(), [true], "the buffer is searched, not the file");
        assert!(is_under(&dir.path().join("sub/../a.xml"), &std::fs::canonicalize(dir.path()).expect("real")));
        assert!(!is_under(dir.path(), &dir.path().join("sub")));
    }

    #[test]
    fn a_place_is_a_line_and_a_column_from_one() {
        let text = "ab\nçd\n";
        assert_eq!(offset_of(text, 1, 1), Some(0));
        assert_eq!(offset_of(text, 2, 2), Some(5), "columns count characters");
        assert_eq!(offset_of(text, 0, 1), None, "line 0 is no line (not the first)");
        assert_eq!(offset_of(text, 1, 0), None);
        assert_eq!(offset_of(text, 9, 1), None);
        assert_eq!(offset_of(text, 1, 9), None);
    }

    #[test]
    fn the_search_stops_at_its_limits_and_a_bad_pattern_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        for i in 0..6 {
            write(dir.path(), &format!("f{i}.txt"), b"x x x\n");
        }
        let mut options = Options::new(Query::text("x"));
        options.max_hits = 7;
        let found = search_folder(dir.path(), &options).expect("searches");
        assert_eq!((found.files.iter().map(|f| f.hits.len()).sum::<usize>(), found.truncated), (7, true));
        options.max_hits = 1000;
        options.max_files = 2;
        let found = search_folder(dir.path(), &options).expect("searches");
        assert_eq!((found.searched, found.truncated), (2, true));
        assert_eq!(search_folder(dir.path(), &Options::new(Query::text(""))).expect_err("empty"), QueryError::Empty);
        assert!(matches!(
            search_folder(dir.path(), &Options::new(Query { pattern: "(".to_owned(), regex: true, case_sensitive: true, whole_word: false })),
            Err(QueryError::Invalid(_))
        ));
    }
}
