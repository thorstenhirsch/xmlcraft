//! Comparing two folders: the files under each, matched by their place under it, and for each file of both whether it is the same
//! bytes, the same document in other bytes (or but for what the options ignore), or different. Documents are compared as the Compare
//! tool compares two ([`xmlcraft_engine::compare`]): as trees where both can be read as one, else line by line. A file that is open in
//! the editor is compared as it is there ([`OpenText`]). Files are only read. The folders are walked as [`crate::walk`] says (links are
//! not followed, hidden folders are not entered) and the work is bounded in files and in the size of a document that is read into a
//! tree.
//!
//! On the web there are no folders: nothing is found.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use xmlcraft_engine::compare::{CompareJob, Ignore, Mode, compare};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schemastore::glob_match;

use crate::search::{OpenText, real_path};

/// The most files listed of each folder.
pub const MAX_FILES: usize = 5_000;
/// A larger file is only compared byte for byte.
pub const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;

/// What to compare.
#[derive(Clone, Debug)]
pub struct Options {
    /// File name patterns separated by `;` or `,` (`*.xml;*.xsd`); empty: every file.
    pub glob: String,
    pub mode: Mode,
    pub ignore: Ignore,
    /// The most files listed of each folder.
    pub max_files: usize,
    /// The documents open in the editor, compared instead of their files.
    pub open: Vec<OpenText>,
}

impl Default for Options {
    fn default() -> Self {
        Self { glob: String::new(), mode: Mode::Auto, ignore: Ignore::default(), max_files: MAX_FILES, open: Vec::new() }
    }
}

/// How the two files of one name stand to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The same bytes.
    Same,
    /// Other bytes, but no difference that counts.
    Equivalent,
    Different,
    /// In the first folder only.
    OnlyFirst,
    /// In the second folder only.
    OnlySecond,
    /// One of them could not be read.
    Unread,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Equivalent => "equivalent",
            Self::Different => "different",
            Self::OnlyFirst => "only_first",
            Self::OnlySecond => "only_second",
            Self::Unread => "unread",
        }
    }
}

/// One file name of either folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its place under the folders, with `/`.
    pub path: String,
    pub first: Option<PathBuf>,
    pub second: Option<PathBuf>,
    pub status: Status,
    /// How many differences there are, when the documents were compared (0 for files only compared byte for byte).
    pub differences: usize,
    /// What there is to say about how they were compared.
    pub note: Option<String>,
}

/// What a comparison of two folders found, in the order of the paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    pub entries: Vec<Entry>,
    /// A walk stopped at a limit: there is more than is listed.
    pub truncated: bool,
    /// Folders that could not be read.
    pub unreadable: usize,
}

impl Comparison {
    pub fn count(&self, status: Status) -> usize {
        self.entries.iter().filter(|e| e.status == status).count()
    }
}

/// Whether two files hold the same bytes, read a piece at a time.
fn same_bytes(first: &Path, second: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut a, mut b) = (std::fs::File::open(first)?, std::fs::File::open(second)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        let Some(other) = y.get_mut(..n) else { return Ok(false) };
        match b.read_exact(other) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
        if x.get(..n) != y.get(..n) {
            return Ok(false);
        }
    }
}

/// The text of a file as a document: the editor's when it is open there, else decoded; `None` when it is not text (or too large).
fn text_of(path: &Path, open: Option<&OpenText>) -> std::io::Result<Option<String>> {
    if let Some(open) = open {
        return Ok(Some(open.text.clone()));
    }
    if std::fs::metadata(path)?.len() > MAX_DOCUMENT_BYTES {
        return Ok(None);
    }
    let loaded = crate::files::read_file(path)?;
    let decoded = xmlcraft_text::encoding::decode(&loaded.bytes, &xmlcraft_text::encoding::sniff(&loaded.bytes));
    // (A file with CR endings is compared as the editor holds it.)
    let text = xmlcraft_text::eol::cr_to_buffer(&decoded.text).unwrap_or(decoded.text);
    Ok((!decoded.lossy && !text.contains('\0')).then_some(text))
}

/// How the file at `first` stands to the file at `second`: the status, the differences and a note.
fn pair(first: &Path, second: &Path, options: &Options) -> std::io::Result<(Status, usize, Option<String>)> {
    let open = |path: &Path| {
        if options.open.is_empty() {
            return None;
        }
        let real = real_path(path);
        options.open.iter().find(|o| o.path == path || real_path(&o.path) == real)
    };
    let (first_open, second_open) = (open(first), open(second));
    let edited = first_open.is_some() || second_open.is_some();
    if !edited && same_bytes(first, second)? {
        return Ok((Status::Same, 0, None));
    }
    let (Some(old), Some(new)) = (text_of(first, first_open)?, text_of(second, second_open)?) else {
        let status = if same_bytes(first, second)? { Status::Same } else { Status::Different };
        return Ok((status, 0, Some("compared byte for byte: not text, or too large to read as a document".to_owned())));
    };
    if old == new {
        // (With a document open, its text is what counts; the files were not looked at.)
        return Ok(match edited {
            true => (Status::Same, 0, None),
            false => (Status::Equivalent, 0, Some("the same text, written in other bytes".to_owned())),
        });
    }
    let language = |path: &Path| path.file_name().map_or(Language::Xml, |n| Language::of_name(&n.to_string_lossy()));
    let job =
        CompareJob { serial: 0, old, old_language: language(first), new, new_language: language(second), mode: options.mode, ignore: options.ignore };
    Ok(match xmlcraft_engine::guard(|| compare(&job)) {
        Ok(Ok(done)) if done.count == 0 && !done.only_line_breaks => (Status::Equivalent, 0, done.note),
        Ok(Ok(done)) if done.count == 0 => (Status::Equivalent, 0, Some("only the line breaks differ".to_owned())),
        Ok(Ok(done)) => (Status::Different, done.count, done.note),
        Ok(Err(why)) => (Status::Different, 0, Some(why)),
        Err(_) => (Status::Different, 0, Some("the comparison failed (a bug); the files are not the same".to_owned())),
    })
}

/// Compare the files under the folder `first` with those under `second`.
pub fn compare_folders(first: &Path, second: &Path, options: &Options) -> std::io::Result<Comparison> {
    for folder in [first, second] {
        let about = std::fs::metadata(folder).map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", folder.display())))?;
        if !about.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{}: not a folder", folder.display())));
        }
    }
    let patterns: Vec<&str> = options.glob.split([';', ',']).map(str::trim).filter(|p| !p.is_empty()).collect();
    let admits = |name: &str| patterns.is_empty() || patterns.iter().any(|p| glob_match(p, name));
    let mut names: BTreeMap<PathBuf, (Option<PathBuf>, Option<PathBuf>)> = BTreeMap::new();
    let mut found = Comparison::default();
    for (side, root) in [(0, first), (1, second)] {
        let walked = crate::walk::files(root, &admits, options.max_files);
        found.truncated |= walked.truncated;
        found.unreadable = found.unreadable.saturating_add(walked.unreadable);
        for path in walked.files {
            let Ok(under) = path.strip_prefix(root).map(Path::to_path_buf) else { continue };
            let entry = names.entry(under).or_default();
            if side == 0 {
                entry.0 = Some(path);
            } else {
                entry.1 = Some(path);
            }
        }
    }
    for (under, (a, b)) in names {
        let (status, differences, note) = match (&a, &b) {
            (Some(a), Some(b)) => pair(a, b, options).unwrap_or_else(|e| (Status::Unread, 0, Some(e.to_string()))),
            (Some(_), None) => (Status::OnlyFirst, 0, None),
            (None, _) => (Status::OnlySecond, 0, None),
        };
        let path = under.to_string_lossy().replace('\\', "/");
        found.entries.push(Entry { path, first: a, second: b, status, differences, note });
    }
    Ok(found)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::fs;

    use xmlcraft_text::eol::Eol;

    use super::*;

    fn put(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, bytes).expect("writes");
        path
    }

    fn listed(c: &Comparison) -> Vec<(&str, Status, usize)> {
        c.entries.iter().map(|e| (e.path.as_str(), e.status, e.differences)).collect()
    }

    #[test]
    fn files_are_matched_by_their_place_and_each_pair_is_judged() {
        let dir = tempfile::tempdir().expect("dir");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for side in [&a, &b] {
            put(side, "same.xml", b"<r/>");
        }
        put(&a, "layout.xml", b"<r x=\"1\" y=\"2\"/>");
        put(&b, "layout.xml", b"<r y='2' x='1'/>");
        put(&a, "bytes.xml", b"<r/>");
        put(&b, "bytes.xml", b"\xEF\xBB\xBF<r/>");
        put(&a, "sub/changed.json", b"{\"a\": 1, \"b\": 2}");
        put(&b, "sub/changed.json", b"{\"a\": 2, \"b\": 3}");
        put(&a, "lines.txt", b"one\r\ntwo\r\n");
        put(&b, "lines.txt", b"one\ntwo\n");
        put(&a, "old.xsd", b"<s/>");
        put(&b, "new.xsd", b"<s/>");
        put(&a, "picture.png", b"\x89PNG\0\x01");
        put(&b, "picture.png", b"\x89PNG\0\x02");
        let c = compare_folders(&a, &b, &Options::default()).expect("compares");
        assert_eq!(
            listed(&c),
            [
                ("bytes.xml", Status::Equivalent, 0),
                ("layout.xml", Status::Equivalent, 0),
                ("lines.txt", Status::Equivalent, 0),
                ("new.xsd", Status::OnlySecond, 0),
                ("old.xsd", Status::OnlyFirst, 0),
                ("picture.png", Status::Different, 0),
                ("same.xml", Status::Same, 0),
                ("sub/changed.json", Status::Different, 2),
            ]
        );
        assert_eq!((c.count(Status::Different), c.truncated, c.unreadable), (2, false, 0));
        // Only the files whose names fit, and line by line when asked.
        let options = Options { glob: "*.xml".to_owned(), mode: Mode::Lines, ..Options::default() };
        let c = compare_folders(&a, &b, &options).expect("compares");
        assert_eq!(listed(&c), [("bytes.xml", Status::Equivalent, 0), ("layout.xml", Status::Different, 1), ("same.xml", Status::Same, 0)]);
    }

    #[test]
    fn a_document_that_is_open_is_compared_as_it_is_in_the_editor() {
        let dir = tempfile::tempdir().expect("dir");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let edited = put(&a, "d.xml", b"<r>1</r>");
        put(&b, "d.xml", b"<r>2</r>");
        let open = vec![OpenText::new(edited, "<r>2</r>".to_owned(), Eol::Lf, 1)];
        let c = compare_folders(&a, &b, &Options { open, ..Options::default() }).expect("compares");
        assert_eq!(listed(&c), [("d.xml", Status::Same, 0)]);
    }

    #[test]
    fn what_is_no_folder_is_refused_and_the_limits_are_said() {
        let dir = tempfile::tempdir().expect("dir");
        let file = put(dir.path(), "f.xml", b"<r/>");
        assert!(compare_folders(&file, dir.path(), &Options::default()).is_err());
        let why = compare_folders(dir.path(), &dir.path().join("none"), &Options::default()).expect_err("no such folder");
        assert!(why.to_string().contains("none"), "it says which folder: {why}");
        put(dir.path(), "g.xml", b"<r/>");
        let c = compare_folders(dir.path(), dir.path(), &Options { max_files: 1, ..Options::default() }).expect("compares");
        assert_eq!((c.entries.len(), c.truncated), (1, true));
    }

    #[test]
    fn same_bytes_looks_at_every_piece() {
        let dir = tempfile::tempdir().expect("dir");
        let long = vec![7u8; 200_000];
        let mut other = long.clone();
        *other.last_mut().expect("bytes") = 8;
        let (a, b, c) = (put(dir.path(), "a", &long), put(dir.path(), "b", &long), put(dir.path(), "c", &other));
        assert!(same_bytes(&a, &b).expect("reads"));
        assert!(!same_bytes(&a, &c).expect("reads"));
    }
}
