//! Replace in Files: the matches of a search across the files of a folder replaced, from the text each file has now.
//!
//! - **One implementation** for the Search tool window and the `files_replace` tool. The files are the ones a search finds
//!   ([`crate::search`]: the same walk, name patterns, size limit and decoding), or the ones named ([`Scope::Files`]), or one match
//!   ([`Scope::Hit`]), which is looked for again at its line and column and left alone when it is no longer there.
//! - **From the current text.** The edits are worked out with the editor's [`Matcher`] (`replace_all`, `expand`) on the text as it is
//!   when the replace runs, never from the offsets of an earlier search. Replacements are literal text, except that in a
//!   regular-expression search `$1`, `${1}`, `${name}`, `$0` and `$$` are the regex crate's group references; `\n` is two characters.
//!   A line break in a replacement is written as the file's own line ending.
//! - **Open documents** ([`crate::search::OpenText`]) are never written: the edits come back ([`OpenEdits`]) for the caller to make in
//!   the document's buffer as one undoable step, for the version of the text they were worked out from.
//! - **Files on disk** are written only when [`Request::apply`] is set. The decoded text is edited and encoded again in the file's own
//!   encoding and byte-order mark, so every byte outside the matches stays as it was (line endings, trailing white space, the XML
//!   declaration); the write is atomic and keeps the file's permissions; and it is refused, the file left untouched, when the file
//!   changed on disk since it was read (looked at again just before the new bytes are renamed into place), when it is not text, when a
//!   character of a replacement cannot be written in its encoding (never as `?`), when it would grow past the size XmlCraft opens, or
//!   when it has more than [`MAX_MATCHES`] matches or more than [`MAX_REPLACED_BYTES`] of replacements (better none than half). A
//!   refused file does not stop the others; each refusal is reported with its reason. A preview (without [`Request::apply`]) makes the
//!   same checks short of writing, so it does not promise a replacement the write would refuse (a change on disk in between aside).
//! - **Inside the folder, physically.** Every file, named or walked, is taken by its real path (its folder's links resolved) and must lie
//!   under the folder's real path; a file that is itself a link is not written. Just before a file is written this is checked again, so
//!   a folder on the way that was swapped for a link meanwhile is refused.
//! - **What is not promised.** No file system offers a portable "replace this file only if it is still the one I read": the last look
//!   (the file's identity where the platform gives one, its size and times, and its bytes compared with the ones read) and the rename are
//!   two steps. A program that writes the file in the moment between them can still have its write replaced.
//! - **Bounded**: the walk's caps, at most [`MAX_REPLACEMENTS`] replacements in all (a file that would pass the limit is refused, the
//!   ones before it are replaced), and at most `max_hits` changes listed (the counts are always complete).

use std::path::{Path, PathBuf};

use xmlcraft_editor::find::{MAX_MATCHES, MAX_REPLACED_BYTES, Matcher, QueryError, Refused};
use xmlcraft_text::Edit;
use xmlcraft_text::encoding::{Unmappable, encode};
use xmlcraft_text::eol::{Eol, LineEndings, convert};

use crate::search::{Lines, NoText, Options, cut, offset_of, read_text};

/// The most replacements one request makes in all.
pub const MAX_REPLACEMENTS: usize = 100_000;

/// Which matches to replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every match in every file under the folder that the options admit.
    All,
    /// Every match in these files (the files a search listed).
    Files(Vec<PathBuf>),
    /// The one match that starts at this line and column (from 1, the column in characters) of this file.
    Hit { path: PathBuf, line: usize, column: usize },
}

/// A replace across files.
#[derive(Clone, Debug)]
pub struct Request {
    pub folder: PathBuf,
    /// What to look for, which files, the caps, and the documents open in the editor.
    pub options: Options,
    pub replacement: String,
    pub scope: Scope,
    /// Write the files (and hand back the edits of open documents). Otherwise only say what would change.
    pub apply: bool,
}

/// One replacement: where the match is (from 1, the column in characters), what it is and what it becomes, both cut after
/// [`crate::search::MAX_LINE`] characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub line: usize,
    pub column: usize,
    pub before: String,
    pub after: String,
}

/// The edits for a document that is open in the editor, to be made in its buffer as one step, if it is still at `version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenEdits {
    pub version: u64,
    pub edits: Vec<Edit>,
}

/// A file with matches to replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReplaced {
    pub path: PathBuf,
    /// How many matches are (or would be) replaced.
    pub count: usize,
    /// The first of them (the list is capped; `count` is not).
    pub changes: Vec<Change>,
    /// The file is open in the editor: with [`Request::apply`], the edits for its buffer (its file is not written).
    pub open: Option<OpenEdits>,
    /// The file on disk was written.
    pub written: bool,
    /// The file was written, but its folder could not be flushed afterwards, so the change may not survive a power cut: what the system
    /// said.
    pub not_flushed: Option<String>,
}

impl FileReplaced {
    /// Whether the file is open in the editor.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

/// Why a file was left as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// It could not be read.
    Unreadable(String),
    /// It is not text (bytes that are not valid in its encoding, NUL characters), or it would not be written back as it was read.
    NotText,
    /// It is a link, or not a regular file (only a file found by the walk, or named, is written, never through a link).
    NotAFile,
    /// It is not inside the folder.
    OutsideFolder,
    /// The caller refused to write it (the automation root, for instance), and said why.
    NotAllowed(String),
    /// The match is not at its line and column any more.
    NoLongerMatches,
    /// It changed on disk between being read and being written.
    ChangedOnDisk,
    /// A replacement has a character the file's encoding cannot hold.
    Unmappable { ch: char, encoding: &'static str },
    /// It has more than [`MAX_MATCHES`] matches.
    TooManyMatches,
    /// The replacements in it would be more than [`MAX_REPLACED_BYTES`].
    TooMuchText,
    /// The replacement refers to a group the pattern does not have. (The request is refused before any file is read, so this is
    /// only met if a caller skips that.)
    NoSuchGroup(Box<str>),
    /// It would be larger than the files XmlCraft opens.
    TooLarge,
    /// Its matches would take the request past [`MAX_REPLACEMENTS`].
    OverTheLimit,
    /// Writing it failed (it is as it was).
    WriteFailed(String),
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Unreadable(e) => write!(f, "it cannot be read ({e})"),
            Why::NotText => f.write_str("it is not text, or would not be written back as it was read"),
            Why::NotAFile => f.write_str("it is a link or not a regular file"),
            Why::OutsideFolder => f.write_str("it is not inside the folder"),
            Why::NotAllowed(e) => write!(f, "it may not be written ({e})"),
            Why::NoLongerMatches => f.write_str("it changed since the search: the match is not at its place any more"),
            Why::ChangedOnDisk => f.write_str("it changed on disk while it was being replaced in"),
            Why::Unmappable { ch, encoding } => write!(f, "the character U+{:04X} cannot be written in its encoding ({encoding})", u32::from(*ch)),
            Why::TooManyMatches => write!(f, "it has more than {MAX_MATCHES} matches"),
            Why::TooMuchText => write!(f, "its replacements would be more than {} MiB", MAX_REPLACED_BYTES / (1024 * 1024)),
            Why::NoSuchGroup(name) => write!(f, "the pattern has no group {name}"),
            Why::TooLarge => f.write_str("it would be larger than the files XmlCraft opens"),
            Why::OverTheLimit => write!(f, "it would take the replacements past {MAX_REPLACEMENTS}"),
            Why::WriteFailed(e) => write!(f, "it could not be written ({e})"),
        }
    }
}

/// A file left as it was, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skip {
    pub path: PathBuf,
    pub why: Why,
}

/// What a replace did (or, without [`Request::apply`], would do).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Replaced {
    /// The files with matches that were replaced (or would be), in the order of the walk.
    pub files: Vec<FileReplaced>,
    /// The files with matches that were left as they were.
    pub skipped: Vec<Skip>,
    /// The replacements in all: written, or handed back for open documents (or that would be).
    pub count: usize,
    /// How many files were read.
    pub searched: usize,
    /// Files the walk found that were not text or could not be read (they have nothing to replace and are not listed).
    pub unsearched: usize,
    /// The walk stopped at its limit: there may be files with matches that were not looked at.
    pub truncated: bool,
}

/// Replace as `request` says. `may_write` is asked before each file on disk is written (with its path); an `Err` leaves the file alone
/// and is reported. An invalid pattern is an error; anything that goes wrong with a file is reported for that file.
pub fn replace_in_files(request: &Request, may_write: &dyn Fn(&Path) -> Result<(), String>) -> Result<Replaced, QueryError> {
    let matcher = Matcher::new(&request.options.query)?;
    matcher.check(&request.replacement).map_err(|refused| QueryError::Invalid(format!("in the replacement, {refused}")))?;
    let mut out = Replaced::default();
    let (paths, named) = match &request.scope {
        Scope::All => {
            let walked = crate::walk::files(&request.folder, &request.options.admits(), request.options.max_files);
            out.truncated = walked.truncated;
            out.unsearched = walked.unreadable;
            (walked.files, false)
        }
        Scope::Files(paths) => {
            out.truncated = paths.len() > request.options.max_files;
            (paths.iter().take(request.options.max_files).cloned().collect(), true)
        }
        Scope::Hit { path, .. } => (vec![path.clone()], true),
    };
    // The folder by its real path: every file must lie under it, however it is spelled or reached.
    let folder = std::fs::canonicalize(&request.folder).ok();
    let mut listed = 0usize;
    for path in paths {
        let done = one_file(request, &matcher, folder.as_deref(), &path, named, may_write, &mut out, &mut listed);
        match done {
            Ok(()) => {}
            Err(Why::NotText | Why::Unreadable(_)) if !named => out.unsearched += 1,
            Err(why) => out.skipped.push(Skip { path, why }),
        }
    }
    Ok(out)
}

/// The text of a file: the document's, or the file's with what is needed to write it back.
enum Source<'a> {
    Open(&'a crate::search::OpenText),
    Disk(Box<crate::search::TextFile>),
}

impl Source<'_> {
    fn text(&self) -> &str {
        match self {
            Source::Open(open) => &open.text,
            Source::Disk(file) => &file.text,
        }
    }
}

/// Where the file `path` really is: its folder's real path with its name, which must lie under `folder` (a real path). The name itself is
/// not resolved: a file that is a link is caught by the caller (it is not a regular file).
fn inside(path: &Path, folder: Option<&Path>) -> Result<PathBuf, Why> {
    let folder = folder.ok_or(Why::OutsideFolder)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(Why::NotAFile) };
    let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    let real = std::fs::canonicalize(parent).map_err(|e| Why::Unreadable(e.to_string()))?.join(name);
    if real.starts_with(folder) { Ok(real) } else { Err(Why::OutsideFolder) }
}

#[allow(clippy::too_many_arguments)] // The request, its state and where the results go: bundling them would only rename them.
fn one_file(
    request: &Request,
    matcher: &Matcher,
    folder: Option<&Path>,
    path: &Path,
    named: bool,
    may_write: &dyn Fn(&Path) -> Result<(), String>,
    out: &mut Replaced,
    listed: &mut usize,
) -> Result<(), Why> {
    let real = inside(path, folder)?;
    let source = match request.options.open_document(path) {
        Some(open) => Source::Open(open),
        None => {
            // Only a regular file is read and written, never one through a link (the walk lists only regular files; a named one may be
            // anything).
            if !std::fs::symlink_metadata(&real).is_ok_and(|m| m.is_file()) {
                return Err(if named { Why::NotAFile } else { Why::NotText });
            }
            Source::Disk(Box::new(read_text(&real).map_err(|e| match e {
                NoText::Unreadable(e) => Why::Unreadable(e.to_string()),
                NoText::NotText => Why::NotText,
            })?))
        }
    };
    out.searched += 1;
    let text = source.text();
    let eol = match &source {
        Source::Open(open) => open.eol.in_buffer(),
        Source::Disk(_) => LineEndings::count(text).dominant(),
    };
    let replacement = convert(&request.replacement, eol);
    let edits = match &request.scope {
        Scope::Hit { line, column, .. } => {
            let at = offset_of(text, *line, *column).ok_or(Why::NoLongerMatches)?;
            let found = matcher.find(text, at).filter(|m| m.start == at).ok_or(Why::NoLongerMatches)?;
            let with = matcher.expand(text, &found, &replacement);
            if with.len() > MAX_REPLACED_BYTES {
                return Err(Why::TooMuchText);
            }
            vec![Edit::replace(found, with)]
        }
        Scope::All | Scope::Files(_) => matcher.replace_all(text, 0..text.len(), &replacement, MAX_MATCHES).map_err(|refused| match refused {
            Refused::TooManyMatches => Why::TooManyMatches,
            Refused::NoSuchGroup(name) => Why::NoSuchGroup(name),
            Refused::TooMuchText => Why::TooMuchText,
        })?,
    };
    if edits.is_empty() {
        return Ok(());
    }
    if out.count.saturating_add(edits.len()) > MAX_REPLACEMENTS {
        return Err(Why::OverTheLimit);
    }
    let room = request.options.max_hits.saturating_sub(*listed);
    let mut lines = Lines::new(text);
    let changes: Vec<Change> = edits
        .iter()
        .take(room)
        .map(|edit| {
            let (line, column, _) = lines.at(edit.range.start);
            Change { line, column, before: text.get(edit.range.clone()).map(cut).unwrap_or_default(), after: cut(&edit.text) }
        })
        .collect();
    let mut file = FileReplaced { path: path.to_path_buf(), count: edits.len(), changes, open: None, written: false, not_flushed: None };
    match &source {
        Source::Open(open) => file.open = Some(OpenEdits { version: open.version, edits: if request.apply { edits } else { Vec::new() } }),
        Source::Disk(disk) => {
            // Also in a preview: what the write would refuse is not promised.
            let bytes = encoded(disk, &edits)?;
            if request.apply {
                may_write(path).map_err(Why::NotAllowed)?;
                // The folders on the way may have changed since the file was read: it must still be the same place inside the folder.
                if inside(path, folder)? != real {
                    return Err(Why::OutsideFolder);
                }
                let written = crate::files::write_file_unless_changed(&real, &bytes, &disk.loaded).map_err(|e| match e {
                    crate::files::UnlessChanged::Changed => Why::ChangedOnDisk,
                    crate::files::UnlessChanged::Io(e) => Why::WriteFailed(e.to_string()),
                })?;
                file.written = true;
                file.not_flushed = written.not_flushed;
            }
        }
    }
    *listed = listed.saturating_add(file.changes.len());
    out.count = out.count.saturating_add(file.count);
    out.files.push(file);
    Ok(())
}

/// The bytes of the file `disk` was read from with `edits` made, in its own encoding and byte-order mark: refused when a character cannot
/// be written in it, or the file would be larger than XmlCraft opens.
fn encoded(disk: &crate::search::TextFile, edits: &[Edit]) -> Result<Vec<u8>, Why> {
    let (encoding, bom) = (disk.detected.encoding, disk.detected.bom);
    // The text read must give back the very bytes it was read from, or the bytes around the matches would not survive.
    let on_disk = |text: &str| if disk.cr { convert(text, Eol::Cr) } else { text.to_owned() };
    let again = encode(&on_disk(&disk.text), encoding, bom, Unmappable::Refuse).map_err(|_| Why::NotText)?;
    if again != disk.loaded.bytes {
        return Err(Why::NotText);
    }
    drop(again);
    let edited = on_disk(&xmlcraft_text::apply_edits(&disk.text, edits));
    let bytes = encode(&edited, encoding, bom, Unmappable::Refuse).map_err(|e| Why::Unmappable { ch: e.ch, encoding: encoding.name() })?;
    if bytes.len() > xmlcraft_engine::MAX_OPEN_BYTES {
        return Err(Why::TooLarge);
    }
    Ok(bytes)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::fs;

    use proptest::prelude::*;
    use xmlcraft_editor::find::Query;
    use xmlcraft_text::encoding::Encoding;
    use xmlcraft_text::eol::Eol;

    use super::*;
    use crate::search::OpenText;

    fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, bytes).expect("writes");
        path
    }

    fn query(pattern: &str, regex: bool) -> Query {
        Query { pattern: pattern.to_owned(), regex, case_sensitive: true, whole_word: false }
    }

    fn request(dir: &Path, query: Query, replacement: &str) -> Request {
        Request { folder: dir.to_path_buf(), options: Options::new(query), replacement: replacement.to_owned(), scope: Scope::All, apply: true }
    }

    fn anywhere(_: &Path) -> std::result::Result<(), String> {
        Ok(())
    }

    fn run(request: &Request) -> Replaced {
        replace_in_files(request, &anywhere).expect("a valid pattern")
    }

    fn encoded(text: &str, encoding: Encoding, bom: bool) -> Vec<u8> {
        encode(text, encoding, bom, Unmappable::Refuse).expect("encodable")
    }

    #[test]
    fn utf16_both_ways_and_utf8_with_a_mark_are_written_back_in_their_own_encoding() {
        let dir = tempfile::tempdir().expect("dir");
        let text = "<?xml version=\"1.0\"?>\r\n<a>old é old</a>  \n";
        let le = put(dir.path(), "le.xml", &encoded(text, Encoding::UTF_16LE, true));
        let be = put(dir.path(), "be.xml", &encoded(text, Encoding::UTF_16BE, true));
        let bom = put(dir.path(), "bom.xml", &encoded(text, Encoding::UTF_8, true));
        let done = run(&request(dir.path(), query("old", false), "new€"));
        assert_eq!((done.count, done.files.len(), done.skipped.len()), (6, 3, 0), "{done:?}");
        let expected = "<?xml version=\"1.0\"?>\r\n<a>new€ é new€</a>  \n";
        assert_eq!(fs::read(&le).expect("reads"), encoded(expected, Encoding::UTF_16LE, true));
        assert_eq!(fs::read(&be).expect("reads"), encoded(expected, Encoding::UTF_16BE, true));
        assert_eq!(fs::read(&bom).expect("reads"), encoded(expected, Encoding::UTF_8, true));
        assert!(done.files.iter().all(|f| f.written && f.open.is_none()));
    }

    #[test]
    fn a_latin1_file_stays_latin1_and_a_character_it_cannot_hold_leaves_it_untouched() {
        let dir = tempfile::tempdir().expect("dir");
        let declared = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<a>café</a>\n";
        let bytes = encoded(declared, Encoding::WINDOWS_1252, false);
        assert!(bytes.contains(&0xE9), "é is one byte");
        let latin = put(dir.path(), "latin.xml", &bytes);
        let done = run(&request(dir.path(), query("café", false), "thé"));
        assert_eq!(done.count, 1);
        assert_eq!(fs::read(&latin).expect("reads"), encoded(&declared.replace("café", "thé"), Encoding::WINDOWS_1252, false));
        let before = fs::read(&latin).expect("reads");
        let refused = run(&request(dir.path(), query("thé", false), "茶"));
        assert_eq!(refused.count, 0);
        assert_eq!(refused.skipped, [Skip { path: latin.clone(), why: Why::Unmappable { ch: '茶', encoding: "ISO-8859-1" } }]);
        assert_eq!(fs::read(&latin).expect("reads"), before, "never a `?`: the file is untouched");
    }

    #[test]
    fn line_endings_and_trailing_space_survive_and_a_new_line_is_the_files_own() {
        let dir = tempfile::tempdir().expect("dir");
        let mixed = put(dir.path(), "mixed.txt", b"a x \r\nb x\t\nc x\rd x \r\n\r\n");
        let done = run(&request(dir.path(), query("x", false), "y"));
        assert_eq!(done.count, 4);
        assert_eq!(fs::read(&mixed).expect("reads"), b"a y \r\nb y\t\nc y\rd y \r\n\r\n");
        // A line break in the replacement is written as the file's most common ending (CRLF here).
        run(&request(dir.path(), query("b y", false), "b\ny"));
        assert_eq!(fs::read(&mixed).expect("reads"), b"a y \r\nb\r\ny\t\nc y\rd y \r\n\r\n");
    }

    #[test]
    fn a_file_that_changes_between_read_and_write_is_skipped_and_kept() {
        let dir = tempfile::tempdir().expect("dir");
        let first = put(dir.path(), "a.txt", b"x\n");
        let second = put(dir.path(), "b.txt", b"x\n");
        // Asked just before each write: another program writes `a.txt` at that moment.
        let racing = |path: &Path| {
            if path == first {
                std::thread::sleep(std::time::Duration::from_millis(20));
                fs::write(path, b"theirs x\n").expect("writes");
            }
            Ok(())
        };
        let done = replace_in_files(&request(dir.path(), query("x", false), "y"), &racing).expect("runs");
        assert_eq!(done.skipped, [Skip { path: first.clone(), why: Why::ChangedOnDisk }]);
        assert_eq!(fs::read(&first).expect("reads"), b"theirs x\n", "what the other program wrote stays");
        assert_eq!(fs::read(&second).expect("reads"), b"y\n", "a refused file does not stop the others");
        assert_eq!(done.count, 1);
        // A caller's refusal is reported too.
        let no = |_: &Path| Err("outside the root".to_owned());
        let refused = replace_in_files(&request(dir.path(), query("y", false), "z"), &no).expect("runs");
        assert_eq!(refused.skipped, [Skip { path: second.clone(), why: Why::NotAllowed("outside the root".to_owned()) }]);
        assert_eq!(fs::read(&second).expect("reads"), b"y\n");
    }

    #[test]
    fn what_is_not_text_is_never_written() {
        let dir = tempfile::tempdir().expect("dir");
        let binary = put(dir.path(), "bin.dat", b"x\x00x");
        let invalid = put(dir.path(), "bad.txt", b"x \xff x");
        let done = run(&request(dir.path(), query("x", false), "y"));
        assert_eq!((done.count, done.unsearched, done.skipped.len()), (0, 2, 0), "walked: counted, not listed");
        // Named by the caller, they are listed with the reason.
        let mut named = request(dir.path(), query("x", false), "y");
        named.scope = Scope::Files(vec![binary.clone(), invalid.clone()]);
        let done = run(&named);
        assert!(done.skipped.iter().all(|s| s.why == Why::NotText) && done.skipped.len() == 2, "{done:?}");
        assert_eq!((fs::read(&binary).expect("reads"), fs::read(&invalid).expect("reads")), (b"x\x00x".to_vec(), b"x \xff x".to_vec()));
    }

    #[test]
    fn groups_whole_matches_and_dollars_are_replaced_and_a_missing_group_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let file = put(dir.path(), "a.xml", b"<a x=\"1\"/> <b x=\"2\"/>\n");
        run(&request(dir.path(), query(r#"<(?<tag>\w) x="(\d)"/>"#, true), "<${tag}$2>$$[$0][${1}z][$1z]</$1>"));
        let missing = replace_in_files(&request(dir.path(), query(r#"x="(\d)""#, true), "$2"), &|_| Ok(()));
        assert!(missing.is_err_and(|e| e.to_string().contains("no group 2")), "refused before any file is written");
        assert_eq!(
            fs::read_to_string(&file).expect("reads"),
            "<a1>$[<a x=\"1\"/>][az][az]</a> <b2>$[<b x=\"2\"/>][bz][bz]</b>\n",
            "`$1z` is group 1 and a `z`"
        );
        // In a text search the replacement is literal.
        run(&request(dir.path(), query("<a1>", false), "$1"));
        assert!(fs::read_to_string(&file).expect("reads").starts_with("$1$["));
    }

    #[test]
    fn empty_matches_whole_words_and_case() {
        let dir = tempfile::tempdir().expect("dir");
        let file = put(dir.path(), "a.txt", b"abc");
        run(&request(dir.path(), query("x*", true), "-"));
        assert_eq!(fs::read(&file).expect("reads"), b"-a-b-c-", "an empty match is an insertion, and the search moves on");
        fs::write(&file, b"Book book books BOOK notebook").expect("writes");
        let words = Query { pattern: "book".to_owned(), regex: false, case_sensitive: false, whole_word: true };
        let done = run(&request(dir.path(), words, "X"));
        assert_eq!(done.count, 3);
        assert_eq!(fs::read(&file).expect("reads"), b"X X books X notebook");
    }

    #[test]
    fn the_limits_refuse_a_file_whole_and_the_others_go_on() {
        let dir = tempfile::tempdir().expect("dir");
        let many = put(dir.path(), "a-many.txt", "x".repeat(MAX_MATCHES + 1).as_bytes());
        let fine = put(dir.path(), "b-fine.txt", b"x");
        let done = run(&request(dir.path(), query("x", false), "y"));
        assert_eq!(done.skipped, [Skip { path: many.clone(), why: Why::TooManyMatches }]);
        assert_eq!(fs::read(&many).expect("reads"), "x".repeat(MAX_MATCHES + 1).as_bytes(), "better none than half");
        assert_eq!(fs::read(&fine).expect("reads"), b"y");
        fs::remove_file(&many).expect("removes");
        let long = put(dir.path(), "c-long.txt", "z".repeat(MAX_MATCHES).as_bytes());
        let done = run(&request(dir.path(), query("z", false), &"w".repeat(4096)));
        assert_eq!(done.skipped, [Skip { path: long.clone(), why: Why::TooMuchText }]);
        assert_eq!(fs::read(&long).expect("reads").len(), MAX_MATCHES);
    }

    #[test]
    fn the_total_limit_refuses_the_file_that_would_pass_it() {
        let dir = tempfile::tempdir().expect("dir");
        let files = MAX_REPLACEMENTS / MAX_MATCHES + 1;
        let paths: Vec<PathBuf> = (0..files).map(|i| put(dir.path(), &format!("f{i:02}.txt"), "x".repeat(MAX_MATCHES).as_bytes())).collect();
        let mut dry = request(dir.path(), query("x", false), "y");
        dry.apply = false;
        dry.options.max_hits = 10;
        let done = run(&dry);
        assert_eq!(done.count, MAX_REPLACEMENTS);
        assert_eq!(done.skipped, [Skip { path: paths[files - 1].clone(), why: Why::OverTheLimit }]);
        assert_eq!(done.files.iter().map(|f| f.changes.len()).sum::<usize>(), 10, "the list is capped, the counts are not");
        assert!(paths.iter().all(|p| fs::read(p).expect("reads") == "x".repeat(MAX_MATCHES).as_bytes()), "a dry run writes nothing");
    }

    #[test]
    fn one_hit_is_looked_for_again_where_it_was() {
        let dir = tempfile::tempdir().expect("dir");
        let file = put(dir.path(), "a.txt", "one\n  é x x\n".as_bytes());
        let mut hit = request(dir.path(), query("x", false), "y");
        hit.scope = Scope::Hit { path: file.clone(), line: 2, column: 7 };
        let done = run(&hit);
        assert_eq!(done.files[0].changes, [Change { line: 2, column: 7, before: "x".to_owned(), after: "y".to_owned() }]);
        assert_eq!(fs::read_to_string(&file).expect("reads"), "one\n  é x y\n", "only that one");
        let again = run(&hit);
        assert_eq!(again.skipped, [Skip { path: file.clone(), why: Why::NoLongerMatches }], "it is gone now");
        hit.scope = Scope::Hit { path: file.clone(), line: 2, column: 4 };
        assert_eq!(run(&hit).skipped[0].why, Why::NoLongerMatches, "a match after the place is not the match at it");
        hit.scope = Scope::Hit { path: file.clone(), line: 9, column: 1 };
        assert_eq!(run(&hit).skipped[0].why, Why::NoLongerMatches, "a line that is not there");
        assert_eq!(fs::read_to_string(&file).expect("reads"), "one\n  é x y\n");
    }

    #[test]
    fn an_open_document_gets_edits_for_its_buffer_and_its_file_is_not_written() {
        let dir = tempfile::tempdir().expect("dir");
        let file = put(dir.path(), "a.xml", b"<a>x</a>\n");
        let real = fs::canonicalize(&file).expect("real path");
        let mut req = request(dir.path(), query("x", false), "y\n");
        req.options.open = vec![OpenText::new(real, "<a>x x</a>\r\n".to_owned(), Eol::CrLf, 7)];
        let done = run(&req);
        assert_eq!(done.count, 2, "the text in the editor, unsaved edits and all");
        let edits = done.files[0].open.as_ref().expect("open");
        assert_eq!(edits.version, 7);
        assert_eq!(xmlcraft_text::apply_edits("<a>x x</a>\r\n", &edits.edits), "<a>y\r\n y\r\n</a>\r\n", "the document's own line ending");
        assert!(!done.files[0].written);
        assert_eq!(fs::read(&file).expect("reads"), b"<a>x</a>\n");
    }

    #[test]
    fn links_and_files_outside_the_folder_are_not_written() {
        let dir = tempfile::tempdir().expect("dir");
        let other = tempfile::tempdir().expect("dir");
        let outside = put(other.path(), "o.txt", b"x");
        let mut named = request(dir.path(), query("x", false), "y");
        named.scope = Scope::Files(vec![outside.clone()]);
        assert_eq!(run(&named).skipped[0].why, Why::OutsideFolder);
        #[cfg(unix)]
        {
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&outside, &link).expect("links");
            named.scope = Scope::Files(vec![link]);
            assert_eq!(run(&named).skipped[0].why, Why::NotAFile);
            let walked = run(&request(dir.path(), query("x", false), "y"));
            assert_eq!((walked.count, walked.skipped.len()), (0, 0), "the walk does not follow links");
        }
        assert_eq!(fs::read(&outside).expect("reads"), b"x");
    }

    /// A folder on the way that is a link out of the folder: named files and hits behind it are neither read nor written, also when the
    /// folder is swapped for such a link after the file was read.
    #[cfg(unix)]
    #[test]
    fn a_linked_folder_on_the_way_does_not_lead_out_of_the_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let other = tempfile::tempdir().expect("dir");
        let outside = put(other.path(), "o.txt", b"x\n");
        std::os::unix::fs::symlink(other.path(), dir.path().join("sub")).expect("links");
        let behind = dir.path().join("sub").join("o.txt");
        let mut named = request(dir.path(), query("x", false), "y");
        named.scope = Scope::Files(vec![behind.clone()]);
        assert_eq!(run(&named).skipped, [Skip { path: behind.clone(), why: Why::OutsideFolder }]);
        named.scope = Scope::Hit { path: behind.clone(), line: 1, column: 1 };
        assert_eq!(run(&named).skipped, [Skip { path: behind.clone(), why: Why::OutsideFolder }]);
        named.apply = false;
        assert_eq!(run(&named).skipped[0].why, Why::OutsideFolder, "not read for a preview either");
        assert_eq!(fs::read(&outside).expect("reads"), b"x\n");
        // A real folder, swapped for a link out after the file was read (when the caller is asked, just before the write).
        fs::remove_file(dir.path().join("sub")).expect("unlinks");
        let inner = put(dir.path(), "real/a.txt", b"x\n");
        put(other.path(), "a.txt", b"x\n");
        let swap = |_: &Path| {
            fs::rename(dir.path().join("real"), dir.path().join("moved")).expect("moves");
            std::os::unix::fs::symlink(other.path(), dir.path().join("real")).expect("links");
            Ok(())
        };
        let mut swapped = request(dir.path(), query("x", false), "y");
        swapped.scope = Scope::Files(vec![inner.clone()]);
        let done = replace_in_files(&swapped, &swap).expect("runs");
        assert_eq!(done.skipped, [Skip { path: inner, why: Why::OutsideFolder }]);
        assert_eq!(fs::read(other.path().join("a.txt")).expect("reads"), b"x\n", "the file behind the link is not written");
        assert_eq!(fs::read(dir.path().join("moved/a.txt")).expect("reads"), b"x\n");
    }

    #[test]
    fn more_named_files_than_the_limit_say_the_list_was_cut() {
        let dir = tempfile::tempdir().expect("dir");
        let paths: Vec<PathBuf> = (0..3).map(|i| put(dir.path(), &format!("{i}.txt"), b"x")).collect();
        let mut named = request(dir.path(), query("x", false), "y");
        named.options.max_files = 2;
        named.scope = Scope::Files(paths.clone());
        let done = run(&named);
        assert_eq!((done.count, done.truncated), (2, true));
        named.scope = Scope::Files(paths[..1].to_vec());
        assert!(!run(&named).truncated);
    }

    #[test]
    fn a_preview_does_not_promise_what_the_write_would_refuse() {
        let dir = tempfile::tempdir().expect("dir");
        let declared = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n<a>x</a>\n";
        let latin = put(dir.path(), "latin.xml", &encoded(declared, Encoding::WINDOWS_1252, false));
        let mut dry = request(dir.path(), query("x", false), "茶");
        dry.apply = false;
        let done = run(&dry);
        assert_eq!((done.count, done.files.len()), (0, 0), "{done:?}");
        assert_eq!(done.skipped, [Skip { path: latin, why: Why::Unmappable { ch: '茶', encoding: "ISO-8859-1" } }]);
        // (The size check is in the same step, `encoded`; a file near the 256 MiB XmlCraft opens is too large for a test.)
    }

    #[test]
    fn a_bad_pattern_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(matches!(replace_in_files(&request(dir.path(), query("(", true), "y"), &anywhere), Err(QueryError::Invalid(_))));
        assert_eq!(replace_in_files(&request(dir.path(), query("", false), "y"), &anywhere), Err(QueryError::Empty));
    }

    #[test]
    fn the_preview_of_a_hit_is_what_replacing_writes() {
        let matcher = Matcher::new(&query(r"<(\w+)/>", true)).expect("compiles");
        let (hits, _) = crate::search::hits_in(&matcher, "x <a/> <bb/>", 10);
        let shown: Vec<Option<String>> = hits.iter().map(|h| crate::search::preview(&matcher, h, "<$1></$1>")).collect();
        assert_eq!(shown, [Some("<a></a>".to_owned()), Some("<bb></bb>".to_owned())]);
        assert_eq!(hits[1].matched, "<bb/>");
        let text = Matcher::new(&query("a", false)).expect("compiles");
        let (hits, _) = crate::search::hits_in(&text, "a", 10);
        assert_eq!(crate::search::preview(&text, &hits[0], "$1"), Some("$1".to_owned()), "literal in a text search");
        // A match too long to keep has no preview (but is still replaced).
        let long = format!("<{}/>", "a".repeat(5000));
        let (hits, _) = crate::search::hits_in(&matcher, &long, 10);
        assert_eq!(crate::search::preview(&matcher, &hits[0], "$1"), None);
    }

    #[test]
    fn what_is_left_after_deleting_can_match_again() {
        // "aacc" without its "ac" is "ac": a new match, made of what stood around the old one.
        let dir = tempfile::tempdir().expect("dir");
        let path = put(dir.path(), "f.txt", b"aacc");
        run(&request(dir.path(), query("ac", false), ""));
        assert_eq!(fs::read(&path).expect("reads"), b"ac");
        assert_eq!(run(&Request { apply: false, ..request(dir.path(), query("ac", false), "") }).count, 1);
    }

    fn encodings() -> impl Strategy<Value = (Encoding, bool)> {
        prop::sample::select(vec![
            (Encoding::UTF_8, false),
            (Encoding::UTF_8, true),
            (Encoding::UTF_16LE, true),
            (Encoding::UTF_16BE, true),
            (Encoding::WINDOWS_1252, false),
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// Replacing never changes a byte outside the matches (whatever the encoding, line endings and spaces), and afterwards a
        /// search finds exactly what the new text holds: nothing, or what the replacing itself put together.
        #[test]
        fn only_the_matched_bytes_change(text in "[abc é\\r\\n\\t]{0,60}", needle in "[abc]{1,2}", replacement in "[xyzé ]{0,3}", (encoding, bom) in encodings()) {
            let dir = tempfile::tempdir().expect("dir");
            // windows-1252 needs a declaration to be read as such.
            let text = if encoding == Encoding::WINDOWS_1252 { format!("<?xml version=\"1.0\" encoding=\"windows-1252\"?>{text}") } else { text };
            let original = encoded(&text, encoding, bom);
            let path = put(dir.path(), "f.txt", &original);
            run(&request(dir.path(), query(&needle, false), &replacement));
            let after = fs::read(&path).expect("reads");
            // What it must be: the original bytes, with each match's bytes (found in the text, measured in the encoding) swapped.
            let mark = if bom { encoded("", encoding, true).len() } else { 0 };
            let width = |s: &str| encoded(s, encoding, false).len();
            let mut expected = original.get(..mark).expect("mark").to_vec();
            let mut at = 0usize;
            for (start, found) in text.match_indices(needle.as_str()) {
                let from = mark + width(&text[..at]);
                let to = mark + width(&text[..start]);
                expected.extend_from_slice(&original[from..to]);
                expected.extend_from_slice(&encoded(&replacement, encoding, false));
                at = start + found.len();
            }
            expected.extend_from_slice(&original[mark + width(&text[..at])..]);
            prop_assert_eq!(&after, &expected);
            let again = run(&Request { apply: false, ..request(dir.path(), query(&needle, false), &replacement) });
            prop_assert_eq!(again.count, text.replace(needle.as_str(), &replacement).matches(needle.as_str()).count());
        }
    }
}
