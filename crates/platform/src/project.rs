//! A project: a folder worked with as a whole. Its files are listed one folder at a time (what the project tree shows), all the files the
//! engine checks are validated ([`check_folder`]), and the declarations of its schemas are collected to be found by name
//! ([`index_schemas`]). Nothing here writes: files are only read.
//!
//! The rules are those of the rest of the folder work ([`crate::walk`]): names that start with a dot are left out, symbolic links are
//! never followed (nor listed), and everything is bounded. A file open in the editor is read as it is there ([`OpenText`]). On the web
//! there are no folders.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use xmlcraft_engine::Document;
use xmlcraft_engine::analysis::{MAX_ANALYSED_BYTES, Skipped, analyze_as};
use xmlcraft_engine::declarations::{DeclQuery, Declaration, Matcher, Rank, SchemaFile, declarations, schema_file};
use xmlcraft_engine::doc_kind::{DocKind, doc_kind};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::validation::{ResolverFactory, Validator, Verdict};
use xmlcraft_syntax::{Code, Diagnostic, Severity};
use xmlcraft_text::Buffer;

use crate::search::OpenText;
use crate::walk;

/// The most entries of one folder that are listed, and the most that are looked at.
pub const MAX_LISTED: usize = 2_000;
pub const MAX_SCANNED: usize = 50_000;

/// The file name extensions (lower case) of the files a project check reads.
const CHECKED: &[&str] = &[
    // XML and the vocabularies written in it.
    "xml",
    "xsd",
    "xsl",
    "xslt",
    "xhtml",
    "xht",
    "svg",
    "wsdl",
    "xbrl",
    "sch",
    "fo",
    "xsl-fo",
    "rss",
    "atom",
    "kml",
    "gpx",
    "plist",
    "pom",
    "xlf",
    "xliff",
    "dita",
    "ditamap",
    "dbk",
    "docbook",
    "resx",
    "xaml",
    "csproj",
    "vbproj",
    "fsproj",
    "vcxproj",
    "props",
    "targets",
    "nuspec",
    "rdf",
    "owl",
    "xmi",
    "tei",
    "musicxml",
    "mml",
    "ttml",
    "smil",
    "opf",
    "ncx",
    "cxl",
    // DTDs and their modules.
    "dtd",
    "mod",
    "ent",
    // RELAX NG, in the XML and the compact syntax.
    "rng",
    "rnc",
    // JSON, YAML and BSON.
    "json",
    "jsonc",
    "json5",
    "jsonl",
    "ndjson",
    "geojson",
    "webmanifest",
    "har",
    "ipynb",
    "jsonld",
    "avsc",
    "bson",
    "yaml",
    "yml",
    // HTML and XQuery.
    "html",
    "htm",
    "xq",
    "xquery",
    "xqy",
    "xqm",
    "xql",
];

/// Whether a project check reads the file called `name`.
pub fn is_checked(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && CHECKED.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Whether an entry is hidden (never listed).
pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Whether the folder `name` is one the project check and the schema index do not enter (what holds what is not written by hand).
pub fn is_skipped_by_checks(name: &str) -> bool {
    walk::SKIPPED.contains(&name)
}

/// `path` as it is shown under `root`: relative, with `/`.
pub fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    File,
}

/// One entry of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// The path under the real path of the folder that was listed.
    pub path: PathBuf,
    pub kind: EntryKind,
}

/// The entries of one folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// Folders first, then files, each by name (case ignored).
    pub entries: Vec<Entry>,
    /// Entries left out because of the limit.
    pub more: usize,
    /// The folder holds more entries than are looked at.
    pub cut: bool,
    /// Symbolic links, which are not listed.
    pub links: usize,
}

/// The entries of `folder`, which is `root` or a folder under it (by their real paths: a folder that leads out of the root is refused), at
/// most `max` of them.
#[cfg(not(target_arch = "wasm32"))]
pub fn list_folder(root: &Path, folder: &Path, max: usize) -> std::io::Result<Listing> {
    use std::io::{Error, ErrorKind};

    let root = std::fs::canonicalize(root)?;
    let real = std::fs::canonicalize(folder)?;
    if !real.starts_with(&root) {
        return Err(Error::new(ErrorKind::PermissionDenied, "the folder leads out of the project"));
    }
    let mut listing = Listing::default();
    let mut found: Vec<(bool, String, String, PathBuf)> = Vec::new();
    for (scanned, entry) in std::fs::read_dir(&real)?.enumerate() {
        if scanned >= MAX_SCANNED {
            listing.cut = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_hidden(&name) {
            continue;
        }
        if kind.is_symlink() {
            listing.links = listing.links.saturating_add(1);
            continue;
        }
        found.push((!kind.is_dir(), name.to_lowercase(), name, real.join(entry.file_name())));
    }
    // (Folders first: `false` sorts before `true`.)
    found.sort();
    let max = max.min(MAX_LISTED);
    listing.more = found.len().saturating_sub(max);
    found.truncate(max);
    listing.entries = found
        .into_iter()
        .map(|(is_file, _, name, path)| Entry { name, path, kind: if is_file { EntryKind::File } else { EntryKind::Folder } })
        .collect();
    Ok(listing)
}

#[cfg(target_arch = "wasm32")]
pub fn list_folder(_root: &Path, _folder: &Path, _max: usize) -> std::io::Result<Listing> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "folders are not available in the browser"))
}

/// What a project check is bounded by.
#[derive(Clone, Debug)]
pub struct CheckOptions {
    pub max_files: usize,
    /// A larger file is not checked.
    pub max_file_bytes: u64,
    /// The check stops when the files read add up to more.
    pub max_total_bytes: u64,
    pub max_problems_per_file: usize,
    /// The documents open in the editor, checked as they are there.
    pub open: Vec<OpenText>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            max_files: 2_000,
            max_file_bytes: MAX_ANALYSED_BYTES as u64,
            max_total_bytes: 512 * 1024 * 1024,
            max_problems_per_file: 100,
            open: Vec::new(),
        }
    }
}

/// What a check found about one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Checked against its grammar (a DTD, a schema, a JSON Schema), with no error.
    Valid,
    /// Its syntax is fine and it names no grammar to be checked against.
    WellFormed,
    /// Errors against its grammar.
    Invalid,
    /// Errors in its syntax.
    NotWellFormed,
    /// It was not checked, and why.
    Skipped(String),
}

impl Status {
    /// The name used in the tools' answers.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::WellFormed => "well_formed",
            Self::Invalid => "invalid",
            Self::NotWellFormed => "not_well_formed",
            Self::Skipped(_) => "skipped",
        }
    }
}

/// Where a problem is, lines and columns from 1 (columns in characters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    /// The other document it is in (a schema or a DTD), when not in the file itself.
    pub file: Option<String>,
    /// Where, when the text it is in could be read.
    pub at: Option<Span>,
}

#[derive(Clone, Debug)]
pub struct FileReport {
    pub path: PathBuf,
    pub relative: String,
    pub status: Status,
    /// The problems, errors first in the order they were found, at most [`CheckOptions::max_problems_per_file`].
    pub problems: Vec<Problem>,
    /// The errors and warnings found, including those not listed.
    pub errors: usize,
    pub warnings: usize,
    /// There were more problems than are listed.
    pub truncated: bool,
    /// The file was read as it is in the editor.
    pub open: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Every file that was checked or skipped, in the order of the walk.
    pub files: Vec<FileReport>,
    /// How many files the folder has to check.
    pub found: usize,
    /// The person stopped the check.
    pub cancelled: bool,
    /// There are files that were not looked at: a limit stopped the walk or the check.
    pub truncated: bool,
    /// Folders that could not be read.
    pub unreadable_folders: usize,
}

impl Report {
    pub fn errors(&self) -> usize {
        self.files.iter().fold(0, |n, f| n.saturating_add(f.errors))
    }

    pub fn warnings(&self) -> usize {
        self.files.iter().fold(0, |n, f| n.saturating_add(f.warnings))
    }

    /// How many files have this status name ([`Status::name`]).
    pub fn count(&self, status: &str) -> usize {
        self.files.iter().filter(|f| f.status.name() == status).count()
    }
}

/// The text of a file as the editor would read it: that of the open document when there is one.
struct Read {
    text: String,
    language: Language,
    /// Bytes not valid in the file's encoding were replaced.
    lossy: bool,
    open: bool,
    /// How many bytes were read from disk (0 for an open document).
    bytes: u64,
}

fn open_text<'a>(open: &'a [OpenText], path: &Path) -> Option<&'a OpenText> {
    if open.is_empty() {
        return None;
    }
    let real = crate::search::real_path(path);
    open.iter().find(|o| o.path == path || o.real() == real)
}

/// Read the file at `path`; the error says why it is not checked.
fn read_text(path: &Path, open: &[OpenText], max_bytes: u64) -> Result<Read, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(found) = open_text(open, path) {
        return Ok(Read { text: found.text.clone(), language: Language::of_name(&name), lossy: false, open: true, bytes: 0 });
    }
    let length = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.len();
    if length > max_bytes {
        return Err(format!("the file is {length} bytes, more than the {max_bytes} that are checked"));
    }
    let loaded = crate::files::read_file(path).map_err(|e| e.to_string())?;
    let bytes = loaded.bytes.len() as u64;
    let document = Document::from_bytes(0, Some(path.to_path_buf()), &loaded.bytes, None).map_err(|e| e.to_string())?;
    Ok(Read { text: document.editor().text(), language: document.language(), lossy: document.is_lossy(), open: false, bytes })
}

fn span_of(buffer: &Buffer, range: &std::ops::Range<usize>) -> Span {
    let (from, to) = (buffer.position(range.start), buffer.position(range.end));
    Span {
        line: from.line.saturating_add(1),
        column: from.col.saturating_add(1),
        end_line: to.line.saturating_add(1),
        end_column: to.col.saturating_add(1),
    }
}

fn problem_of(diagnostic: &Diagnostic, file: Option<String>, at: Option<Span>) -> Problem {
    Problem { severity: diagnostic.severity(), code: diagnostic.code.key(), message: diagnostic.message(), file, at }
}

/// The text of another document a problem is in, for its line and column: only a file under `root` is read.
fn external_buffer(cache: &mut Vec<(String, Option<Buffer>)>, root: &Path, location: &str) -> Option<Buffer> {
    if let Some((_, buffer)) = cache.iter().find(|(l, _)| l == location) {
        return buffer.clone();
    }
    let path = Path::new(location);
    let buffer = std::fs::canonicalize(path)
        .ok()
        .filter(|real| real.starts_with(root))
        .and_then(|real| read_text(&real, &[], MAX_ANALYSED_BYTES as u64).ok())
        .map(|read| Buffer::from_text(&read.text));
    if cache.len() < 64 {
        cache.push((location.to_owned(), buffer.clone()));
    }
    buffer
}

struct Checker {
    validator: Validator,
    /// The documents open in the editor, for the resolver: a schema being edited is what documents are checked against.
    buffers: Vec<(String, Buffer)>,
    root: PathBuf,
    external: Vec<(String, Option<Buffer>)>,
    serial: u64,
}

/// What the checking of one file's text came to.
struct Outcome {
    status: Status,
    problems: Vec<Problem>,
}

impl Checker {
    /// Check a file's text: the syntax, then what it names to be valid against.
    fn check(&mut self, path: &Path, read: &Read) -> Outcome {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let analysis = analyze_as(read.language, &read.text, 0);
        let buffer = Buffer::from_text(&read.text);
        let mut problems: Vec<Problem> = analysis.diagnostics.iter().map(|d| problem_of(d, None, Some(span_of(&buffer, &d.span)))).collect();
        if read.lossy {
            problems.insert(
                0,
                Problem {
                    severity: Severity::Error,
                    code: "encoding.invalid-bytes",
                    message: "The file has bytes that are not valid in its encoding (they are shown as U+FFFD).".to_owned(),
                    file: None,
                    at: None,
                },
            );
        }
        match analysis.skipped {
            Some(Skipped::TooLarge) => return Outcome { status: Status::Skipped("too large to check".to_owned()), problems: Vec::new() },
            Some(Skipped::Failed | Skipped::Cancelled) => {
                return Outcome { status: Status::Skipped("the analysis failed (a bug)".to_owned()), problems: Vec::new() };
            }
            None => {}
        }
        if analysis.error_count() > 0 {
            return Outcome { status: Status::NotWellFormed, problems };
        }
        let kind = doc_kind(&name, Some(&analysis));
        let grammar = match kind {
            DocKind::Xsd | DocKind::Dtd | DocKind::Xml | DocKind::RelaxNgCompact => true,
            DocKind::Json | DocKind::Yaml => xmlcraft_engine::json_validation::names_a_schema(&read.text, read.language),
            DocKind::Html | DocKind::XQuery => false,
        };
        if !grammar {
            let status = if problems.iter().any(|p| p.severity == Severity::Error) { Status::Invalid } else { Status::WellFormed };
            return Outcome { status, problems };
        }
        self.serial = self.serial.saturating_add(1);
        let text = Buffer::from_text(&read.text);
        if kind == DocKind::Xsd {
            self.validator.submit_schema(self.serial, self.serial, &text, Some(path), self.buffers.clone());
        } else {
            self.validator.submit_as(self.serial, self.serial, &text, Some(path), self.buffers.clone(), read.language);
        }
        let Some((_, validation)) = self.validator.poll().pop() else {
            return Outcome { status: Status::Skipped("the validation failed (a bug)".to_owned()), problems };
        };
        // A document that names no grammar is not invalid for that: it is well-formed (and checked against whatever else it names).
        let none_named = validation.problems.iter().any(|p| p.diagnostic.code == Code::VcNoDtd) && validation.consulted.is_empty();
        let seen: std::collections::HashSet<(&'static str, usize, usize)> =
            analysis.diagnostics.iter().map(|d| (d.code.key(), d.span.start, d.span.end)).collect();
        for found in validation.problems.iter().filter(|p| p.diagnostic.code != Code::VcNoDtd) {
            let d = &found.diagnostic;
            match &found.file {
                None if seen.contains(&(d.code.key(), d.span.start, d.span.end)) => {}
                None => problems.push(problem_of(d, None, Some(span_of(&buffer, &d.span)))),
                Some(file) => {
                    // (A `file:` URI is named by its path, as the other places of a project are.)
                    let file = crate::file_uri::path_of(file).unwrap_or_else(|| file.clone());
                    let at = external_buffer(&mut self.external, &self.root, &file).map(|b| span_of(&b, &d.span));
                    problems.push(problem_of(d, Some(file), at));
                }
            }
        }
        let status = match validation.verdict {
            Verdict::Skipped(_) => Status::Skipped("it could not be validated".to_owned()),
            _ if problems.iter().any(|p| p.severity == Severity::Error) => {
                if validation.verdict == Verdict::NotWellFormed {
                    Status::NotWellFormed
                } else {
                    Status::Invalid
                }
            }
            Verdict::NotWellFormed => {
                problems.push(Problem {
                    severity: Severity::Error,
                    code: "syntax.not-well-formed",
                    message: "The document is not well-formed.".to_owned(),
                    file: None,
                    at: None,
                });
                Status::NotWellFormed
            }
            _ if none_named => Status::WellFormed,
            _ => Status::Valid,
        };
        Outcome { status, problems }
    }
}

/// Check every file of `root` that the engine checks ([`is_checked`]): the syntax of each, and each against the grammar it names, found
/// with the resolvers `resolvers` makes (as F8 and `xml_validate` find it: what they may read and whether they may download is theirs to
/// say). `progress(done, total, file)` is called before each file; `cancel` stops the check before the next one.
pub fn check_folder(
    root: &Path,
    options: &CheckOptions,
    resolvers: ResolverFactory,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize, &str),
) -> Report {
    // (Walked by its real path, so that the files are named under it.)
    let root = crate::search::real_path(root);
    let walked = walk::files(&root, &|n| !is_hidden(n) && is_checked(n), options.max_files);
    let mut report = Report { found: walked.files.len(), truncated: walked.truncated, unreadable_folders: walked.unreadable, ..Report::default() };
    // (By real paths, as the walk has them: a document opened as `./a.xsd` is the `a.xsd` a document of the folder names.)
    let buffers = options.open.iter().filter_map(|o| Some((o.real().to_str()?.to_owned(), Buffer::from_text(&o.text)))).collect();
    let mut checker = Checker { validator: Validator::inline(resolvers), buffers, root: root.clone(), external: Vec::new(), serial: 0 };
    let mut total_bytes = 0u64;
    let max_problems = options.max_problems_per_file;
    for (done, path) in walked.files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if total_bytes > options.max_total_bytes {
            report.truncated = true;
            break;
        }
        let name = relative(&root, path);
        progress(done, walked.files.len(), &name);
        // The last-resort guard: a bug in one file's check is said for that file, and the others are checked.
        let checked = xmlcraft_engine::guard(|| match read_text(path, &options.open, options.max_file_bytes) {
            Ok(read) => {
                let outcome = checker.check(path, &read);
                (outcome, read.open, read.bytes)
            }
            Err(why) => (Outcome { status: Status::Skipped(why), problems: Vec::new() }, false, 0),
        });
        let (mut outcome, open, bytes) = checked.unwrap_or_else(|message| {
            log::error!("checking {name} failed: {message}");
            (Outcome { status: Status::Skipped(format!("an internal error stopped it ({message})")), problems: Vec::new() }, false, 0)
        });
        total_bytes = total_bytes.saturating_add(bytes);
        let errors = outcome.problems.iter().filter(|p| p.severity == Severity::Error).count();
        let warnings = outcome.problems.iter().filter(|p| p.severity == Severity::Warning).count();
        let truncated = outcome.problems.len() > max_problems;
        outcome.problems.truncate(max_problems);
        report.files.push(FileReport {
            path: path.clone(),
            relative: name,
            status: outcome.status,
            problems: outcome.problems,
            errors,
            warnings,
            truncated,
            open,
        });
    }
    report
}

/// What the schema index is bounded by.
#[derive(Clone, Debug)]
pub struct SchemaOptions {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_declarations: usize,
    pub open: Vec<OpenText>,
}

impl Default for SchemaOptions {
    fn default() -> Self {
        Self { max_files: 2_000, max_file_bytes: 8 * 1024 * 1024, max_total_bytes: 256 * 1024 * 1024, max_declarations: 100_000, open: Vec::new() }
    }
}

/// A declaration and where it is in the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Indexed {
    pub path: PathBuf,
    pub relative: String,
    /// Declared by a DTD (its names are written with their prefixes).
    pub dtd: bool,
    /// Where the name starts, from 1 (the column in characters).
    pub line: usize,
    pub column: usize,
    pub declaration: Declaration,
}

/// The declarations of the schemas of a project.
#[derive(Clone, Debug, Default)]
pub struct SchemaIndex {
    pub declarations: Vec<Indexed>,
    /// Schema files read.
    pub files: usize,
    /// Schema files that could not be read, or were too large.
    pub skipped: usize,
    /// A limit cut the index short.
    pub truncated: bool,
    pub cancelled: bool,
}

/// The declarations that answer a query.
#[derive(Debug)]
pub struct Found<'a> {
    /// The best first, each with its place in [`SchemaIndex::declarations`].
    pub hits: Vec<(Rank, usize, &'a Indexed)>,
    /// How many answered in all.
    pub total: usize,
}

impl SchemaIndex {
    /// The declarations that answer `query`, at most `max`: the exact names first, then global ones before local ones, by name and place.
    pub fn find(&self, query: &DeclQuery, max: usize) -> Found<'_> {
        let matcher = Matcher::new(query);
        let mut hits: Vec<(Rank, usize, &Indexed)> =
            self.declarations.iter().enumerate().filter_map(|(at, i)| matcher.rank(&i.declaration, i.dtd).map(|rank| (rank, at, i))).collect();
        let total = hits.len();
        hits.sort_by(|(a_rank, _, a), (b_rank, _, b)| {
            (a_rank, !a.declaration.global, a.declaration.name.to_lowercase(), &a.relative, a.declaration.name_span.start).cmp(&(
                b_rank,
                !b.declaration.global,
                b.declaration.name.to_lowercase(),
                &b.relative,
                b.declaration.name_span.start,
            ))
        });
        hits.truncate(max);
        Found { hits, total }
    }
}

/// Read the declarations of the XSDs, WSDLs and DTDs under `root`.
pub fn index_schemas(root: &Path, options: &SchemaOptions, cancel: &AtomicBool) -> SchemaIndex {
    let root = crate::search::real_path(root);
    let walked = walk::files(&root, &|n| !is_hidden(n) && schema_file(n).is_some(), options.max_files);
    let mut index = SchemaIndex { truncated: walked.truncated, skipped: walked.unreadable, ..SchemaIndex::default() };
    let mut total_bytes = 0u64;
    for path in &walked.files {
        if cancel.load(Ordering::Relaxed) {
            index.cancelled = true;
            break;
        }
        if total_bytes > options.max_total_bytes || index.declarations.len() >= options.max_declarations {
            index.truncated = true;
            break;
        }
        let Some(kind) = path.file_name().and_then(|n| schema_file(&n.to_string_lossy())) else { continue };
        let room = options.max_declarations.saturating_sub(index.declarations.len());
        let read = xmlcraft_engine::guard(|| {
            read_text(path, &options.open, options.max_file_bytes).map(|read| {
                let location = path.to_string_lossy();
                let (found, truncated) = declarations(kind, &read.text, &location, room);
                let buffer = Buffer::from_text(&read.text);
                let name = relative(&root, path);
                let indexed: Vec<Indexed> = found
                    .into_iter()
                    .map(|declaration| {
                        let at = buffer.position(declaration.name_span.start);
                        Indexed {
                            path: path.clone(),
                            relative: name.clone(),
                            dtd: kind == SchemaFile::Dtd,
                            line: at.line.saturating_add(1),
                            column: at.col.saturating_add(1),
                            declaration,
                        }
                    })
                    .collect();
                (indexed, truncated, read.bytes)
            })
        });
        match read {
            Ok(Ok((indexed, truncated, bytes))) => {
                index.files = index.files.saturating_add(1);
                index.truncated |= truncated;
                total_bytes = total_bytes.saturating_add(bytes);
                index.declarations.extend(indexed);
            }
            Ok(Err(_)) => index.skipped = index.skipped.saturating_add(1),
            Err(message) => {
                log::error!("indexing {} failed: {message}", path.display());
                index.skipped = index.skipped.saturating_add(1);
            }
        }
    }
    index
}

/// One entry of a listing of a whole tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub relative: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    /// How deep it is under the root: an entry of the root is 1.
    pub depth: usize,
}

/// The entries under `root`, folder by folder (breadth first), to `depth` levels and at most `max`; the flag says there are more.
pub fn list_tree(root: &Path, depth: usize, max: usize) -> std::io::Result<(Vec<TreeEntry>, bool, usize)> {
    let root = std::fs::canonicalize(root)?;
    let mut entries = Vec::new();
    let mut more = false;
    let mut links = 0usize;
    let mut queue = std::collections::VecDeque::from([(root.clone(), 1usize)]);
    let mut folders = 0usize;
    while let Some((folder, level)) = queue.pop_front() {
        folders += 1;
        if folders > walk::MAX_FOLDERS {
            more = true;
            break;
        }
        // (The first folder is the root: that it cannot be read is an error; a folder under it that cannot is left out.)
        let listing = match list_folder(&root, &folder, MAX_LISTED) {
            Ok(listing) => listing,
            Err(e) if level == 1 => return Err(e),
            Err(_) => continue,
        };
        links = links.saturating_add(listing.links);
        more |= listing.more > 0 || listing.cut;
        for entry in listing.entries {
            if entries.len() >= max {
                return Ok((entries, true, links));
            }
            if entry.kind == EntryKind::Folder && !is_skipped_by_checks(&entry.name) {
                if level < depth.min(walk::MAX_DEPTH) {
                    queue.push_back((entry.path.clone(), level + 1));
                } else {
                    more = true;
                }
            }
            entries.push(TreeEntry { relative: relative(&root, &entry.path), path: entry.path, kind: entry.kind, depth: level });
        }
    }
    Ok((entries, more, links))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use xmlcraft_resolve::{Environment, FixedClock, Policy, Resolver};

    use super::*;
    use crate::schema_files::LocalFiles;

    fn resolvers() -> ResolverFactory {
        Arc::new(|buffers| {
            let env = Environment { buffers, files: Arc::new(LocalFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
            Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
        })
    }

    fn write(root: &Path, name: &str, text: impl AsRef<[u8]>) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("writes");
    }

    fn check(root: &Path, options: &CheckOptions) -> Report {
        check_folder(root, options, resolvers(), &AtomicBool::new(false), &mut |_, _, _| {})
    }

    fn statuses(report: &Report) -> Vec<String> {
        report.files.iter().map(|f| format!("{} {}", f.relative, f.status.name())).collect()
    }

    fn names(listing: &Listing) -> Vec<String> {
        listing.entries.iter().map(|e| if e.kind == EntryKind::Folder { format!("{}/", e.name) } else { e.name.clone() }).collect()
    }

    #[test]
    fn a_folder_is_listed_folders_first_without_hidden_entries_or_links() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        for f in ["b.xml", "A.xml", "z/x.xml", "a/y.xml", ".hidden", ".git/config"] {
            write(root, f, "x");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("etc")).expect("link");
            std::os::unix::fs::symlink(root, root.join("loop")).expect("link");
        }
        let listing = list_folder(root, root, 100).expect("lists");
        assert_eq!(names(&listing), ["a/", "z/", "A.xml", "b.xml"]);
        assert_eq!(listing.more, 0);
        #[cfg(unix)]
        assert_eq!(listing.links, 2);
        let few = list_folder(root, root, 3).expect("lists");
        assert_eq!((few.entries.len(), few.more), (3, 1));
        assert!(list_folder(root, &root.join("a"), 10).is_ok());
    }

    #[test]
    fn a_folder_outside_the_project_is_not_listed_however_it_is_spelled() {
        let dir = tempfile::tempdir().expect("dir");
        let outside = tempfile::tempdir().expect("outside");
        write(outside.path(), "secret.xml", "<s/>");
        assert!(list_folder(dir.path(), outside.path(), 10).is_err());
        assert!(list_folder(dir.path(), &dir.path().join(".."), 10).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("door")).expect("link");
            assert!(list_folder(dir.path(), &dir.path().join("door"), 10).is_err(), "a link leads out");
        }
    }

    #[test]
    fn a_tree_is_listed_breadth_first_to_a_depth_and_a_count() {
        let dir = tempfile::tempdir().expect("dir");
        write(dir.path(), "a/b/c.xml", "<c/>");
        write(dir.path(), "top.xml", "<t/>");
        write(dir.path(), "node_modules/m/x.xml", "<x/>");
        let (all, more, _) = list_tree(dir.path(), 8, 100).expect("lists");
        let shown: Vec<&str> = all.iter().map(|e| e.relative.as_str()).collect();
        assert_eq!(shown, ["a", "node_modules", "top.xml", "a/b", "a/b/c.xml"]);
        assert!(!more);
        let (top, more, _) = list_tree(dir.path(), 1, 100).expect("lists");
        assert_eq!((top.len(), more), (3, true));
        let (two, more, _) = list_tree(dir.path(), 8, 2).expect("lists");
        assert_eq!((two.len(), more), (2, true));
        assert!(list_tree(&dir.path().join("missing"), 2, 2).is_err());
    }

    const XS: &str = "http://www.w3.org/2001/XMLSchema";
    const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        write(
            root,
            "schema/order.xsd",
            format!(
                "<xs:schema xmlns:xs=\"{XS}\"><xs:element name=\"order\"><xs:complexType><xs:sequence><xs:element name=\"id\" type=\"xs:int\"/></xs:sequence></xs:complexType></xs:element></xs:schema>"
            ),
        );
        write(root, "good.xml", format!("<order {XSI} xsi:noNamespaceSchemaLocation=\"schema/order.xsd\"><id>1</id></order>"));
        write(root, "bad.xml", format!("<order {XSI} xsi:noNamespaceSchemaLocation=\"schema/order.xsd\"><id>one</id></order>"));
        write(root, "broken.xml", "<a><b></a>");
        write(root, "plain.xml", "<a/>");
        write(root, "note.dtd", "<!ELEMENT note (#PCDATA)>");
        write(root, "data.json", "{\"a\": 1}");
        write(root, "typed.json", "{\"$schema\": \"s.json\", \"n\": 0}");
        write(root, "s.json", "{\"properties\": {\"n\": {\"minimum\": 1}}}");
        write(root, "bad.yaml", "a: [1,\n");
        write(root, "readme.txt", "not checked <");
        dir
    }

    #[test]
    fn a_project_check_checks_each_file_against_what_it_names() {
        let dir = project();
        let report = check(dir.path(), &CheckOptions::default());
        assert_eq!(
            statuses(&report),
            [
                "bad.xml invalid",
                "bad.yaml not_well_formed",
                "broken.xml not_well_formed",
                "data.json well_formed",
                "good.xml valid",
                "note.dtd valid",
                "plain.xml well_formed",
                "s.json well_formed",
                "typed.json invalid",
                "schema/order.xsd valid",
            ]
        );
        let bad = report.files.iter().find(|f| f.relative == "bad.xml").expect("bad.xml");
        assert_eq!((bad.errors, bad.problems.first().and_then(|p| p.at).map(|a| a.line)), (1, Some(1)), "{:?}", bad.problems);
        assert_eq!(report.found, 10, "a text file is not checked");
        assert!(report.errors() >= 4 && !report.truncated && !report.cancelled);
        assert_eq!((report.count("valid"), report.count("well_formed")), (3, 3));
    }

    #[test]
    fn a_problem_in_a_schema_is_placed_in_the_schema() {
        let dir = tempfile::tempdir().expect("dir");
        write(dir.path(), "s.xsd", format!("<xs:schema xmlns:xs=\"{XS}\">\n  <xs:element name=\"order\" type=\"nothing\"/>\n</xs:schema>"));
        write(dir.path(), "a.xml", format!("<order {XSI} xsi:noNamespaceSchemaLocation=\"s.xsd\"/>"));
        let report = check(dir.path(), &CheckOptions::default());
        let doc = report.files.iter().find(|f| f.relative == "a.xml").expect("a.xml");
        let theirs = doc.problems.iter().find(|p| p.file.is_some()).expect("a problem in the schema");
        assert_eq!(theirs.at.map(|a| a.line), Some(2), "{theirs:?}");
    }

    #[test]
    fn an_open_document_is_checked_as_it_is_in_the_editor() {
        let dir = project();
        let path = dir.path().join("good.xml");
        let edited = format!("<order {XSI} xsi:noNamespaceSchemaLocation=\"schema/order.xsd\"><id>x</id></order>");
        let options = CheckOptions { open: vec![OpenText::new(path, edited, xmlcraft_text::eol::Eol::Lf, 1)], ..CheckOptions::default() };
        let report = check(dir.path(), &options);
        let good = report.files.iter().find(|f| f.relative == "good.xml").expect("good.xml");
        assert_eq!((good.status.name(), good.open), ("invalid", true));
    }

    #[test]
    fn limits_cancel_and_files_that_cannot_be_read_are_said() {
        let dir = project();
        let few = check(dir.path(), &CheckOptions { max_files: 3, ..CheckOptions::default() });
        assert_eq!((few.files.len(), few.truncated), (3, true));
        let small = check(dir.path(), &CheckOptions { max_file_bytes: 8, ..CheckOptions::default() });
        assert!(small.files.iter().any(|f| matches!(&f.status, Status::Skipped(why) if why.contains("bytes"))), "{:?}", statuses(&small));
        let one = check(dir.path(), &CheckOptions { max_total_bytes: 1, ..CheckOptions::default() });
        assert!(one.truncated && one.files.len() < 10);
        let capped = check(dir.path(), &CheckOptions { max_problems_per_file: 0, ..CheckOptions::default() });
        let bad = capped.files.iter().find(|f| f.relative == "bad.xml").expect("bad.xml");
        assert_eq!((bad.problems.len(), bad.errors, bad.truncated), (0, 1, true));
        // Stopped before the second file.
        let cancel = AtomicBool::new(false);
        let report = check_folder(dir.path(), &CheckOptions::default(), resolvers(), &cancel, &mut |done, _, _| {
            if done == 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!((report.files.len(), report.cancelled), (1, true));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().expect("dir");
            write(dir.path(), "locked.xml", "<a/>");
            write(dir.path(), "latin.xml", b"<?xml version=\"1.0\"?><a>\xe9</a>");
            fs::set_permissions(dir.path().join("locked.xml"), fs::Permissions::from_mode(0o000)).expect("chmod");
            let report = check(dir.path(), &CheckOptions::default());
            let locked = report.files.iter().find(|f| f.relative == "locked.xml").expect("locked");
            // (Running as root reads anything.)
            if fs::read(dir.path().join("locked.xml")).is_err() {
                assert!(matches!(locked.status, Status::Skipped(_)), "{:?}", locked.status);
            }
            let latin = report.files.iter().find(|f| f.relative == "latin.xml").expect("latin");
            assert!(latin.errors > 0 && latin.problems.iter().any(|p| p.code == "encoding.invalid-bytes"), "{:?}", latin.problems);
        }
    }

    #[test]
    fn a_link_that_loops_or_leads_out_is_neither_checked_nor_indexed() {
        #[cfg(unix)]
        {
            let dir = project();
            let outside = tempfile::tempdir().expect("outside");
            write(outside.path(), "secret.xml", "<secret");
            write(outside.path(), "secret.xsd", format!("<xs:schema xmlns:xs=\"{XS}\"><xs:element name=\"secret\"/></xs:schema>"));
            std::os::unix::fs::symlink(outside.path(), dir.path().join("door")).expect("link");
            std::os::unix::fs::symlink(outside.path().join("secret.xml"), dir.path().join("door.xml")).expect("link");
            std::os::unix::fs::symlink(dir.path(), dir.path().join("schema/back")).expect("loop");
            let report = check(dir.path(), &CheckOptions::default());
            assert!(report.files.iter().all(|f| !f.relative.contains("secret") && !f.relative.contains("door") && !f.relative.contains("back")));
            let index = index_schemas(dir.path(), &SchemaOptions::default(), &AtomicBool::new(false));
            assert!(index.declarations.iter().all(|d| d.declaration.name != "secret"));
            assert_eq!(index.files, 2);
        }
    }

    #[test]
    fn declarations_are_found_by_name_across_the_schemas() {
        let dir = project();
        write(dir.path(), "x.dtd", "<!ELEMENT order (id)>\n<!ELEMENT id (#PCDATA)>");
        let index = index_schemas(dir.path(), &SchemaOptions::default(), &AtomicBool::new(false));
        assert_eq!((index.files, index.skipped, index.truncated), (3, 0, false));
        let found = index.find(&DeclQuery { text: "order".into(), ..DeclQuery::default() }, 10);
        let shown: Vec<String> =
            found.hits.iter().map(|(_, _, i)| format!("{}:{}:{} {}", i.relative, i.line, i.column, i.declaration.name)).collect();
        assert_eq!(shown, ["schema/order.xsd:1:74 order", "x.dtd:1:11 order"]);
        assert_eq!(found.total, 2);
        let ids = index.find(&DeclQuery { text: "id".into(), ..DeclQuery::default() }, 1);
        assert_eq!((ids.hits.len(), ids.total > 1), (1, true), "the list is capped, the count is not");
        let capped = index_schemas(dir.path(), &SchemaOptions { max_declarations: 1, ..SchemaOptions::default() }, &AtomicBool::new(false));
        assert_eq!((capped.declarations.len(), capped.truncated), (1, true));
        let cancel = AtomicBool::new(true);
        assert!(index_schemas(dir.path(), &SchemaOptions::default(), &cancel).cancelled);
    }
}
