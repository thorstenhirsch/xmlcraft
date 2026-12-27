//! One open document: its text and editor, how its file is encoded, and whether it has changes that are not saved.
//!
//! The text is the model (CLAUDE.md): opening a file and saving it without editing writes the same bytes, whatever the encoding, byte
//! order mark and line endings. Where reading had to replace something (bytes that are not valid in the encoding), the document says so
//! and refuses to overwrite the file it came from, so nothing is lost without the user choosing it.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use xmlcraft_editor::{Editor, Settings, Syntax};

use crate::editor_preferences::EditorPreferences;
use crate::language::{JsonFlavor, Language};
use xmlcraft_format::{BlankLines, FormatError, FormatOptions, Indent};
use xmlcraft_syntax::{Lexer, TokenKind};
use xmlcraft_text::Edit;
use xmlcraft_text::encoding::{
    Detected, EncodeError, Encoding, Unmappable, declared_encoding_span, decode, encode_chunks, sniff, unmappable_characters,
};
use xmlcraft_text::eol::{Eol, LineEndings, convert, cr_to_buffer};

/// Files larger than this are not opened (until large-file mode, M1.15).
pub const MAX_OPEN_BYTES: usize = 256 * 1024 * 1024;

/// How much of the start of the text is looked at for the XML declaration.
const DECLARATION_HEAD: usize = 4096;

/// How many unmappable characters are collected; more than this is not a few stray characters.
const MAX_UNMAPPABLE: usize = 100_000;

fn syntax_of(language: Language) -> Syntax {
    match language {
        // (A DTD is typed as markup: its comments and quotes are XML's.)
        Language::Xml | Language::Dtd => Syntax::Xml,
        Language::Html => Syntax::Html,
        // (Typed with brackets and both quotes paired, as JSON5 is.)
        Language::XQuery | Language::RelaxNgCompact => Syntax::Json5,
        Language::Json(crate::language::JsonFlavor::Json5) => Syntax::Json5,
        Language::Json(_) | Language::Bson => Syntax::Json,
        Language::Yaml => Syntax::Yaml,
    }
}

/// What a file looked like when it was last read or written, to notice that something else changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// When the file's inode last changed, as (seconds, nanoseconds): any write moves it, even one that keeps the size and puts the
    /// modification time back. Only where the platform has it (Unix).
    pub changed: Option<(i64, i64)>,
    /// Which file it is, as (device, inode), so that two paths to one file are known to be one. Only where the platform has it (Unix).
    pub file_id: Option<(u64, u64)>,
    /// The SHA-256 of the bytes that were read or written, where they are known. It tells a change of the file's attributes, which moves
    /// `changed` and nothing else, from a write that left the size and the modification time as they were.
    pub digest: Option<[u8; 32]>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    TooLarge {
        len: usize,
        max: usize,
    },
    /// The bytes are not what the name says they are (a `.bson` file that is not BSON).
    Invalid(String),
    /// A PDF with no XML in it: the reason. An invoice may still be made from its pages.
    NoXml(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::TooLarge { len, max } => write!(f, "the file is {len} bytes, more than the {max} bytes XmlCraft opens"),
            OpenError::Invalid(why) | OpenError::NoXml(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for OpenError {}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    /// A character the file's encoding cannot hold. Writing it as a character reference (where XML allows one), or another encoding, is
    /// the user's choice: [`Document::apply_character_references`] and [`Document::set_encoding`].
    Unmappable(EncodeError),
    /// Reading the file replaced bytes that were not valid; saving over it would make that permanent.
    Lossy,
    /// The text is not what the file format needs (a BSON file whose text is not valid Extended JSON): the reason.
    Invalid(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Unmappable(e) => e.fmt(f),
            SaveError::Lossy => f.write_str("the file has bytes that are not valid in its encoding, and saving would replace them for good"),
            SaveError::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for SaveError {}

/// What [`Document::prepare_save_as`] did, to be taken back if the save fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveAsPrep {
    edited: Option<u64>,
}

pub struct Document {
    id: u64,
    name: String,
    path: Option<PathBuf>,
    editor: Editor,
    encoding: Detected,
    lossy: bool,
    /// The editor's text state ([`Editor::state_id`]) when the file was last read or written: undoing back to it makes the document
    /// clean again.
    saved_state: u64,
    /// The encoding and byte-order mark the file has: another one makes the document dirty until it is the same again.
    saved_encoding: (Encoding, bool),
    stamp: Option<FileStamp>,
    /// The line endings of the text, counted for the editor version in the first part (counting reads the whole text).
    endings: Cell<Option<(u64, LineEndings)>>,
    /// A BSON file: its documents as they were read (or last saved) with the bytes of each, so that a document that is not edited is
    /// written back as the exact bytes it came from.
    bson: Option<Vec<(xmlcraft_bson::Document, Vec<u8>)>>,
    /// An Avro file as it was read, so that what nobody edited is written back as it was.
    avro: Option<xmlcraft_avro::Container>,
    /// A PDF file: the document shows the XML embedded in it, and saving it writes the PDF back with that XML replaced.
    pdf: Option<PdfSource>,
    /// The text of a `.ent` file starts with an element: it is the content of a document, not declarations.
    holds_elements: bool,
}

/// What a PDF document came from: the whole file, and the embedded XML as it was.
struct PdfSource {
    /// The bytes of the PDF as they were read (or last written). Shared, so that a preview of its pages does not copy them.
    file: Arc<Vec<u8>>,
    /// The name of the embedded file shown.
    name: String,
    /// The bytes of that embedded file, as they were read (or last written): text that encodes to the same is not a change.
    xml: Vec<u8>,
    /// Why the file would not be written (encrypted, signed, damaged), if it would not.
    not_editable: Option<String>,
    /// How the embedded file relates to the PDF (`/AFRelationship`: `Alternative`, `Data`, `Source`), when the PDF says.
    relationship: Option<String>,
}

/// What a PDF document shows: the embedded file, how it relates to the PDF, and the sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PdfEmbedded<'a> {
    pub name: &'a str,
    pub relationship: Option<&'a str>,
    /// The bytes of the embedded file as it was read (or last written).
    pub xml_bytes: usize,
    /// The bytes of the whole PDF.
    pub pdf_bytes: usize,
}

/// Whether a file name is that of an entity file, whose text may be declarations or the content of a document.
fn is_entity_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("ent"))
}

/// Whether `text` starts with an element, after its text declaration, comments, instructions and white space.
fn starts_with_element(text: &str) -> bool {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    while let Some((after, close)) = rest.strip_prefix("<?").map(|r| (r, "?>")).or_else(|| rest.strip_prefix("<!--").map(|r| (r, "-->"))) {
        let Some(end) = after.find(close) else { return false };
        rest = after.get(end.saturating_add(close.len())..).unwrap_or_default().trim_start();
    }
    rest.strip_prefix('<').and_then(|name| name.chars().next()).is_some_and(xmlcraft_syntax::is_name_start_char)
}

/// Whether a file name says PDF.
fn is_avro_name(name: &str) -> bool {
    name.rsplit(['/', '\\']).next().and_then(|file| file.rsplit_once('.')).is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("avro"))
}

fn is_pdf_name(name: &str) -> bool {
    name.rsplit(['/', '\\']).next().and_then(|file| file.rsplit_once('.')).is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
}

/// Names the XML of an e-invoice is usually embedded under, first choice first.
const INVOICE_XML_NAMES: &[&str] =
    &["factur-x.xml", "zugferd-invoice.xml", "xrechnung.xml", "order-x.xml", "cida.xml", "ubl-invoice.xml", "ubl.xml", "cii.xml", "invoice.xml"];

fn is_xml_file(file: &xmlcraft_pdf::EmbeddedFile) -> bool {
    let by_name = file.name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("xml"));
    let by_type = file.mime.as_deref().is_some_and(|m| {
        let m = m.to_ascii_lowercase();
        m == "text/xml" || m == "application/xml" || m.ends_with("+xml")
    });
    by_name || by_type
}

impl Document {
    /// A new, empty document that has no file yet.
    pub fn untitled(id: u64, number: usize) -> Self {
        let editor = Editor::new("");
        let encoding = Detected::utf8();
        Self {
            id,
            name: format!("Untitled-{number}"),
            path: None,
            saved_state: editor.state_id(),
            saved_encoding: (encoding.encoding, encoding.bom),
            editor,
            encoding,
            lossy: false,
            stamp: None,
            endings: Cell::new(None),
            bson: None,
            avro: None,
            pdf: None,
            holds_elements: false,
        }
    }

    /// A document read from the bytes of a file.
    pub fn from_bytes(id: u64, path: Option<PathBuf>, bytes: &[u8], stamp: Option<FileStamp>) -> Result<Self, OpenError> {
        if bytes.len() > MAX_OPEN_BYTES {
            return Err(OpenError::TooLarge { len: bytes.len(), max: MAX_OPEN_BYTES });
        }
        let name = path.as_deref().and_then(Path::file_name).map_or_else(|| "Untitled".to_owned(), |n| n.to_string_lossy().into_owned());
        if Language::of_name(&name) == Language::Bson && !bytes.is_empty() {
            return Self::from_bson(id, name, path, bytes, stamp);
        }
        if is_avro_name(&name) && !bytes.is_empty() {
            return Self::from_avro(id, name, path, bytes, stamp);
        }
        if is_pdf_name(&name) {
            return Self::from_pdf(id, name, path, bytes, stamp);
        }
        let encoding = sniff(bytes);
        let decoded = decode(bytes, &encoding);
        let holds_elements = is_entity_name(&name) && starts_with_element(&decoded.text);
        let language = if holds_elements { Language::Xml } else { Language::of_name(&name) };
        let mut editor = editor_for(&decoded.text, language);
        let saved_encoding = (encoding.encoding, encoding.bom);
        editor.set_syntax(syntax_of(language));
        Ok(Self {
            id,
            name,
            path,
            saved_state: editor.state_id(),
            saved_encoding,
            editor,
            encoding,
            lossy: decoded.lossy,
            stamp,
            endings: Cell::new(None),
            bson: None,
            avro: None,
            pdf: None,
            holds_elements,
        })
    }

    /// An Avro object container file: shown as JSON Lines, the schema and then a record to a line.
    fn from_avro(id: u64, name: String, path: Option<PathBuf>, bytes: &[u8], stamp: Option<FileStamp>) -> Result<Self, OpenError> {
        let container = xmlcraft_avro::read(bytes).map_err(|e| OpenError::Invalid(format!("this Avro file cannot be opened ({e})")))?;
        let language = Language::Json(JsonFlavor::Lines);
        let encoding = Detected::utf8();
        let mut editor = Editor::with_settings("", settings_for(container.text(), language));
        editor.load(container.text());
        editor.set_syntax(syntax_of(language));
        Ok(Self {
            id,
            name,
            path,
            saved_state: editor.state_id(),
            saved_encoding: (encoding.encoding, encoding.bom),
            editor,
            encoding,
            lossy: false,
            stamp,
            endings: Cell::new(None),
            bson: None,
            avro: Some(container),
            pdf: None,
            holds_elements: false,
        })
    }

    /// The bytes of an Avro file: the records the text stands for (a text that was not edited gives the bytes it came from).
    fn avro_bytes(&self) -> Result<Vec<u8>, SaveError> {
        xmlcraft_avro::write(&self.editor.text(), self.avro.as_ref()).map_err(|e| SaveError::Invalid(format!("the text is not an Avro file ({e})")))
    }

    /// A BSON file: shown as the Extended JSON text of its documents. A file that is not BSON is not opened as text (it would be saved
    /// back as something else).
    fn from_bson(id: u64, name: String, path: Option<PathBuf>, bytes: &[u8], stamp: Option<FileStamp>) -> Result<Self, OpenError> {
        let read = xmlcraft_bson::read_with_ranges(bytes).map_err(|e| OpenError::Invalid(format!("this is not a BSON file ({e})")))?;
        let documents: Vec<xmlcraft_bson::Document> = read.iter().map(|(d, _)| d.clone()).collect();
        let (text, _) = xmlcraft_bson::to_text(&documents, true)
            .map_err(|e| OpenError::Invalid(format!("this BSON file cannot be shown as text ({})", e.message)))?;
        let originals = read.into_iter().map(|(d, range)| (d, bytes.get(range).unwrap_or_default().to_vec())).collect();
        let encoding = Detected::utf8();
        let mut editor = Editor::with_settings("", settings_for(&text, Language::Bson));
        editor.load(&text);
        editor.set_syntax(Syntax::Json);
        Ok(Self {
            id,
            name,
            path,
            saved_state: editor.state_id(),
            saved_encoding: (encoding.encoding, encoding.bom),
            editor,
            encoding,
            lossy: false,
            stamp,
            endings: Cell::new(None),
            bson: Some(originals),
            avro: None,
            pdf: None,
            holds_elements: false,
        })
    }

    /// A PDF file: shown as the XML embedded in it (the invoice of a ZUGFeRD, Factur-X or XRechnung PDF). A PDF with no embedded XML, one
    /// that is not a PDF and an encrypted one are not opened as text (they would be saved back as something else).
    fn from_pdf(id: u64, name: String, path: Option<PathBuf>, bytes: &[u8], stamp: Option<FileStamp>) -> Result<Self, OpenError> {
        let pdf = xmlcraft_pdf::Pdf::open(bytes.to_vec()).map_err(|e| OpenError::Invalid(format!("this PDF cannot be opened ({e})")))?;
        let files = pdf.embedded_files();
        let xml: Vec<&xmlcraft_pdf::EmbeddedFile> = files.iter().filter(|f| is_xml_file(f)).collect();
        let chosen = INVOICE_XML_NAMES
            .iter()
            .find_map(|wanted| xml.iter().find(|f| f.name.eq_ignore_ascii_case(wanted)))
            .or_else(|| xml.first())
            .copied()
            .ok_or_else(|| {
                let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
                OpenError::NoXml(if names.is_empty() {
                    "this PDF has no embedded file, so there is no XML to show".to_owned()
                } else {
                    format!("this PDF has no embedded XML file (it has: {})", names.join(", "))
                })
            })?;
        let data = pdf.embedded_data(chosen).map_err(|e| OpenError::Invalid(format!("the embedded file {} cannot be read ({e})", chosen.name)))?;
        let encoding = sniff(&data);
        let decoded = decode(&data, &encoding);
        let mut editor = editor_for(&decoded.text, Language::Xml);
        editor.set_syntax(Syntax::Xml);
        let source = PdfSource {
            file: Arc::new(bytes.to_vec()),
            name: chosen.name.clone(),
            xml: data,
            not_editable: pdf.why_not_editable(),
            relationship: chosen.relationship.clone(),
        };
        Ok(Self {
            id,
            name,
            path,
            saved_state: editor.state_id(),
            saved_encoding: (encoding.encoding, encoding.bom),
            editor,
            encoding,
            lossy: decoded.lossy,
            stamp,
            endings: Cell::new(None),
            bson: None,
            avro: None,
            pdf: Some(source),
            holds_elements: false,
        })
    }

    /// For a PDF document, the name of the embedded file it shows.
    pub fn pdf_embedded_name(&self) -> Option<&str> {
        self.pdf.as_ref().map(|p| p.name.as_str())
    }

    /// For a PDF document, the file embedded in it that it shows, how that relates to the PDF, and the sizes.
    pub fn pdf_embedded(&self) -> Option<PdfEmbedded<'_>> {
        self.pdf.as_ref().map(|p| PdfEmbedded {
            name: &p.name,
            relationship: p.relationship.as_deref(),
            xml_bytes: p.xml.len(),
            pdf_bytes: p.file.len(),
        })
    }

    /// For a PDF document, the bytes of the PDF as they were read (or last saved): what its pages show. An edit of the embedded XML
    /// does not change them until the document is saved, and never changes what the pages say.
    pub fn pdf_file(&self) -> Option<Arc<Vec<u8>>> {
        self.pdf.as_ref().map(|p| p.file.clone())
    }

    /// For a PDF document, why saving it as a PDF would be refused (it is encrypted, signed, certified or damaged), if it would.
    pub fn pdf_not_editable(&self) -> Option<&str> {
        self.pdf.as_ref().and_then(|p| p.not_editable.as_deref())
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The name shown on the tab: the file's name, or `Untitled-N`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the document is written in, by its name (a `.ent` file that was found to hold elements is XML).
    pub fn language(&self) -> Language {
        if self.holds_elements && is_entity_name(&self.name) {
            return Language::Xml;
        }
        Language::of_name(&self.name)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Give a document that is not a file yet (generated text, a new document) the name it is shown and saved under by default.
    /// A document that is a file keeps the name of its file.
    pub fn name_untitled(&mut self, name: &str) {
        if self.path.is_none() && !name.is_empty() {
            self.name = name.to_owned();
            self.editor.set_syntax(syntax_of(self.language()));
        }
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }

    /// Make typing in the name of a tag change the name in the element's other tag too, if the single caret is in a tag name. For a caller
    /// that has no analysis of the text (a window has: it links with `Analysis::linked_names`); the text is analysed now. Returns whether
    /// names are linked.
    pub fn link_tag_names(&mut self) -> bool {
        self.link_tag_names_by(crate::analysis::analyze_guarded)
    }

    /// [`Self::link_tag_names`] with the analysis done by `analyse` (the fuzzer's self-check passes the unguarded one, so that a panic in
    /// the analysis is seen and not turned into "no pairs").
    pub fn link_tag_names_by(&mut self, analyse: impl FnOnce(&str, u64) -> crate::analysis::Analysis) -> bool {
        let editor = &mut self.editor;
        let [caret] = editor.carets() else {
            editor.unlink_names();
            return false;
        };
        if !caret.is_empty() {
            editor.unlink_names();
            return false;
        }
        if editor.caret_in_linked_names() {
            return true;
        }
        let at = caret.head();
        // Only a caret in a tag can be in a name, and a text too large to analyse has no pairs: neither is worth copying the text for.
        if editor.buffer().len() > crate::analysis::MAX_ANALYSED_BYTES || !editor.caret_in_tag() {
            editor.unlink_names();
            return false;
        }
        let analysis = analyse(&editor.text(), editor.version());
        match analysis.skipped.is_none().then(|| analysis.linked_names(at)).flatten() {
            Some([a, b]) => editor.link_names(a, b),
            None => {
                editor.unlink_names();
                false
            }
        }
    }

    /// Whether the text, or how it would be written, differs from what was last saved. Undoing back to the saved text is clean again.
    pub fn is_dirty(&self) -> bool {
        self.editor.state_id() != self.saved_state || (self.encoding.encoding, self.encoding.bom) != self.saved_encoding
    }

    /// How the file is encoded, with its byte-order mark and what its XML declaration says.
    pub fn encoding(&self) -> &Detected {
        &self.encoding
    }

    /// Reading replaced bytes that were not valid in the encoding.
    pub fn is_lossy(&self) -> bool {
        self.lossy
    }

    pub fn stamp(&self) -> Option<&FileStamp> {
        self.stamp.as_ref()
    }

    /// Remember the file as it is on disk now, without touching the text: only its attributes changed, or the user chose to keep their
    /// version and the change that was noticed is not asked about again.
    pub fn set_stamp(&mut self, stamp: Option<FileStamp>) {
        self.stamp = stamp;
    }

    /// Take what typing does and how wide a tab is shown from the person's preferences.
    pub fn apply_preferences(&mut self, preferences: &EditorPreferences) {
        let mut settings = self.editor.settings().clone();
        settings.tab_width = preferences.tab_width;
        settings.auto_pair = preferences.auto_pair;
        settings.auto_close = preferences.auto_close;
        self.editor.set_settings(settings);
    }

    /// Take the preferences for a document that was just made or opened: also how new lines are ended and indented, where its
    /// text does not say.
    pub fn adopt_preferences(&mut self, preferences: &EditorPreferences) {
        self.apply_preferences(preferences);
        let mut settings = self.editor.settings().clone();
        if self.line_endings().total() == 0 {
            settings.eol = preferences.new_line_ending;
        }
        let buffer = self.editor.buffer();
        let mut end = buffer.len().min(INDENT_SAMPLE);
        while end > 0 && !buffer.is_boundary(end) {
            end -= 1;
        }
        let head = buffer.slice(0..end).unwrap_or_default();
        match detect_indent(&head, self.language()) {
            None => (settings.use_tabs, settings.indent_size) = (preferences.use_tabs, preferences.indent_size),
            // (Tabs say nothing about how wide a level is.)
            Some((true, None)) => settings.indent_size = preferences.indent_size,
            Some(_) => {}
        }
        self.editor.set_settings(settings);
    }

    /// Give a document the app made this text, written with `eol`.
    pub fn load_generated(&mut self, text: &str, eol: Eol) {
        let text = convert(text, eol.in_buffer());
        self.editor.load(&text);
        let mut settings = self.editor.settings().clone();
        settings.eol = eol;
        self.editor.set_settings(settings);
    }

    /// The text with the line breaks it is written with (those of a CR document are CR): what is kept of unsaved work.
    pub fn text_as_written(&self) -> String {
        let text = self.editor.text();
        if self.editor.settings().eol == Eol::Cr { convert(&text, Eol::Cr) } else { text }
    }

    /// Give a document that was just made this text, as if a file had held it: the breaks of a text that has only CR are lines.
    pub fn load_written(&mut self, written: &str) {
        let held = cr_to_buffer(written);
        self.editor.load(held.as_deref().unwrap_or(written));
        if held.is_some() {
            let mut settings = self.editor.settings().clone();
            settings.eol = Eol::Cr;
            self.editor.set_settings(settings);
        }
    }

    /// Put what [`Document::text_as_written`] gave in place of the text, as one undoable step. False when nothing changes.
    pub fn restore_written(&mut self, written: &str) -> bool {
        let held = cr_to_buffer(written);
        let now = self.editor.settings().eol;
        let eol = match &held {
            Some(_) => Eol::Cr,
            // (A CR document whose breaks are now others was converted. Without any break there is nothing to tell by.)
            None if now == Eol::Cr => LineEndings::count(written).for_new_lines().unwrap_or(Eol::Cr),
            None => now,
        };
        self.editor.restore_text(held.as_deref().unwrap_or(written), eol)
    }

    /// The line endings in the text now. Counted once per version of the text, so asking every frame costs nothing while it does not
    /// change.
    pub fn line_endings(&self) -> LineEndings {
        let version = self.editor.version();
        let counted = match self.endings.get() {
            Some((counted_for, endings)) if counted_for == version => endings,
            _ => {
                let endings = LineEndings::count_chunks(self.editor.buffer().chunks());
                self.endings.set(Some((version, endings)));
                endings
            }
        };
        // The `\n` in the buffer of a CR document are CR in the file.
        match self.editor.settings().eol {
            Eol::Cr => LineEndings { lf: 0, crlf: counted.crlf, cr: counted.cr.saturating_add(counted.lf) },
            _ => counted,
        }
    }

    /// Write the file in another encoding from now on (with or without a byte-order mark; only UTF-8 and UTF-16 have one). The XML
    /// declaration is brought in line as an edit of the text: a different `encoding` is replaced by the new name, a declaration that
    /// lacks one gets it (and a document with no declaration gets one) when the new encoding cannot be told from the file's bytes.
    /// Undoing that edit leaves the declaration as it was, not the encoding. Returns whether anything changed.
    pub fn set_encoding(&mut self, encoding: Encoding, bom: bool) -> bool {
        let bom = bom && (encoding.is_utf8() || encoding.is_utf16());
        if self.encoding.encoding == encoding && self.encoding.bom == bom {
            return false;
        }
        self.encoding.encoding = encoding;
        self.encoding.bom = bom;
        self.sync_declaration();
        true
    }

    /// What the XML declaration says the encoding is, when that is not the encoding the document is read and written in (a file
    /// that declares ISO-8859-1 and has bytes of windows-1252, say).
    pub fn declaration_mismatch(&self) -> Option<String> {
        if self.language() != Language::Xml {
            return None;
        }
        let buffer = self.editor.buffer();
        let mut end = buffer.len().min(DECLARATION_HEAD);
        while end < buffer.len() && !buffer.is_boundary(end) {
            end += 1;
        }
        let head = buffer.slice(0..end).ok()?;
        let label = head.get(declared_encoding_span(&head)?)?.to_owned();
        let now = Detected { encoding: self.encoding.encoding, bom: self.encoding.bom, declared: Some(label.clone()) };
        (!now.declaration_matches()).then_some(label)
    }

    /// Make the XML declaration say what the encoding is (see [`Self::set_encoding`]).
    fn sync_declaration(&mut self) {
        self.sync_declaration_for(self.language());
    }

    fn sync_declaration_for(&mut self, language: Language) {
        // Only XML has a declaration; a JSON file's encoding is whatever its bytes are.
        if language != Language::Xml {
            return;
        }
        let buffer = self.editor.buffer();
        let mut end = buffer.len().min(DECLARATION_HEAD);
        while end < buffer.len() && !buffer.is_boundary(end) {
            end += 1;
        }
        let Ok(head) = buffer.slice(0..end) else { return };
        let encoding = self.encoding.encoding;
        // A plain `UTF-16` names either byte order.
        let label = if encoding.is_utf16() { "UTF-16" } else { encoding.name() };
        // The bytes alone tell UTF-8, and UTF-16 with a byte-order mark; anything else needs the declaration.
        let must_declare = !(encoding.is_utf8() || (encoding.is_utf16() && self.encoding.bom));
        let edit = if let Some(span) = declared_encoding_span(&head) {
            let now = Detected { encoding, bom: self.encoding.bom, declared: head.get(span.clone()).map(str::to_owned) };
            (!now.declaration_matches()).then(|| Edit::replace(span, label.to_owned()))
        } else if has_declaration(&head) {
            version_end(&head).filter(|_| must_declare).map(|at| Edit::insert(at, format!(" encoding=\"{label}\"")))
        } else if must_declare {
            Some(Edit::insert(0, format!("<?xml version=\"1.0\" encoding=\"{label}\"?>{}", self.editor.settings().eol.in_buffer().as_str())))
        } else {
            None
        };
        if let Some(edit) = edit {
            self.editor.apply_edits(&[edit]);
        }
        let buffer = self.editor.buffer();
        let mut end = buffer.len().min(DECLARATION_HEAD);
        while end < buffer.len() && !buffer.is_boundary(end) {
            end += 1;
        }
        if let Ok(head) = buffer.slice(0..end) {
            self.encoding.declared = declared_encoding_span(&head).and_then(|span| head.get(span).map(str::to_owned));
        }
    }

    /// How the document is pretty-printed: with the indentation its new lines use and the line ending its text has most of now (the
    /// one it was opened with, when the text has no line break). Use it with [`xmlcraft_format::pretty_print_settled`], which writes the
    /// ending most of the result's breaks will have.
    pub fn format_options(&self) -> FormatOptions {
        let settings = self.editor.settings();
        let indent = if settings.use_tabs { Indent::Tab } else { Indent::Spaces(settings.indent_size) };
        let endings = self.line_endings();
        let eol = if endings.total() == 0 { settings.eol } else { endings.dominant() }.in_buffer();
        FormatOptions { indent, eol, blank_lines: BlankLines::Keep, ..FormatOptions::default() }
    }

    /// Pretty-print the text in the way of its language: only the white space between nodes (XML) or tokens (JSON) changes (see
    /// `xmlcraft-format`), as one undoable edit. Returns whether anything changed. A document with a syntax error is refused and left as it
    /// is; so is a form this language is not given (JSON Lines are not indented).
    pub fn pretty_print(&mut self) -> Result<bool, FormatError> {
        let edits = self.language().format(&self.editor.text(), &self.format_options(), false)?;
        Ok(self.editor.apply_edits(&edits) && !edits.is_empty())
    }

    /// Remove the white space between nodes (XML) or tokens (JSON) that means nothing, as one undoable edit. Returns whether anything
    /// changed. A document with a syntax error is refused.
    pub fn minify(&mut self) -> Result<bool, FormatError> {
        let edits = self.language().format(&self.editor.text(), &self.format_options(), true)?;
        Ok(self.editor.apply_edits(&edits) && !edits.is_empty())
    }

    /// Sort the keys of the object or mapping at the primary caret (Document ▸ Sort Keys; every one under it too when `recursive`, and
    /// with the caret in none, those at the top), moving whole members and changing no other byte, as one undoable edit. Returns whether
    /// anything changed: a sorted object is left as it is. A text with a syntax error, and a YAML text that would mean something else
    /// sorted, are refused (see `xmlcraft_format::sort`).
    pub fn sort_keys(&mut self, recursive: bool, order: xmlcraft_format::sort::KeyOrder) -> Result<bool, FormatError> {
        let caret = self.editor.primary().head();
        let edits = self.language().sort_keys(&self.editor.text(), Some(caret), recursive, order)?;
        Ok(!edits.is_empty() && self.editor.apply_edits(&edits))
    }

    /// The characters the file's encoding cannot hold (the first ones, if there are very many), with where they are in the text.
    pub fn unmappable_characters(&self) -> Vec<EncodeError> {
        unmappable_characters(self.editor.buffer().chunks(), self.encoding.encoding, MAX_UNMAPPABLE)
    }

    /// Write every character the encoding cannot hold as a character reference (`&#x65E5;`), as one undoable edit of the text, so that
    /// the text is what the file will hold. A reference is only right in character data and attribute values: in a comment, a CDATA
    /// section, a processing instruction or a name it would be literal or invalid, so then nothing changes and the first character that
    /// cannot take one is the error (the user can choose another encoding instead). Returns how many were replaced.
    pub fn apply_character_references(&mut self) -> Result<usize, SaveError> {
        let found = self.unmappable_characters();
        let Some(first) = found.first() else { return Ok(0) };
        if found.len() >= MAX_UNMAPPABLE {
            return Err(SaveError::Unmappable(*first)); // too many to be a few stray characters: another encoding is the answer
        }
        let text = self.editor.text();
        if let Language::Json(flavor) = self.language() {
            return self.apply_json_escapes(&text, &found, flavor.dialect());
        }
        // (YAML has escapes only inside double quotes, and where the quotes are is for the user to choose: another encoding is the answer.)
        if self.language() == Language::Yaml {
            return Err(SaveError::Unmappable(*first));
        }
        let mut tokens = Lexer::new(&text);
        let mut current = tokens.next();
        let mut edits = Vec::with_capacity(found.len());
        for e in &found {
            while current.as_ref().is_some_and(|t| t.end <= e.offset) {
                current = tokens.next();
            }
            let allowed = current.as_ref().is_some_and(|t| t.start <= e.offset && matches!(t.kind, TokenKind::Text | TokenKind::AttrText));
            if !allowed {
                return Err(SaveError::Unmappable(*e));
            }
            edits.push(Edit::replace(e.offset..e.offset + e.ch.len_utf8(), format!("&#x{:X};", u32::from(e.ch))));
        }
        if self.editor.apply_edits(&edits) { Ok(edits.len()) } else { Err(SaveError::Unmappable(*first)) }
    }

    /// [`Self::apply_character_references`] for JSON: a character in a string is written as a `\\uXXXX` escape (two for a character
    /// outside the Basic Multilingual Plane); anywhere else (a comment, say) it cannot be, and is the error.
    fn apply_json_escapes(&mut self, text: &str, found: &[EncodeError], dialect: xmlcraft_json_syntax::Dialect) -> Result<usize, SaveError> {
        let Some(first) = found.first() else { return Ok(0) };
        let offsets: Vec<usize> = found.iter().map(|e| e.offset).collect();
        let inside = xmlcraft_json_syntax::inside_strings(text, dialect, &offsets);
        let mut edits = Vec::with_capacity(found.len());
        for (e, in_string) in found.iter().zip(inside) {
            if !in_string {
                return Err(SaveError::Unmappable(*e));
            }
            let mut units = [0u16; 2];
            let escaped: String = e.ch.encode_utf16(&mut units).iter().map(|u| format!("\\u{u:04X}")).collect();
            edits.push(Edit::replace(e.offset..e.offset + e.ch.len_utf8(), escaped));
        }
        if self.editor.apply_edits(&edits) { Ok(edits.len()) } else { Err(SaveError::Unmappable(*first)) }
    }

    /// Get ready to be written under `path`, which may be a name of another language (Save As): a JSON document that becomes XML in an
    /// encoding the bytes do not tell gets the XML declaration that says so. Call it before [`Self::to_bytes`].
    ///
    /// Nothing is lost if the save then fails: pass the result to [`Self::undo_save_as`] and the edit is taken back.
    pub fn prepare_save_as(&mut self, path: &Path) -> SaveAsPrep {
        let target = path.file_name().map_or(Language::Xml, |n| Language::of_name(&n.to_string_lossy()));
        let before = self.editor.version();
        if target == Language::Xml && self.language() != Language::Xml {
            self.sync_declaration_for(Language::Xml);
        }
        SaveAsPrep { edited: (self.editor.version() != before).then(|| self.editor.version()) }
    }

    /// The save that [`Self::prepare_save_as`] was for did not happen: take back what it wrote, if nothing has been edited since.
    pub fn undo_save_as(&mut self, prep: SaveAsPrep) {
        if prep.edited == Some(self.editor.version()) {
            self.editor.undo();
        }
    }

    /// The bytes of the file: the text in the document's encoding. A character the encoding cannot hold is an error (see
    /// [`Self::apply_character_references`] and [`Self::set_encoding`]); nothing is ever replaced silently.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SaveError> {
        if is_avro_name(&self.name) {
            return self.avro_bytes();
        }
        self.to_bytes_as(self.language())
    }

    /// The bytes of the file when it is written under the name `path` (Save As may change the language: a BSON file saved as `.json` is
    /// written as the text it is shown as, and a text saved as `.bson` as the documents it stands for). `now` (seconds since the Unix
    /// epoch) dates the change of a PDF.
    ///
    /// A PDF document saved as a PDF is the original file followed by an incremental update that replaces the embedded XML (the same
    /// bytes when the XML was not edited); saved under another name it is the XML text.
    pub fn to_bytes_for(&self, path: &Path, now: i64) -> Result<Vec<u8>, SaveError> {
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let target_is_pdf = file.as_deref().is_some_and(is_pdf_name);
        match (&self.pdf, target_is_pdf) {
            (Some(source), true) => self.pdf_bytes(source, now),
            (None, true) => Err(SaveError::Invalid(
                "this document is not a PDF, and XmlCraft does not make one: save it as .xml, or open the PDF it belongs to".to_owned(),
            )),
            _ if file.as_deref().is_some_and(is_avro_name) => self.avro_bytes(),
            _ => self.to_bytes_as(file.map_or_else(|| self.language(), |n| Language::of_name(&n))),
        }
    }

    /// The bytes of a PDF document: the original with the embedded XML replaced by the text, appended as an incremental update.
    fn pdf_bytes(&self, source: &PdfSource, now: i64) -> Result<Vec<u8>, SaveError> {
        let text = self.to_bytes_as(Language::Xml)?;
        if text == source.xml {
            return Ok(source.file.as_ref().clone());
        }
        if let Some(why) = &source.not_editable {
            return Err(SaveError::Invalid(format!("this PDF is not changed: {why}. Save the XML as a file of its own instead")));
        }
        let pdf =
            xmlcraft_pdf::Pdf::open(source.file.as_ref().clone()).map_err(|e| SaveError::Invalid(format!("the PDF cannot be read again ({e})")))?;
        let files = pdf.embedded_files();
        let file = files
            .iter()
            .find(|f| f.name == source.name && is_xml_file(f))
            .ok_or_else(|| SaveError::Invalid(format!("the embedded file {} is not in the PDF any more", source.name)))?;
        pdf.replace_embedded(file, &text, &xmlcraft_pdf::pdf_date(now)).map_err(|e| SaveError::Invalid(format!("the PDF is not changed ({e})")))
    }

    fn to_bytes_as(&self, target: Language) -> Result<Vec<u8>, SaveError> {
        if target == Language::Bson {
            return self.bson_bytes();
        }
        // The buffer of a CR document holds `\n` (see [`Eol::in_buffer`]); the file gets its CR breaks.
        let written = if self.editor.settings().eol == Eol::Cr {
            let text = convert(&self.editor.text(), Eol::Cr);
            encode_chunks([text.as_str()], self.encoding.encoding, self.encoding.bom, Unmappable::Refuse)
        } else {
            encode_chunks(self.editor.buffer().chunks(), self.encoding.encoding, self.encoding.bom, Unmappable::Refuse)
        };
        written.map_err(SaveError::Unmappable)
    }

    /// The bytes of a BSON file: the documents the text stands for. A document that is the same (as shown) as one that was read is
    /// written as the exact bytes it was read from, wherever it now stands, so nothing changes in what nobody edited; the others are
    /// encoded.
    fn bson_bytes(&self) -> Result<Vec<u8>, SaveError> {
        let text = self.editor.text();
        let documents = xmlcraft_bson::from_text(&text).map_err(|errors| {
            let first = errors
                .first()
                .map(|e| format!("line {}: {}", self.editor.buffer().line_of(e.offset.min(self.editor.buffer().len())) + 1, e.message))
                .unwrap_or_default();
            SaveError::Invalid(format!("the text is not valid Extended JSON ({first})"))
        })?;
        let shown = |d: &xmlcraft_bson::Document| xmlcraft_bson::to_text(std::slice::from_ref(d), true).ok().map(|(t, _)| t);
        // The documents that were read, by their text (what the text cannot say, such as the payload of a NaN, is then not lost); the
        // same text twice is used up in order.
        let mut originals: std::collections::HashMap<String, std::collections::VecDeque<&[u8]>> = std::collections::HashMap::new();
        for (old, bytes) in self.bson.iter().flatten() {
            if let Some(t) = shown(old) {
                originals.entry(t).or_default().push_back(bytes);
            }
        }
        let mut out = Vec::new();
        for document in &documents {
            if let Some(original) = shown(document).and_then(|t| originals.get_mut(&t)).and_then(|queue| queue.pop_front()) {
                out.extend_from_slice(original);
            } else {
                out.extend_from_slice(&xmlcraft_bson::write_all(std::slice::from_ref(document)).map_err(|e| SaveError::Invalid(e.message))?);
            }
        }
        Ok(out)
    }

    /// Whether saving over the file the document came from is allowed.
    pub fn can_overwrite_source(&self) -> bool {
        !self.lossy
    }

    /// The document was written to `path` (the same or a new one): it is clean, has that name, and no longer has bytes that were lost
    /// (the text now is what the file holds).
    pub fn mark_saved(&mut self, path: PathBuf, stamp: Option<FileStamp>) {
        self.mark_saved_bytes(path, stamp, None);
    }

    /// The file has another name or place (it was renamed or moved): the text, what of it is not saved and the undo history stay.
    pub fn relocate(&mut self, path: PathBuf) {
        self.name = path.file_name().map_or_else(|| self.name.clone(), |n| n.to_string_lossy().into_owned());
        self.path = Some(path);
        self.editor.set_syntax(syntax_of(self.language()));
    }

    /// Whether the file is not the text as it lies on disk, so that what is written follows from its name (BSON, Avro, a PDF invoice):
    /// such a file keeps its extension while it is open.
    pub fn is_binary_backed(&self) -> bool {
        self.bson.is_some() || self.avro.is_some() || self.pdf.is_some()
    }

    /// [`Self::mark_saved`], told the bytes that were written: a PDF document is then made of them (its next save is an update of this
    /// file, and XML that is back to what they hold is no change). A PDF document saved under another name is the XML text from then on.
    pub fn mark_saved_bytes(&mut self, path: PathBuf, stamp: Option<FileStamp>, written: Option<&[u8]>) {
        let is_pdf = path.file_name().is_some_and(|n| is_pdf_name(&n.to_string_lossy()));
        if let Some(source) = self.pdf.take() {
            self.pdf = match (is_pdf, written) {
                (true, Some(bytes)) => {
                    let xml = self.to_bytes_as(Language::Xml).unwrap_or_default();
                    Some(PdfSource {
                        file: Arc::new(bytes.to_vec()),
                        name: source.name,
                        xml,
                        not_editable: source.not_editable,
                        relationship: source.relationship,
                    })
                }
                (true, None) => Some(source),
                (false, _) => None,
            };
        }
        self.name = path.file_name().map_or_else(|| self.name.clone(), |n| n.to_string_lossy().into_owned());
        self.path = Some(path);
        self.editor.set_syntax(syntax_of(self.language()));
        self.stamp = stamp;
        self.saved_state = self.editor.state_id();
        self.saved_encoding = (self.encoding.encoding, self.encoding.bom);
        self.lossy = false;
        self.editor.break_undo_group();
        // What was written is what a BSON file is now made of (worked out while the old documents are still there, so that those that
        // nobody edited keep the exact bytes they had).
        if self.language() == Language::Bson {
            self.bson = self.bson_bytes().ok().and_then(|bytes| {
                xmlcraft_bson::read_with_ranges(&bytes)
                    .ok()
                    .map(|read| read.into_iter().map(|(d, r)| (d, bytes.get(r).unwrap_or_default().to_vec())).collect())
            });
        } else {
            self.bson = None;
        }
        // And an Avro file of the blocks that were written, known by the text they were written from.
        self.avro = if is_avro_name(&self.name) {
            let bytes = written.map(<[u8]>::to_vec).or_else(|| self.avro_bytes().ok());
            bytes.and_then(|bytes| xmlcraft_avro::read(&bytes).ok()).map(|c| c.with_text(self.editor.text()))
        } else {
            None
        };
    }

    /// Replace the text with the contents of the file as they are now on disk (revert, or accepting a change made elsewhere). The undo
    /// history is dropped.
    pub fn reload(&mut self, bytes: &[u8], stamp: Option<FileStamp>) -> Result<(), OpenError> {
        let mut fresh = Self::from_bytes(self.id, self.path.clone(), bytes, stamp)?;
        // What the person chose for typing stays; what the file says is read from it again.
        let chosen = self.editor.settings();
        let mut settings = fresh.editor.settings().clone();
        (settings.tab_width, settings.auto_pair, settings.auto_close) = (chosen.tab_width, chosen.auto_pair, chosen.auto_close);
        fresh.editor.set_settings(settings);
        let before = self.editor.version();
        // The bookmarked lines stay marked, where the new text has them.
        let marked = self.editor.bookmarked_lines();
        *self = fresh;
        // Versions only go up, so nothing that was worked out about the old text can pass for the new one's.
        self.editor.raise_version_above(before);
        for line in marked {
            // (A line past the end of the new text gets none; there cannot be more than there were.)
            let _ = self.editor.add_bookmark(line);
        }
        Ok(())
    }
}

/// Whether the text starts with an XML declaration (`<?xml` and white space).
fn has_declaration(head: &str) -> bool {
    head.strip_prefix("<?xml").and_then(|rest| rest.chars().next()).is_some_and(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

/// Where the `version` value of the XML declaration ends (just after its closing quote), if the declaration starts with one.
fn version_end(head: &str) -> Option<usize> {
    let rest = head.strip_prefix("<?xml")?;
    let after_space = rest.trim_start_matches([' ', '\t', '\r', '\n']);
    let after_name = after_space.strip_prefix("version")?.trim_start_matches([' ', '\t', '\r', '\n']);
    let after_eq = after_name.strip_prefix('=')?.trim_start_matches([' ', '\t', '\r', '\n']);
    let quote = after_eq.chars().next().filter(|q| matches!(q, '"' | '\''))?;
    let value = after_eq.get(1..)?;
    let close = value.find(quote)?;
    // The offset of the closing quote's end: everything consumed so far plus the value and the quote.
    Some(head.len() - value.len() + close + 1)
}

/// An editor holding the text of a file. One whose breaks are all CR is held with `\n` and written back with CR ([`Eol::in_buffer`]).
fn editor_for(text: &str, language: Language) -> Editor {
    let held = cr_to_buffer(text);
    let text = held.as_deref().unwrap_or(text);
    let settings = settings_for(text, language);
    let mut editor = Editor::with_settings("", settings);
    editor.load(text);
    if held.is_some() {
        let mut settings = editor.settings().clone();
        settings.eol = Eol::Cr;
        editor.set_settings(settings);
    }
    editor
}

/// Editor settings for a text: its dominant line ending and its indentation.
fn settings_for(text: &str, language: Language) -> Settings {
    let endings = LineEndings::count(text);
    let (use_tabs, step) = detect_indent(text, language).unwrap_or((false, None));
    Settings { eol: endings.for_new_lines().unwrap_or_default(), use_tabs, indent_size: step.unwrap_or(2), ..Settings::default() }
}

/// How much of a text is looked at for its indentation, when preferences are taken.
const INDENT_SAMPLE: usize = 64 * 1024;

/// Tabs or spaces, and how many spaces, judged from the first thousand lines: the most common step by which indentation deepens,
/// the smaller of two as common. Lines that only continue something say nothing about it and are left out: in XML and HTML the
/// lines that do not start with `<` (an attribute lined up under its tag, the text of a comment), in YAML the lines of a block scalar.
fn detect_indent(text: &str, language: Language) -> Option<(bool, Option<usize>)> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9];
    let mut previous = 0usize;
    // The indentation of the line that opened a block scalar, which lasts as long as lines are indented more.
    let mut block: Option<usize> = None;
    for line in text.lines().take(1000) {
        if line.trim().is_empty() {
            continue;
        }
        let body = line.trim_start_matches([' ', '\t']);
        let leading = line.len() - body.len();
        if block.is_some_and(|opened| leading > opened) {
            continue;
        }
        block = (language == Language::Yaml && opens_block_scalar(body)).then_some(leading);
        if matches!(language, Language::Xml | Language::Html) && !body.starts_with('<') {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
        } else if leading > 0 {
            spaces += 1;
            if leading > previous
                && let Some(count) = steps.get_mut(leading - previous)
            {
                *count += 1;
            }
        }
        previous = if line.starts_with('\t') { 0 } else { leading };
    }
    let best = steps
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, count)| **count > 0)
        .max_by_key(|(size, count)| (**count, std::cmp::Reverse(*size)))
        .map(|(size, _)| size);
    // (No line is indented: the text says nothing, and the person's preference decides.)
    (tabs + spaces > 0).then_some((tabs > spaces, best))
}

/// Whether a line of YAML ends with the indicator of a block scalar (`|`, `>`, with chomping and indentation).
fn opens_block_scalar(line: &str) -> bool {
    let code = line.split(" #").next().unwrap_or(line).trim_end();
    let last = code.rsplit(' ').next().unwrap_or(code);
    let mut chars = last.chars();
    matches!(chars.next(), Some('|' | '>')) && chars.all(|c| c.is_ascii_digit() || c == '+' || c == '-')
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_entity_file_that_holds_elements_is_xml_and_one_of_declarations_is_a_dtd() {
        let language =
            |name: &str, text: &str| Document::from_bytes(1, Some(std::path::PathBuf::from(name)), text.as_bytes(), None).expect("opens").language();
        assert_eq!(language("a.ent", "<?xml encoding='UTF-8'?>\n<!-- one -->\n<chapter/>"), Language::Xml);
        assert_eq!(language("a.ENT", "<p>text</p>"), Language::Xml);
        for declarations in ["<!-- Latin 1 -->\n<!ENTITY nbsp \"&#160;\">", "", "text", "<!-- unclosed <x>", "%more;"] {
            assert_eq!(language("a.ent", declarations), Language::Dtd, "{declarations}");
        }
        assert_eq!(language("a.dtd", "<chapter/>"), Language::Dtd);
    }

    use super::*;
    use proptest::prelude::*;

    fn open(bytes: &[u8]) -> Document {
        Document::from_bytes(1, Some(PathBuf::from("/tmp/a.xml")), bytes, None).expect("opens")
    }

    #[test]
    fn an_unedited_file_is_written_back_identically() {
        for bytes in [
            &b"<a/>"[..],
            b"<a>\r\n  <b/>\r\n</a>\r\n",
            b"\xEF\xBB\xBF<a>h\xC3\xA9</a>",
            b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>h\xE9llo</a>",
            b"\xFF\xFE<\0a\0/\0>\0",
            b"<a>\r<b/>\n\r\n</a>",
            b"",
        ] {
            let d = open(bytes);
            assert!(!d.is_lossy() && !d.is_dirty());
            assert_eq!(d.to_bytes().expect("encodes"), bytes, "{bytes:?}");
        }
    }

    proptest! {
        /// For any bytes at all: the document is flagged lossy, or saving gives back exactly the bytes that were read.
        #[test]
        fn open_then_save_is_the_identity_or_flagged(bytes in proptest::collection::vec(any::<u8>(), 0..300), prefix in 0usize..4) {
            let prefixes: [&[u8]; 4] = [b"", b"\xEF\xBB\xBF", b"<?xml version=\"1.0\" encoding=\"windows-1252\"?>", b"\xFF\xFE"];
            let mut input = prefixes[prefix].to_vec();
            input.extend_from_slice(&bytes);
            let d = open(&input);
            if !d.is_lossy() {
                prop_assert_eq!(d.to_bytes().expect("encodes"), input);
            } else {
                prop_assert!(!d.can_overwrite_source());
            }
        }
    }

    #[test]
    fn editing_makes_it_dirty_and_saving_makes_it_clean() {
        let mut d = open(b"<a/>");
        assert!(!d.is_dirty());
        d.editor_mut().type_text("x");
        assert!(d.is_dirty());
        assert_eq!(d.to_bytes().expect("encodes"), b"x<a/>");
        d.mark_saved(PathBuf::from("/tmp/b.xml"), None);
        assert!(!d.is_dirty());
        assert_eq!((d.name(), d.path()), ("b.xml", Some(Path::new("/tmp/b.xml"))));
        d.editor_mut().undo();
        assert!(d.is_dirty(), "undoing past the saved state is a change");
    }

    #[test]
    fn a_file_with_cr_endings_has_lines_and_is_written_back_byte_for_byte() {
        let bytes = b"<?xml version=\"1.0\"?>\r<a>\r  <b/>\r</a>\r";
        let mut d = open(bytes);
        assert_eq!(d.editor().buffer().line_count(), 5, "the last one empty");
        assert_eq!(d.editor().settings().eol, Eol::Cr);
        assert_eq!(d.line_endings(), LineEndings { lf: 0, crlf: 0, cr: 4 });
        assert!(!d.is_dirty());
        assert_eq!(d.to_bytes().expect("encodes"), bytes, "saving without edits writes the same bytes");
        // A new line is a CR in the file too.
        let at = d.editor().text().find("<b/>").expect("there");
        d.editor_mut().set_selection(at + 4, at + 4);
        d.editor_mut().insert_newline();
        d.editor_mut().paste("<c/>\r\n<d/>");
        let written = d.to_bytes().expect("encodes");
        assert!(!written.contains(&b'\n'), "{}", String::from_utf8_lossy(&written));
        assert_eq!(written, b"<?xml version=\"1.0\"?>\r<a>\r  <b/>\r  <c/>\r<d/>\r</a>\r");
        // To LF and back: nothing but the endings.
        d.editor_mut().convert_line_endings(Eol::Lf);
        assert!(!d.to_bytes().expect("encodes").contains(&b'\r'));
        assert!(d.editor_mut().undo());
        assert_eq!(d.to_bytes().expect("encodes"), written);
    }

    #[test]
    fn a_file_that_mixes_cr_with_other_breaks_keeps_every_byte() {
        for bytes in [&b"a\r\rb\n"[..], b"<a>\r<b/>\r<c/>\r\n</a>", b"\r\0\n\r"] {
            let mut d = open(bytes);
            assert_ne!(d.editor().settings().eol, Eol::Cr, "{bytes:?}");
            assert_eq!(d.to_bytes().expect("encodes"), bytes);
            d.editor_mut().insert_newline();
            assert!(d.to_bytes().expect("encodes").ends_with(bytes), "the rest is as it was: {bytes:?}");
        }
    }

    #[test]
    fn what_is_kept_of_unsaved_work_brings_back_the_line_endings() {
        for (on_disk, convert_to) in [
            (&b"<a>\r<b/>\r</a>"[..], None),
            (b"<a>\r<b/>\r</a>", Some(Eol::Lf)),
            (b"<a>\n<b/>\n</a>", Some(Eol::Cr)),
            (b"<a>\r\n<b/>\r\n</a>", Some(Eol::Cr)),
            (b"<a>\r\n<b/>\n</a>", None),
        ] {
            let mut worked = open(on_disk);
            if let Some(eol) = convert_to {
                worked.editor_mut().convert_line_endings(eol);
            }
            worked.editor_mut().paste("<!--x-->");
            let kept = worked.text_as_written();
            let expected = worked.to_bytes().expect("encodes");
            assert_eq!(kept.as_bytes(), expected, "{on_disk:?}");
            // The file opened again, with what was kept put back on top.
            let mut again = open(on_disk);
            assert!(again.restore_written(&kept), "{on_disk:?}");
            assert_eq!(again.to_bytes().expect("encodes"), expected, "{on_disk:?}");
            assert!(again.editor_mut().undo());
            assert_eq!(again.to_bytes().expect("encodes"), on_disk, "one undo step is the file again");
            assert!(again.editor_mut().redo());
            assert_eq!(again.to_bytes().expect("encodes"), expected);
            // A document that has no file gets the same text.
            let mut fresh = Document::untitled(1, 1);
            fresh.load_written(&kept);
            assert_eq!(fresh.to_bytes().expect("encodes"), expected, "{on_disk:?}");
        }
    }

    #[test]
    fn converting_to_cr_makes_the_document_dirty_and_saving_writes_cr() {
        let mut d = open(b"<a>\n<b/>\n</a>\n");
        d.mark_saved(PathBuf::from("/tmp/a.xml"), None);
        assert_eq!(d.editor_mut().convert_line_endings(Eol::Cr), 3);
        assert!(d.is_dirty());
        assert_eq!(d.to_bytes().expect("encodes"), b"<a>\r<b/>\r</a>\r");
        assert!(d.pretty_print().is_ok());
        assert!(!d.to_bytes().expect("encodes").contains(&b'\n'), "what the formatter writes is CR too");
        while d.editor().settings().eol == Eol::Cr {
            assert!(d.editor_mut().undo());
        }
        assert!(!d.is_dirty());
    }

    #[test]
    fn lossy_files_cannot_be_saved_over_but_can_be_saved_elsewhere() {
        let mut d = open(b"<a>\xFF</a>");
        assert!(d.is_lossy() && !d.can_overwrite_source());
        d.mark_saved(PathBuf::from("/tmp/elsewhere.xml"), None);
        assert!(!d.is_lossy() && d.can_overwrite_source(), "the new file holds the text as it is");
    }

    #[test]
    fn a_character_the_encoding_cannot_hold_is_reported_and_becomes_a_reference_in_the_text() {
        let mut d = open(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><a b=\"x\">t</a>");
        let at = d.editor().buffer().len() - 4;
        d.editor_mut().place_caret(at, false);
        d.editor_mut().type_text("日");
        assert!(matches!(d.to_bytes(), Err(SaveError::Unmappable(e)) if e.ch == '日'));
        d.mark_saved(PathBuf::from("/tmp/a.xml"), None);
        let in_value = d.editor().text().find("x\"").unwrap_or(0);
        d.editor_mut().place_caret(in_value, false);
        d.editor_mut().type_text("€日");
        // The euro sign is in windows-1252; only the other character needs a reference, in the text and in the attribute value.
        assert_eq!(d.unmappable_characters().len(), 2);
        assert_eq!(d.apply_character_references(), Ok(2));
        assert!(d.editor().text().contains("b=\"€&#x65E5;x\"") && d.editor().text().contains("&#x65E5;</a>"), "{}", d.editor().text());
        // The text is what the file will hold: saving gives exactly it, and the document is dirty because the text changed.
        assert!(d.is_dirty());
        let bytes = d.to_bytes().expect("now it encodes");
        assert!(bytes.windows(8).any(|w| w == b"&#x65E5;") && bytes.contains(&0x80));
        // One undo step takes the references out again.
        d.editor_mut().undo();
        assert_eq!(d.unmappable_characters().len(), 2);
        assert_eq!(d.apply_character_references(), Ok(2));
        assert_eq!(d.apply_character_references(), Ok(0), "nothing left to replace");
    }

    #[test]
    fn a_character_reference_is_not_written_where_it_would_be_literal() {
        for (src, bad) in [
            ("<a><!-- 日 --></a>", "in a comment"),
            ("<a><![CDATA[日]]></a>", "in a CDATA section"),
            ("<a><?pi 日?></a>", "in a processing instruction"),
            ("<日/>", "in a name"),
        ] {
            let mut d = open(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><a/>");
            // Character data next to the construct could take a reference, but it is all or nothing.
            let with_text = format!("<?xml version=\"1.0\" encoding=\"windows-1252\"?>{}", src.replacen("<a>", "<a>日", 1));
            d.editor_mut().load(&with_text);
            let result = d.apply_character_references();
            assert!(matches!(result, Err(SaveError::Unmappable(e)) if e.ch == '日'), "{bad}: {result:?}");
            assert_eq!(d.editor().text(), with_text, "{bad}: nothing changed");
        }
    }

    #[test]
    fn changing_the_encoding_counts_as_a_change_until_it_is_the_same_again() {
        let mut d = open(b"<a>\xC3\xA9</a>");
        assert!(d.set_encoding(Encoding::UTF_16LE, true));
        assert!(d.is_dirty());
        assert_eq!(d.to_bytes().expect("encodes")[..2], [0xFF, 0xFE]);
        // Back to what the file has: clean again, with nothing saved in between.
        assert!(d.set_encoding(Encoding::UTF_8, false));
        assert!(!d.is_dirty(), "UTF-8 without a mark is what was read");
        assert!(d.set_encoding(Encoding::UTF_16LE, true));
        d.mark_saved(PathBuf::from("/tmp/a.xml"), None);
        assert!(!d.is_dirty());
        assert!(!d.set_encoding(Encoding::UTF_16LE, true), "the same encoding is no change");
        assert!(d.set_encoding(Encoding::WINDOWS_1252, true));
        assert!(!d.encoding().bom, "only UTF-8 and UTF-16 have a byte-order mark");
        assert!(!d.set_encoding(Encoding::WINDOWS_1252, true), "asking for a mark it cannot have is no change either");
        assert!(d.is_dirty());
    }

    #[test]
    fn a_mark_that_the_encoding_cannot_have_does_not_dirty_a_document() {
        let mut d = open(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><a/>");
        assert!(!d.set_encoding(Encoding::WINDOWS_1252, true));
        assert!(!d.is_dirty());
    }

    #[test]
    fn the_xml_declaration_follows_the_encoding() {
        // A declaration that names the old encoding is edited, keeping its quotes.
        let mut d = open(b"<?xml version=\"1.0\" encoding='ISO-8859-1' standalone=\"yes\"?>\n<a>\xE9</a>");
        assert!(d.set_encoding(Encoding::UTF_8, false));
        assert_eq!(d.editor().text(), "<?xml version=\"1.0\" encoding='UTF-8' standalone=\"yes\"?>\n<a>é</a>");
        assert_eq!(d.encoding().declared.as_deref(), Some("UTF-8"));
        assert!(d.encoding().declaration_matches());
        // A declaration that already names it (in any case) is left alone.
        let mut d = open(b"<?xml version=\"1.0\" encoding=\"utf-8\"?><a/>");
        assert!(d.set_encoding(Encoding::UTF_8, true));
        assert_eq!(d.editor().text(), "<?xml version=\"1.0\" encoding=\"utf-8\"?><a/>");
        // Plain `UTF-16` names both byte orders.
        let mut d = open(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><a/>");
        d.set_encoding(Encoding::UTF_16BE, true);
        assert!(d.editor().text().starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>"));
        // No `encoding` in the declaration, or no declaration: UTF-8 and UTF-16 with a mark need none; the others do.
        let mut d = open(b"<?xml version=\"1.0\"?>\r\n<a/>");
        d.set_encoding(Encoding::UTF_16LE, true);
        assert_eq!(d.editor().text(), "<?xml version=\"1.0\"?>\r\n<a/>");
        d.set_encoding(Encoding::WINDOWS_1252, false);
        assert_eq!(d.editor().text(), "<?xml version=\"1.0\" encoding=\"windows-1252\"?>\r\n<a/>");
        let mut d = open(b"<a/>");
        d.set_encoding(Encoding::UTF_16LE, true);
        assert_eq!(d.editor().text(), "<a/>");
        d.set_encoding(Encoding::UTF_16LE, false);
        assert_eq!(d.editor().text(), "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<a/>", "UTF-16 without a mark must say so");
        // And it round-trips: the file written in the new encoding is read back as that encoding.
        let bytes = d.to_bytes().expect("encodes");
        assert_eq!(sniff(&bytes).encoding, Encoding::UTF_16LE);
    }

    #[test]
    fn undoing_back_to_the_saved_text_is_clean() {
        let mut d = open(b"<a/>");
        d.editor_mut().type_text("x");
        d.editor_mut().undo();
        assert!(!d.is_dirty(), "undone before any save");
        d.editor_mut().redo();
        assert!(d.is_dirty());
        d.mark_saved(PathBuf::from("/tmp/a.xml"), None);
        assert!(!d.is_dirty());
        d.editor_mut().type_text("y");
        d.editor_mut().break_undo_group();
        d.editor_mut().type_text("z");
        assert!(d.is_dirty());
        d.editor_mut().undo();
        assert!(d.is_dirty(), "one step back is still not the saved text");
        d.editor_mut().undo();
        assert!(!d.is_dirty(), "two steps back is");
        d.editor_mut().undo();
        assert!(d.is_dirty(), "before the saved text is a change");
        d.editor_mut().redo();
        assert!(!d.is_dirty());
        // A different edit after undoing is not the saved text.
        d.editor_mut().type_text("q");
        d.editor_mut().undo();
        assert!(!d.is_dirty());
        d.editor_mut().type_text("q");
        assert!(d.is_dirty());
    }

    #[test]
    fn new_lines_use_the_files_line_ending_and_its_indentation() {
        let mut d = open(b"<a>\r\n    <b>\r\n        <c/>\r\n    </b>\r\n</a>\r\n");
        assert_eq!(d.editor().settings().eol, xmlcraft_text::eol::Eol::CrLf);
        assert_eq!((d.editor().settings().use_tabs, d.editor().settings().indent_size), (false, 4));
        d.editor_mut().place_caret(3, false);
        d.editor_mut().insert_newline();
        assert!(d.editor().text().starts_with("<a>\r\n    \r\n"), "after a start tag: the file's line ending and one more level of its indentation");
        let d = open(b"<a>\n\t<b>\n\t\t<c/>\n\t</b>\n</a>\n");
        assert!(d.editor().settings().use_tabs);
        let d = open(b"<a/>");
        assert_eq!((d.editor().settings().use_tabs, d.editor().settings().indent_size), (false, 2), "no evidence: two spaces");
    }

    #[test]
    fn the_line_ending_count_follows_the_text_but_is_counted_once_per_version() {
        let mut d = open(b"a\nb\nc");
        assert_eq!((d.line_endings().lf, d.line_endings().crlf), (2, 0));
        d.editor_mut().apply_edits(&[Edit::insert(0, "x\r\ny\r\n")]); // as a formatter would: no conversion to the document's ending
        assert_eq!((d.line_endings().lf, d.line_endings().crlf), (2, 2), "an edit is counted");
        assert!(d.line_endings().is_mixed());
        d.editor_mut().undo();
        assert_eq!((d.line_endings().lf, d.line_endings().crlf), (2, 0), "and so is undoing it");
    }

    #[test]
    fn pretty_printing_is_one_undoable_edit_that_follows_the_documents_style() {
        let mut d = open(b"<a>\r\n    <b><c/></b>\r\n</a>");
        // The document indents by four spaces and ends its lines with CRLF; that is how it is formatted.
        assert_eq!(d.pretty_print(), Ok(true));
        assert_eq!(d.editor().text(), "<a>\r\n    <b>\r\n        <c/>\r\n    </b>\r\n</a>");
        assert!(d.is_dirty());
        d.editor_mut().undo();
        assert_eq!(d.editor().text(), "<a>\r\n    <b><c/></b>\r\n</a>", "one undo puts it all back");
        assert!(!d.is_dirty(), "and the document is as saved");
        assert_eq!(d.pretty_print(), Ok(true));
        assert_eq!(d.pretty_print(), Ok(false), "formatted already: nothing to do, nothing recorded");
        assert_eq!(d.minify(), Ok(true));
        assert_eq!(d.editor().text(), "<a><b><c/></b></a>");
        // Broken markup is refused and the text is untouched.
        let mut broken = open(b"<a><b></a>");
        assert!(matches!(broken.pretty_print(), Err(FormatError::NotWellFormed { .. })));
        assert!(matches!(broken.minify(), Err(FormatError::NotWellFormed { .. })));
        assert_eq!((broken.editor().text().as_str(), broken.is_dirty()), ("<a><b></a>", false));
        // Tabs when the document uses them.
        let mut tabs = open(b"<a>\n\t<b>\n\t\t<c/></b>\n</a><!--x-->");
        assert_eq!(tabs.pretty_print(), Ok(true));
        assert_eq!(tabs.editor().text(), "<a>\n\t<b>\n\t\t<c/>\n\t</b>\n</a>\n<!--x-->");
    }

    #[test]
    fn a_reload_keeps_the_bookmarked_lines_that_are_still_there() {
        let mut d = open(b"<a>\n<b/>\n</a>\n");
        for line in [1, 2] {
            d.editor_mut().add_bookmark(line).expect("room");
        }
        d.reload(b"<a>\n  <c/>", None).expect("reloads");
        assert_eq!(d.editor().bookmarked_lines(), [1], "the line past the end has none");
    }

    #[test]
    fn a_reload_never_reuses_a_version_the_old_text_had() {
        let mut d = open(b"<a/>");
        d.editor_mut().type_text("x");
        d.editor_mut().type_text("y");
        let before = d.editor().version();
        d.reload(b"<b/>", None).expect("reloads");
        assert!(d.editor().version() > before, "{} after {before}", d.editor().version());
        assert_eq!(d.editor().text(), "<b/>");
        assert!(!d.is_dirty());
    }

    fn detected(text: &str, language: Language) -> (bool, usize) {
        detect_indent(text, language).map_or((false, 2), |(tabs, step)| (tabs, step.unwrap_or(2)))
    }

    #[test]
    fn indentation_detection() {
        let of = |text| detected(text, Language::Dtd);
        assert_eq!(of("a\n  b\n    c\n  d\ne"), (false, 2));
        assert_eq!(of("a\n   b\n      c\n"), (false, 3));
        assert_eq!(of("a\n\tb\n\t\tc\n"), (true, 2));
        assert_eq!(of(""), (false, 2));
        assert_eq!(of("a\n b\n  c\n   d\n"), (false, 1));
        assert_eq!(of("a\n  b\nc\n    d\n"), (false, 2), "as common: the smaller");
    }

    #[test]
    fn lines_that_continue_something_do_not_decide_the_indentation() {
        let xml = |text| detected(text, Language::Xml);
        assert_eq!(xml("<r xmlns:a=\"a\"\n      xmlns:b=\"b\">\n  <c/>\n</r>"), (false, 2), "an attribute under its tag");
        assert_eq!(xml("<r>\n<!--\n       art\n       more\n-->\n<a>\n    <b/>\n</a>\n</r>"), (false, 4), "a comment's text");
        assert_eq!(xml("<r>\n\t<a>\n       words\n\t</a>\n</r>"), (true, 2));
        let yaml = |text| detected(text, Language::Yaml);
        assert_eq!(yaml("a:\n  b:\n  - 1\nd: |\n       deep\n       down\ne: >2- # note\n     x\n"), (false, 2));
        assert_eq!(yaml("k: |\n  text\na:\n    b: 1\n"), (false, 4), "what follows a block is counted again");
    }

    #[test]
    fn a_huge_file_is_refused_not_attempted() {
        let big = vec![b'a'; MAX_OPEN_BYTES + 1];
        let result = Document::from_bytes(1, None, &big, None);
        assert!(matches!(result, Err(OpenError::TooLarge { .. })));
    }

    #[test]
    fn keeping_ones_version_remembers_the_stamp_and_changes_nothing_else() {
        let mut d = open(b"<a/>");
        d.editor_mut().type_text("x");
        let stamp = FileStamp { len: 9, modified: None, changed: None, file_id: None, digest: None };
        d.set_stamp(Some(stamp));
        assert_eq!(d.stamp(), Some(&stamp));
        assert!(d.is_dirty(), "the text is still not saved");
        assert_eq!(d.editor().text(), "x<a/>");
    }

    #[test]
    fn reloading_replaces_the_text_and_drops_the_history() {
        let mut d = open(b"<a/>");
        d.editor_mut().type_text("x");
        d.reload(b"<b/>", None).expect("reloads");
        assert_eq!(d.editor().text(), "<b/>");
        assert!(!d.is_dirty() && !d.editor().can_undo());
        assert_eq!(d.path(), Some(Path::new("/tmp/a.xml")));
    }

    #[test]
    fn a_document_links_the_tag_names_the_caret_is_in_without_an_analysis_at_hand() {
        let mut d = open(b"<a><b>x</b></a>");
        d.editor_mut().set_selection(5, 5);
        assert!(d.link_tag_names());
        d.editor_mut().type_input("c");
        assert_eq!(d.editor().text(), "<a><bc>x</bc></a>");
        // Not in a name, with a selection: nothing is linked (and an earlier link is dropped).
        d.editor_mut().set_selection(7, 7);
        assert!(!d.link_tag_names());
        assert_eq!(d.editor().linked_names(), None);
        d.editor_mut().set_selection(4, 6);
        assert!(!d.link_tag_names());
        // A call while the caret is still in a linked name keeps the link without analysing again.
        d.editor_mut().set_selection(5, 5);
        assert!(d.link_tag_names() && d.link_tag_names());
    }

    #[test]
    fn a_text_too_large_to_analyse_or_a_caret_outside_a_tag_is_not_worth_an_analysis() {
        let text = format!("<a>{}</a>", "x".repeat(crate::analysis::MAX_ANALYSED_BYTES));
        let mut d = open(text.as_bytes());
        d.editor_mut().set_selection(2, 2);
        assert!(!d.link_tag_names(), "too large: no pairs are known");
        assert_eq!(d.editor().linked_names(), None);
        // In text: no tag, so nothing to link.
        let mut d = open(b"<a>text</a>");
        d.editor_mut().set_selection(5, 5);
        assert!(!d.link_tag_names());
    }

    #[test]
    fn pretty_printing_a_document_that_mixes_line_endings_settles_in_one_pass() {
        // Found by the fuzzer: five breaks of each ending, the CRLF ones in a comment; the blank lines that go are LF.
        let mut d = open(b"<?l?><!--\r\n\r\n\r\n\r\n\r\n-->\n<foo xmlns:a=\"r\">\n\n<a a=\"\"/>\n\n</foo>");
        assert_eq!(d.pretty_print(), Ok(true));
        assert_eq!(d.pretty_print(), Ok(false), "{:?}", d.editor().text());
    }

    #[test]
    fn untitled_documents_are_numbered() {
        let d = Document::untitled(7, 3);
        assert_eq!((d.id(), d.name(), d.path().is_none(), d.is_dirty()), (7, "Untitled-3", true, false));
    }

    #[test]
    fn the_name_of_a_document_decides_how_typing_and_tag_links_treat_it() {
        let json = Document::from_bytes(1, Some(PathBuf::from("/d/a.json")), b"<a></a>", None).expect("opens");
        assert_eq!((json.language(), json.editor().syntax()), (Language::Json(crate::language::JsonFlavor::Json), Syntax::Json));
        let mut json = json;
        json.editor_mut().set_selection(2, 2);
        assert!(!json.link_tag_names(), "text that looks like a tag in a JSON file has no tag names to keep in step");
        let mut d = Document::untitled(2, 1);
        assert_eq!(d.editor().syntax(), Syntax::Xml);
        d.name_untitled("x.jsonc");
        assert_eq!(d.editor().syntax(), Syntax::Json, "a generated document called x.jsonc is JSON");
        d.mark_saved(PathBuf::from("/d/y.xml"), None);
        assert_eq!((d.language(), d.editor().syntax()), (Language::Xml, Syntax::Xml), "Save As under another extension changes how it is read");
    }

    #[test]
    fn a_json_document_has_no_xml_declaration_and_its_unmappable_characters_become_escapes_in_strings_only() {
        let json = |text: &str| Document::from_bytes(1, Some(PathBuf::from("/d/a.json")), text.as_bytes(), None).expect("opens");
        let mut d = json("{\"a\": \"日 \u{1F600}\"}");
        assert!(d.set_encoding(Encoding::WINDOWS_1252, false));
        assert_eq!(d.editor().text(), "{\"a\": \"日 \u{1F600}\"}", "no declaration is written into JSON");
        assert_eq!(d.apply_character_references(), Ok(2));
        assert_eq!(d.editor().text(), "{\"a\": \"\\u65E5 \\uD83D\\uDE00\"}", "an escape per UTF-16 unit");
        assert_eq!(d.to_bytes().expect("now it fits"), d.editor().text().into_bytes());
        // Outside a string there is no way to write it: the character is the error.
        let mut d = json("{ /* 日 */ \"a\": 1}");
        d.set_encoding(Encoding::WINDOWS_1252, false);
        assert!(matches!(d.apply_character_references(), Err(SaveError::Unmappable(_))));
        assert_eq!(d.editor().text(), "{ /* 日 */ \"a\": 1}", "and nothing was changed");
    }

    #[test]
    fn a_json_document_saved_as_xml_in_an_encoding_the_bytes_do_not_tell_gets_the_declaration() {
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.json")), b"{\"a\": 1}", None).expect("opens");
        d.set_encoding(Encoding::WINDOWS_1252, false);
        assert_eq!(d.editor().text(), "{\"a\": 1}");
        d.prepare_save_as(Path::new("/d/b.json"));
        assert_eq!(d.editor().text(), "{\"a\": 1}", "a name of the same language changes nothing");
        d.prepare_save_as(Path::new("/d/b.xml"));
        assert!(d.editor().text().starts_with("<?xml version=\"1.0\" encoding=\"windows-1252\"?>"), "{}", d.editor().text());
    }

    #[test]
    fn a_save_as_that_does_not_happen_takes_back_the_declaration_it_wrote() {
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.json")), b"{\"a\": 1}", None).expect("opens");
        d.set_encoding(Encoding::WINDOWS_1252, false);
        let prep = d.prepare_save_as(Path::new("/d/b.xml"));
        assert!(d.editor().text().starts_with("<?xml"));
        d.undo_save_as(prep);
        assert_eq!(d.editor().text(), "{\"a\": 1}", "as it was");
        // Nothing to take back when nothing was written, and nothing is undone that the user did since.
        let none = d.prepare_save_as(Path::new("/d/c.json"));
        d.editor_mut().set_selection(0, 0);
        d.editor_mut().type_text("x");
        d.undo_save_as(none);
        assert_eq!(d.editor().text(), "x{\"a\": 1}");
        let prep = d.prepare_save_as(Path::new("/d/b.xml"));
        d.editor_mut().type_text("y");
        d.undo_save_as(prep);
        assert!(d.editor().text().contains('y'), "an edit made since is not undone");
    }

    /// A small PDF with embedded files (name, media type, data), a classic cross-reference table.
    fn pdf_with(files: &[(&str, &str, &[u8])]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets: Vec<(u32, usize)> = Vec::new();
        let mut object = |out: &mut Vec<u8>, number: u32, body: &[u8]| {
            offsets.push((number, out.len()));
            out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        };
        let names: String = files.iter().enumerate().map(|(i, (name, _, _))| format!("({name}) {} 0 R ", 2 + 2 * i)).collect();
        object(&mut out, 1, format!("<< /Type /Catalog /Names << /EmbeddedFiles << /Names [{names}] >> >> >>").as_bytes());
        for (i, (name, mime, data)) in files.iter().enumerate() {
            let (spec, stream) = (2 + 2 * i, 3 + 2 * i);
            object(&mut out, spec as u32, format!("<< /F ({name}) /UF ({name}) /AFRelationship /Data /EF << /F {stream} 0 R >> >>").as_bytes());
            let mut body = format!("<< /Type /EmbeddedFile /Subtype /{mime} /Params << /Size {} >> /Length {} >>\nstream\n", data.len(), data.len())
                .into_bytes();
            body.extend_from_slice(data);
            body.extend_from_slice(b"\nendstream");
            object(&mut out, stream as u32, &body);
        }
        let table = out.len();
        let count = 1 + 2 * files.len();
        out.extend_from_slice(format!("xref\n0 1\n0000000000 65535 f \n1 {count}\n").as_bytes());
        for (_, offset) in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", count + 1).as_bytes());
        out
    }

    const INVOICE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Invoice><ID>RE-1</ID><Note>Käse</Note></Invoice>\n";

    fn pdf_document(bytes: &[u8]) -> Document {
        Document::from_bytes(1, Some(PathBuf::from("/d/rechnung.pdf")), bytes, None).expect("opens")
    }

    #[test]
    fn a_pdf_shows_its_embedded_xml_and_an_unedited_save_writes_the_same_file() {
        let pdf = pdf_with(&[("logo.png", "image#2Fpng", &[1, 2, 3]), ("factur-x.xml", "text#2Fxml", INVOICE.as_bytes())]);
        let d = pdf_document(&pdf);
        assert_eq!((d.language(), d.editor().syntax()), (Language::Xml, Syntax::Xml));
        assert_eq!(d.editor().text(), INVOICE);
        assert_eq!(d.pdf_embedded_name(), Some("factur-x.xml"), "the XML, not the image");
        let shown = d.pdf_embedded().expect("a PDF document");
        assert_eq!((shown.name, shown.xml_bytes, shown.pdf_bytes), ("factur-x.xml", INVOICE.len(), pdf.len()));
        assert_eq!(d.to_bytes_for(Path::new("/d/rechnung.pdf"), 0).expect("saves"), pdf, "not one byte differs");
        assert!(!d.is_dirty());
    }

    #[test]
    fn an_edit_is_saved_as_an_update_that_leaves_the_file_before_it_alone() {
        let pdf = pdf_with(&[("factur-x.xml", "text#2Fxml", INVOICE.as_bytes())]);
        let mut d = pdf_document(&pdf);
        let at = d.editor().text().find("RE-1").expect("there");
        d.editor_mut().set_selection(at, at + 4);
        d.editor_mut().type_text("RE-2");
        let saved = d.to_bytes_for(Path::new("/d/rechnung.pdf"), 1_793_000_000).expect("saves");
        assert!(saved.len() > pdf.len() && saved.starts_with(&pdf), "the original bytes come first, then the update");
        let reread = xmlcraft_pdf::Pdf::open(saved.clone()).expect("a PDF");
        assert!(!reread.recovered(), "its cross-reference is followed, not rebuilt");
        let files = reread.embedded_files();
        let data = reread.embedded_data(&files[0]).expect("data");
        assert_eq!(String::from_utf8(data).expect("utf-8"), INVOICE.replace("RE-1", "RE-2"));
        // What was written is what the document is made of now: back to the old text is a change again, the same text is not.
        d.mark_saved_bytes(PathBuf::from("/d/rechnung.pdf"), None, Some(&saved));
        assert!(!d.is_dirty());
        assert_eq!(d.to_bytes_for(Path::new("/d/rechnung.pdf"), 5).expect("saves"), saved, "unedited since: the same bytes");
        let at = d.editor().text().find("RE-2").expect("there");
        d.editor_mut().set_selection(at, at + 4);
        d.editor_mut().type_text("RE-1");
        let again = d.to_bytes_for(Path::new("/d/rechnung.pdf"), 6).expect("saves");
        assert!(again.len() > saved.len() && again.starts_with(&saved), "a second update after the first");
    }

    #[test]
    fn a_pdf_saved_under_another_name_is_its_xml_and_text_is_never_made_a_pdf() {
        let pdf = pdf_with(&[("factur-x.xml", "text#2Fxml", INVOICE.as_bytes())]);
        let mut d = pdf_document(&pdf);
        assert_eq!(d.to_bytes_for(Path::new("/d/rechnung.xml"), 0).expect("saves"), INVOICE.as_bytes());
        d.mark_saved_bytes(PathBuf::from("/d/rechnung.xml"), None, Some(INVOICE.as_bytes()));
        assert_eq!(d.pdf_embedded_name(), None, "it is an XML file now");
        let Err(SaveError::Invalid(why)) = d.to_bytes_for(Path::new("/d/x.pdf"), 0) else { panic!("refused") };
        assert!(why.contains("not a PDF"), "{why}");
        let text = open(b"<a/>");
        assert!(matches!(text.to_bytes_for(Path::new("/d/a.pdf"), 0), Err(SaveError::Invalid(_))));
    }

    #[test]
    fn the_invoice_xml_is_chosen_among_the_xml_files_and_what_has_none_is_not_opened() {
        let pdf = pdf_with(&[("other.xml", "text#2Fxml", b"<other/>"), ("ZUGFeRD-invoice.xml", "text#2Fxml", INVOICE.as_bytes())]);
        assert_eq!(pdf_document(&pdf).pdf_embedded_name(), Some("ZUGFeRD-invoice.xml"), "a known invoice name comes first, in any case");
        let plain = pdf_with(&[("a.xml", "text#2Fxml", b"<a/>"), ("b.xml", "text#2Fxml", b"<b/>")]);
        assert_eq!(pdf_document(&plain).pdf_embedded_name(), Some("a.xml"));
        let no_xml = pdf_with(&[("logo.png", "image#2Fpng", &[1, 2, 3])]);
        let Err(OpenError::NoXml(why)) = Document::from_bytes(1, Some(PathBuf::from("/d/x.pdf")), &no_xml, None) else { panic!("refused") };
        assert!(why.contains("no embedded XML") && why.contains("logo.png"), "{why}");
        let Err(OpenError::Invalid(why)) = Document::from_bytes(1, Some(PathBuf::from("/d/x.pdf")), b"not a pdf", None) else { panic!("refused") };
        assert!(why.contains("cannot be opened"), "{why}");
        let Err(OpenError::NoXml(why)) = Document::from_bytes(1, Some(PathBuf::from("/d/x.pdf")), &pdf_with(&[]), None) else { panic!("refused") };
        assert!(why.contains("no embedded file"), "{why}");
    }

    #[test]
    fn a_pdf_that_cannot_be_changed_is_not_changed_and_the_xml_can_still_be_saved_apart() {
        // Damaged: no startxref is found, so the file is read by scanning and is not one to change.
        let mut pdf = pdf_with(&[("factur-x.xml", "text#2Fxml", INVOICE.as_bytes())]);
        let at = pdf.windows(9).rposition(|w| w == b"startxref").expect("there");
        pdf.truncate(at);
        let mut d = pdf_document(&pdf);
        assert!(d.pdf_not_editable().is_some_and(|why| why.contains("damaged")), "{:?}", d.pdf_not_editable());
        assert_eq!(d.to_bytes_for(Path::new("/d/r.pdf"), 0).expect("an unedited save is the same file"), pdf);
        d.editor_mut().set_selection(0, 0);
        d.editor_mut().type_text(" ");
        let Err(SaveError::Invalid(why)) = d.to_bytes_for(Path::new("/d/r.pdf"), 0) else { panic!("refused") };
        assert!(why.contains("not changed") && why.contains("damaged"), "{why}");
        assert!(d.to_bytes_for(Path::new("/d/r.xml"), 0).is_ok(), "the XML can be saved as a file of its own");
    }

    #[test]
    fn xml_in_another_encoding_is_written_back_in_it() {
        let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>K\xE4se</a>";
        let pdf = pdf_with(&[("factur-x.xml", "text#2Fxml", latin1)]);
        let mut d = pdf_document(&pdf);
        assert!(d.editor().text().contains("Käse"));
        let at = d.editor().text().find("</a>").expect("there");
        d.editor_mut().set_selection(at, at);
        d.editor_mut().type_text("!");
        let saved = d.to_bytes_for(Path::new("/d/r.pdf"), 1_793_000_000).expect("saves");
        let reread = xmlcraft_pdf::Pdf::open(saved).expect("a PDF");
        let data = reread.embedded_data(&reread.embedded_files()[0]).expect("data");
        assert_eq!(data, b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>K\xE4se!</a>");
    }

    fn bson_bytes(documents: &[xmlcraft_bson::Document]) -> Vec<u8> {
        xmlcraft_bson::write_all(documents).expect("writes")
    }

    fn two_documents() -> Vec<xmlcraft_bson::Document> {
        use xmlcraft_bson::{Bson, Document};
        vec![
            Document { fields: vec![("n".into(), Bson::Int32(1)), ("odd".into(), Bson::Double(f64::from_bits(0x7ff8_0000_0000_0001)))] },
            Document { fields: vec![("s".into(), Bson::String("x".into()))] },
        ]
    }

    #[test]
    fn a_bson_file_is_shown_as_text_and_saved_as_the_bytes_it_came_from_where_nobody_edited() {
        let bytes = bson_bytes(&two_documents());
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.bson")), &bytes, None).expect("opens");
        assert_eq!((d.language(), d.editor().syntax()), (Language::Bson, Syntax::Json));
        assert!(d.editor().text().contains("\"$numberInt\":\"1\"") && d.editor().text().lines().count() == 2, "{}", d.editor().text());
        assert_eq!(d.to_bytes().expect("saves"), bytes, "nothing edited: the same bytes, whatever the text cannot say (a NaN payload)");
        // Edit the second document only: the first keeps its exact bytes.
        let text = d.editor().text().replace("\"x\"", "\"y\"");
        d.editor_mut().select_all();
        d.editor_mut().type_text(&text);
        let saved = d.to_bytes().expect("saves");
        let first = bson_bytes(&two_documents()[..1]);
        assert_eq!(&saved[..first.len()], first.as_slice(), "the unedited document is byte for byte what it was");
        assert_ne!(saved, bytes);
        let read = xmlcraft_bson::read_all(&saved).expect("reads");
        assert_eq!(read[1].fields[0].1, xmlcraft_bson::Bson::String("y".into()));
        // After saving, what was written is the new baseline.
        d.mark_saved(PathBuf::from("/d/a.bson"), None);
        assert_eq!(d.to_bytes().expect("saves"), saved);
    }

    #[test]
    fn text_that_is_not_extended_json_is_not_saved_and_a_file_that_is_not_bson_is_not_opened() {
        let bytes = bson_bytes(&two_documents());
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.bson")), &bytes, None).expect("opens");
        d.editor_mut().select_all();
        d.editor_mut().type_text("{\"a\": {\"$oid\": \"zz\"}}");
        let Err(SaveError::Invalid(why)) = d.to_bytes() else { panic!("refused") };
        assert!(why.contains("Extended JSON") && why.contains("line 1"), "{why}");
        let Err(OpenError::Invalid(why)) = Document::from_bytes(2, Some(PathBuf::from("/d/b.bson")), b"not bson at all", None) else {
            panic!("refused")
        };
        assert!(why.contains("not a BSON file"), "{why}");
        // An empty file is an empty document list; a text document saved under a .bson name is encoded.
        let empty = Document::from_bytes(3, Some(PathBuf::from("/d/c.bson")), b"", None).expect("opens");
        assert_eq!(empty.to_bytes().expect("saves"), Vec::<u8>::new());
        let mut text = Document::untitled(4, 1);
        text.editor_mut().type_text("{\"k\": {\"$numberLong\": \"7\"}}");
        text.mark_saved(PathBuf::from("/d/new.bson"), None);
        assert_eq!(xmlcraft_bson::read_all(&text.to_bytes().expect("saves")).expect("reads")[0].fields[0].1, xmlcraft_bson::Bson::Int64(7));
        // And a BSON document saved as .json is plain text.
        let mut d = Document::from_bytes(5, Some(PathBuf::from("/d/a.bson")), &bytes, None).expect("opens");
        d.mark_saved(PathBuf::from("/d/a.json"), None);
        assert_eq!(d.to_bytes().expect("saves"), d.editor().text().into_bytes());
    }

    #[test]
    fn save_as_writes_the_bytes_of_the_language_of_the_new_name() {
        let bytes = bson_bytes(&two_documents());
        let d = Document::from_bytes(1, Some(PathBuf::from("/d/a.bson")), &bytes, None).expect("opens");
        // Before the name changes: BSON saved as .json is the text, BSON saved as .bson is the bytes.
        assert_eq!(d.to_bytes_for(Path::new("/d/b.json"), 0).expect("saves"), d.editor().text().into_bytes());
        assert_eq!(d.to_bytes_for(Path::new("/d/b.bson"), 0).expect("saves"), bytes);
        // A text saved as .bson is encoded, and as .json is itself.
        let mut t = Document::from_bytes(2, Some(PathBuf::from("/d/t.json")), b"{\"k\": {\"$numberLong\": \"7\"}}", None).expect("opens");
        let saved = t.to_bytes_for(Path::new("/d/t.bson"), 0).expect("saves");
        assert_eq!(xmlcraft_bson::read_all(&saved).expect("reads")[0].fields[0].1, xmlcraft_bson::Bson::Int64(7));
        assert_eq!(t.to_bytes_for(Path::new("/d/u.json"), 0).expect("saves"), t.editor().text().into_bytes());
        t.editor_mut().select_all();
        t.editor_mut().type_text("not json at all");
        assert!(matches!(t.to_bytes_for(Path::new("/d/t.bson"), 0), Err(SaveError::Invalid(_))));
    }

    #[test]
    fn an_unedited_bson_document_keeps_its_bytes_when_the_documents_above_it_change() {
        let documents = two_documents();
        let bytes = bson_bytes(&documents);
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.bson")), &bytes, None).expect("opens");
        // Put a new document above the two: the first one (with its NaN payload) is found by its text, not by its place.
        let lines: Vec<String> = d.editor().text().lines().map(str::to_owned).collect();
        let text = format!("{{\"new\":true}}\n{}\n{}\n", lines[0], lines[1]);
        d.editor_mut().select_all();
        d.editor_mut().type_text(&text);
        let saved = d.to_bytes().expect("saves");
        let first = bson_bytes(&documents[..1]);
        let new = bson_bytes(&[xmlcraft_bson::Document { fields: vec![("new".into(), xmlcraft_bson::Bson::Bool(true))] }]);
        assert_eq!(&saved[new.len()..new.len() + first.len()], first.as_slice(), "the NaN payload survived the move");
    }

    #[test]
    fn a_yaml_document_has_its_own_syntax_no_declaration_and_no_references() {
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.yaml")), "a: \"日\"\n".as_bytes(), None).expect("opens");
        assert_eq!((d.language(), d.editor().syntax()), (Language::Yaml, Syntax::Yaml));
        assert!(!d.link_tag_names());
        d.set_encoding(Encoding::WINDOWS_1252, false);
        assert_eq!(d.editor().text(), "a: \"日\"\n", "no declaration is written into YAML");
        assert!(matches!(d.apply_character_references(), Err(SaveError::Unmappable(_))), "a reference is XML's; the encoding is the answer");
        assert_eq!(d.editor().text(), "a: \"日\"\n");
        assert_eq!(d.pretty_print().map_err(|e| e.to_string()), Ok(false), "YAML is re-indented: nothing to do here");
        assert_eq!(
            d.minify().map_err(|e| e.to_string()).expect_err("refused"),
            "YAML cannot be minified: its white space is its structure (Format re-indents it)"
        );
    }

    #[test]
    fn a_character_of_windows_1252_is_not_written_into_an_iso_8859_1_file() {
        let bytes: &[u8] = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>\xE9</a>";
        let mut d = Document::from_bytes(1, None, bytes, None).expect("opens");
        assert_eq!((d.encoding().encoding, d.declaration_mismatch()), (Encoding::LATIN_1, None));
        let at = d.editor().text().find("</a>").expect("there");
        d.editor_mut().apply_edits(&[Edit::insert(at, "€".to_owned())]);
        assert!(d.to_bytes().is_err());
        assert_eq!(d.apply_character_references().expect("as a reference"), 1);
        assert_eq!(d.to_bytes().expect("saves"), b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>\xE9&#x20AC;</a>");
        // A file that is windows-1252 under that name stays as it is, and says so.
        let smart = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>\x93q\x94</a>";
        let d = Document::from_bytes(2, None, smart, None).expect("opens");
        assert_eq!((d.encoding().encoding, d.declaration_mismatch()), (Encoding::WINDOWS_1252, Some("ISO-8859-1".to_owned())));
        assert_eq!(d.to_bytes().expect("unchanged"), smart);
    }

    #[test]
    fn an_avro_file_is_shown_as_lines_and_saved_as_the_bytes_it_came_from_where_nobody_edited() {
        let text = "{\"avro.schema\": {\"type\": \"record\", \"name\": \"R\", \"fields\": [{\"name\": \"n\", \"type\": \"int\"}]}, \"avro.codec\": \"deflate\"}\n{\"n\": 1}\n{\"n\": 2}\n";
        let bytes = xmlcraft_avro::write(text, None).expect("writes");
        let mut d = Document::from_bytes(1, Some(PathBuf::from("/d/a.avro")), &bytes, None).expect("opens");
        assert_eq!((d.editor().text().as_str(), d.language()), (text, Language::Json(JsonFlavor::Lines)));
        assert_eq!(d.to_bytes().expect("saves"), bytes);
        assert_eq!(d.to_bytes_for(Path::new("/d/a.jsonl"), 0).expect("saves"), text.as_bytes(), "under another name it is the text");
        // An edit is saved in the file's encoding, and saving again changes nothing.
        let at = text.find("2}").expect("there");
        assert!(d.editor_mut().apply_edits(&[Edit::replace(at..at + 1, "70".to_owned())]));
        let saved = d.to_bytes().expect("saves");
        assert_eq!(xmlcraft_avro::read(&saved).expect("reads").text(), text.replace("2}", "70}"));
        d.mark_saved_bytes(PathBuf::from("/d/a.avro"), None, Some(&saved));
        assert_eq!(d.to_bytes().expect("saves"), saved);
        // A value the schema does not allow is refused with its line, and nothing that is not Avro is opened.
        let end = d.editor().text().len();
        assert!(d.editor_mut().apply_edits(&[Edit::insert(end, "{\"n\": true}\n".to_owned())]));
        let Err(SaveError::Invalid(why)) = d.to_bytes() else { panic!("refused") };
        assert!(why.contains("line 4"), "{why}");
        assert!(matches!(Document::from_bytes(2, Some(PathBuf::from("/d/b.avro")), b"{}", None), Err(OpenError::Invalid(_))));
    }
}
