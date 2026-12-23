//! Validating an XML document too large to make a syntax tree of. It is read in pieces: its head (up to the end of its root element's
//! start tag) says which grammar it has, and then all of it is read into the validator of that grammar. What is kept grows with how
//! deep the document nests and with its keys and IDs, which are capped, not with its length. What cannot be checked this way is said,
//! as an error, so that the document is never reported valid for it.

use xmlcraft_dtd::SubsetLoader;
use xmlcraft_syntax::{Code, Diagnostic, Events, Limits, PieceReader, Severity, SyntaxKind, SyntaxNode, parse};
use xmlcraft_text::Buffer;
use xmlcraft_validate::{
    DtdStream, Limits as EntityLimits, MAX_EVENTS, STREAM_PROBLEMS, StreamDtd, StreamLimits, StreamStop, XsdLimits, XsdStream, load_schema_with,
    schema_hints,
};
use xmlcraft_xsd::{SchemaLoader, XsdVersion};

use crate::analysis::Skipped;
use crate::rule_places::{DeclarationPlace, Recording};
use crate::validation::{MAX_PROBLEMS, Validation, ValidationOptions, ValidityProblem, Verdict, implicit_schema, install_schema_xpath};

/// The most bytes of a document's head that are read to find its grammar.
pub const MAX_HEAD_BYTES: usize = 16 << 20;
/// About how much text is read between two reports of progress (and two looks at whether to stop).
pub const PIECE_BYTES: usize = 1 << 20;
/// Problems that are kept room for among [`MAX_PROBLEMS`]: what says that something was not checked.
const NOTE_ROOM: usize = 64;

const _: () = assert!(STREAM_PROBLEMS <= MAX_PROBLEMS);

/// The text of a document, given from its start in pieces.
pub trait TextPieces {
    /// Add the next piece, of about [`PIECE_BYTES`], to `into`; `false` when there is no more. An error ends the validation.
    fn read_into(&mut self, into: &mut String) -> Result<bool, String>;
}

/// A text in memory.
pub struct StrPieces<'a>(pub &'a str);

impl TextPieces for StrPieces<'_> {
    fn read_into(&mut self, into: &mut String) -> Result<bool, String> {
        if self.0.is_empty() {
            return Ok(false);
        }
        let mut end = PIECE_BYTES.min(self.0.len());
        while !self.0.is_char_boundary(end) {
            end += 1;
        }
        let (piece, rest) = self.0.split_at_checked(end).unwrap_or((self.0, ""));
        into.push_str(piece);
        self.0 = rest;
        Ok(true)
    }
}

/// The text of an open document, read where it is (no copy of the whole is made).
pub struct BufferPieces<'a>(Box<dyn Iterator<Item = &'a str> + 'a>);

impl<'a> BufferPieces<'a> {
    pub fn new(buffer: &'a Buffer) -> Self {
        Self(Box::new(buffer.chunks()))
    }
}

impl TextPieces for BufferPieces<'_> {
    fn read_into(&mut self, into: &mut String) -> Result<bool, String> {
        let start = into.len();
        for chunk in self.0.by_ref() {
            into.push_str(chunk);
            if into.len().saturating_sub(start) >= PIECE_BYTES {
                break;
            }
        }
        Ok(into.len() > start)
    }
}

/// What validating a large document is asked with.
pub struct LargeRequest<'a> {
    /// About how long the text is, in bytes: what may be spent on it grows with this.
    pub length: u64,
    pub version: u64,
    /// Where the document is (relative identifiers are taken from it); empty when it has no place.
    pub location: &'a str,
    /// The rules of an electronic invoice were asked for too (F8): they are not run on a large document, which is said.
    pub invoice_rules: bool,
    /// A schema document to validate against (XML Schema), instead of the DTD or the schema the document names.
    pub schema: Option<&'a str>,
    /// List the problems of the syntax of a document that is not well-formed. (A window lists them from its analysis of the
    /// same text; a headless caller has no other list.)
    pub list_syntax: bool,
    pub options: ValidationOptions,
}

/// Finds the end of the root element's start tag.
#[derive(Default)]
struct HeadEnd {
    at: usize,
    /// The nodes open, the innermost last.
    nodes: Vec<SyntaxKind>,
    name: Option<String>,
    empty: bool,
    end: Option<usize>,
}

impl Events for HeadEnd {
    fn start(&mut self, kind: SyntaxKind) {
        if self.end.is_none() {
            self.nodes.push(kind);
        }
    }

    fn finish(&mut self) {
        if self.end.is_none() && self.nodes.pop() == Some(SyntaxKind::StartTag) && self.name.is_some() {
            self.end = Some(self.at);
        }
    }

    fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.at = self.at.saturating_add(text.len());
        if self.end.is_none() && self.nodes.last() == Some(&SyntaxKind::StartTag) {
            match kind {
                SyntaxKind::Name if self.name.is_none() => self.name = Some(text.to_owned()),
                SyntaxKind::SlashGt => self.empty = true,
                _ => {}
            }
        }
    }
}

enum Head {
    /// The head as a document of its own: the root element closed at once.
    Found(String),
    /// The text ends before a root element starts: it is all read, and is not a document.
    NoRoot,
    TooLong,
}

impl HeadEnd {
    /// The head of the document whose start `read` is, when the root element's start tag has been read.
    fn found(&self, read: &str) -> Option<Head> {
        let end = self.end?;
        let Some(mut text) = read.get(..end).map(str::to_owned) else { return Some(Head::TooLong) };
        if !self.empty {
            text.push_str("</");
            text.push_str(self.name.as_deref().unwrap_or_default());
            text.push('>');
        }
        Some(Head::Found(text))
    }
}

/// Read pieces into `read` until the root element's start tag is in it.
fn read_head(pieces: &mut dyn TextPieces, read: &mut String) -> Result<Head, String> {
    let mut reader = PieceReader::new(&Limits::default(), MAX_HEAD_BYTES);
    let mut head = HeadEnd::default();
    loop {
        let from = read.len();
        let more = pieces.read_into(read)?;
        if reader.push(read.get(from..).unwrap_or_default(), &mut head).is_err() {
            return Ok(Head::TooLong);
        }
        if let Some(found) = head.found(read) {
            return Ok(found);
        }
        if !more {
            // (What was held back for the next piece is read now.)
            reader.finish(&mut head);
            return Ok(head.found(read).unwrap_or(Head::NoRoot));
        }
        if read.len() > MAX_HEAD_BYTES {
            return Ok(Head::TooLong);
        }
    }
}

/// What a large document was validated against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LargeGrammar {
    Dtd,
    /// XML Schema: the documents that were read, and the version they were read by.
    Xsd {
        documents: Vec<String>,
        version: XsdVersion,
    },
}

/// The result of [`check_large`]: the validation, and what a caller that has no window wants to know of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LargeValidation {
    pub validation: Validation,
    /// What the document was validated against; none when it was not validated (the problems say why).
    pub grammar: Option<LargeGrammar>,
    /// Errors found, listed or not; those of the schema documents are counted apart.
    pub errors: usize,
    pub warnings: usize,
    pub schema_errors: usize,
    /// Why there is no schema to validate against, when one was named or given.
    pub note: Option<String>,
}

impl LargeValidation {
    /// A document that was not validated at all, with nothing to say but what `validation` says.
    fn not_validated(validation: Validation) -> Self {
        let (errors, warnings) = (validation.error_count(), validation.warning_count());
        Self { validation, grammar: None, errors, warnings, schema_errors: 0, note: None }
    }
}

/// Why reading stopped.
enum Stopped {
    Cancelled,
    /// The text could not be read.
    Unreadable(String),
    /// Something in it is past a limit: it is not checked.
    Limit(StreamStop),
}

/// Give all of the text to `push`: what was read for the head (`read`), then the rest.
fn feed(
    pieces: &mut dyn TextPieces,
    mut read: String,
    progress: &mut dyn FnMut(u64) -> bool,
    push: &mut dyn FnMut(&str) -> Result<(), StreamStop>,
) -> Result<(), Stopped> {
    let mut done = 0u64;
    loop {
        let mut rest = read.as_str();
        while !rest.is_empty() {
            let mut end = PIECE_BYTES.min(rest.len());
            while !rest.is_char_boundary(end) {
                end += 1;
            }
            let (piece, after) = rest.split_at_checked(end).unwrap_or((rest, ""));
            push(piece).map_err(Stopped::Limit)?;
            done = done.saturating_add(piece.len() as u64);
            if !progress(done) {
                return Err(Stopped::Cancelled);
            }
            rest = after;
        }
        read.clear();
        if !pieces.read_into(&mut read).map_err(Stopped::Unreadable)? {
            return Ok(());
        }
    }
}

/// The problems of the syntax of a text that has no grammar to be checked against.
struct Nothing;

impl Events for Nothing {
    fn start(&mut self, _kind: SyntaxKind) {}
    fn finish(&mut self) {}
    fn token(&mut self, _kind: SyntaxKind, _text: &str) {}
}

/// What was found, before it is put together.
#[derive(Default)]
struct Found {
    /// In the order they are listed.
    problems: Vec<ValidityProblem>,
    /// Those that say that something was not checked: listed whatever else is.
    notes: Vec<ValidityProblem>,
    /// Problems found and not in the two lists.
    more: usize,
    more_errors: usize,
    /// The errors among `problems` that are of the schema documents.
    schema_errors: usize,
}

fn problem(diagnostic: Diagnostic) -> ValidityProblem {
    ValidityProblem { diagnostic, file: None, declaration: None }
}

/// The result for a document that is not well-formed: nothing of it was validated. `syntax` is listed when it is asked for.
fn not_well_formed(request: &LargeRequest<'_>, mut syntax: Vec<ValidityProblem>) -> LargeValidation {
    let count = |severity: Severity| syntax.iter().filter(|p| p.diagnostic.severity() == severity).count();
    let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
    if !request.list_syntax {
        syntax.clear();
    }
    let found = syntax.len();
    syntax.truncate(MAX_PROBLEMS);
    let validation = Validation {
        version: request.version,
        verdict: Verdict::NotWellFormed,
        truncated: found > syntax.len(),
        found,
        problems: syntax,
        invoice: None,
        consulted: Vec::new(),
    };
    LargeValidation { validation, grammar: None, errors, warnings, schema_errors: 0, note: None }
}

fn skipped(version: u64, why: Skipped) -> LargeValidation {
    LargeValidation::not_validated(Validation {
        version,
        verdict: Verdict::Skipped(why),
        problems: Vec::new(),
        truncated: false,
        found: 0,
        invoice: None,
        consulted: Vec::new(),
    })
}

/// Put what was found together as a validation result.
fn result(version: u64, mut found: Found, grammar: Option<LargeGrammar>) -> LargeValidation {
    let order = |p: &ValidityProblem| (p.file.is_some(), p.file.clone(), p.diagnostic.span.start, p.diagnostic.span.end);
    let total = found.problems.len().saturating_add(found.notes.len()).saturating_add(found.more);
    let count = |severity: Severity| found.problems.iter().chain(&found.notes).filter(|p| p.diagnostic.severity() == severity).count();
    let (errors, warnings) = (count(Severity::Error).saturating_add(found.more_errors), count(Severity::Warning));
    found.problems.sort_by_cached_key(order);
    found.problems.truncate(MAX_PROBLEMS.saturating_sub(found.notes.len()));
    found.problems.append(&mut found.notes);
    found.problems.sort_by_cached_key(order);
    found.problems.truncate(MAX_PROBLEMS);
    let validation = Validation {
        version,
        verdict: if errors > 0 { Verdict::Invalid } else { Verdict::Valid },
        truncated: total > found.problems.len(),
        found: total,
        problems: found.problems,
        invoice: None,
        consulted: Vec::new(),
    };
    LargeValidation {
        validation,
        grammar,
        errors: errors.saturating_sub(found.schema_errors),
        warnings,
        schema_errors: found.schema_errors,
        note: None,
    }
}

/// What is said of a document something of which could not be checked at all.
fn not_checked(version: u64, what: &str, why: &str) -> LargeValidation {
    let note = problem(Diagnostic::new(Code::CvcNotChecked, 0..0, vec![what.to_owned(), why.to_owned()]));
    result(version, Found { notes: vec![note], ..Found::default() }, None)
}

fn stopped(version: u64, why: Stopped) -> LargeValidation {
    match why {
        Stopped::Cancelled => skipped(version, Skipped::Cancelled),
        Stopped::Unreadable(why) => not_checked(version, "The document from where it could not be read", &why),
        Stopped::Limit(why) => not_checked(version, "The document", &why.to_string()),
    }
}

/// The further checks a document of at most the size that is analysed would have had, as far as its head tells.
fn not_run(head: &SyntaxNode, head_text: &str, invoice_rules: bool) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !crate::relaxng::named(head, head_text).is_empty() {
        out.push("The rules of the RELAX NG schema the document names");
    }
    if crate::relaxng::is_schema_document(head) {
        out.push("The rules of RELAX NG for a schema");
    }
    if !crate::schematron::named(head, head_text).is_empty() {
        out.push("The Schematron rules the document names");
    }
    if xmlcraft_xbrl::is_xbrl(head_text) {
        out.push("The consistency of the XBRL instance");
    }
    if invoice_rules && crate::einvoice::names_an_invoice_namespace(head_text) {
        out.push("The rules of the electronic invoice");
    }
    out
}

/// Validate the large XML document that `pieces` gives. `loader` reads the external parts of a DTD, `schemas` the schema documents.
/// `progress` is told how many bytes of the text have been read, and says whether to go on.
pub fn validate_large(
    pieces: &mut dyn TextPieces,
    request: &LargeRequest<'_>,
    loader: &mut dyn SubsetLoader,
    schemas: &mut dyn SchemaLoader,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Validation {
    check_large(pieces, request, loader, schemas, progress).validation
}

/// [`validate_large`], with what it was validated against and the counts.
pub fn check_large(
    pieces: &mut dyn TextPieces,
    request: &LargeRequest<'_>,
    loader: &mut dyn SubsetLoader,
    schemas: &mut dyn SchemaLoader,
    progress: &mut dyn FnMut(u64) -> bool,
) -> LargeValidation {
    install_schema_xpath();
    let version = request.version;
    let mut read = String::new();
    let head_text = match read_head(pieces, &mut read) {
        Ok(Head::Found(text)) => text,
        // With no root element the text is not a document (and it has all been read).
        Ok(Head::NoRoot) => {
            let syntax = parse(&read).diagnostics().iter().cloned().map(problem).collect();
            return not_well_formed(request, syntax);
        }
        Ok(Head::TooLong) => return skipped(version, Skipped::TooLarge),
        Err(why) => return stopped(version, Stopped::Unreadable(why)),
    };
    let head = parse(&head_text).syntax();
    let mut checked = check(pieces, read, request, &head, &head_text, loader, schemas, progress);
    if matches!(checked.validation.verdict, Verdict::Valid | Verdict::Invalid) {
        let missing = not_run(&head, &head_text, request.invoice_rules);
        if !missing.is_empty() {
            let why = format!("they are run on documents of at most {} MiB", crate::analysis::MAX_ANALYSED_BYTES >> 20);
            for what in missing {
                let note = problem(Diagnostic::new(Code::CvcNotChecked, 0..0, vec![what.to_owned(), why.clone()]));
                // ("It names no grammar" is no longer true.)
                let validation = &mut checked.validation;
                if validation.problems.iter().any(|p| p.diagnostic.code == Code::VcNoDtd) {
                    validation.problems.retain(|p| p.diagnostic.code != Code::VcNoDtd);
                    validation.found = validation.found.saturating_sub(1);
                    checked.errors = checked.errors.saturating_sub(1);
                }
                validation.problems.insert(0, note);
                validation.found = validation.found.saturating_add(1);
                checked.errors = checked.errors.saturating_add(1);
            }
            checked.validation.verdict = Verdict::Invalid;
            checked.validation.truncated |= checked.validation.problems.len() > MAX_PROBLEMS;
            checked.validation.problems.truncate(MAX_PROBLEMS);
        }
    }
    checked
}

/// What may be spent on a document of `length` bytes.
fn limits(length: u64) -> (StreamLimits, EntityLimits) {
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    let mut stream = StreamLimits::default();
    stream.xsd = XsdLimits {
        problems: MAX_PROBLEMS.saturating_sub(NOTE_ROOM).min(STREAM_PROBLEMS),
        copied: stream.xsd.copied.saturating_add(length / 16),
        ..stream.xsd
    };
    let entities = EntityLimits { entity_events: MAX_EVENTS.saturating_add(length / 8), ..EntityLimits::default() };
    (stream, entities)
}

#[allow(clippy::too_many_arguments)]
fn check(
    pieces: &mut dyn TextPieces,
    read: String,
    request: &LargeRequest<'_>,
    head: &SyntaxNode,
    head_text: &str,
    loader: &mut dyn SubsetLoader,
    schemas: &mut dyn SchemaLoader,
    progress: &mut dyn FnMut(u64) -> bool,
) -> LargeValidation {
    let version = request.version;
    let (limits, entities) = limits(request.length);
    let has_doctype = head.children().any(|c| c.kind() == SyntaxKind::Doctype);
    if has_doctype && request.schema.is_none() {
        let mut loader = Recording::new(loader);
        let Some(dtd) = StreamDtd::read(head, head_text, request.location, &mut loader) else {
            return not_checked(version, "The document", "its DOCTYPE could not be read");
        };
        let streamed = {
            let mut stream = DtdStream::new(&dtd, head, request.location, &mut loader, limits, &entities);
            if let Err(why) = feed(pieces, read, progress, &mut |piece| stream.push(piece)) {
                return stopped(version, why);
            }
            stream.finish()
        };
        let problems = streamed.problems;
        if problems.well_formedness.iter().any(|p| p.diagnostic.severity() == Severity::Error) {
            let syntax = problems
                .well_formedness
                .into_iter()
                .map(|p| ValidityProblem {
                    file: (p.source != 0).then(|| problems.sources.get(p.source).cloned()).flatten(),
                    diagnostic: p.diagnostic,
                    declaration: None,
                })
                .collect();
            return not_well_formed(request, syntax);
        }
        let declaration = |found_at: &Option<xmlcraft_validate::Declaration>| match found_at {
            Some(at) if at.document == 0 => Some(DeclarationPlace { file: None, range: at.range.clone(), text: None }),
            _ => loader.place(found_at, &problems.sources),
        };
        let listed = problems.validity.len();
        let listed_errors = problems.validity.iter().filter(|p| p.diagnostic.severity() == Severity::Error).count();
        let declarations = problems.declarations.iter().map(declaration).chain(std::iter::repeat(None));
        let all = problems
            .validity
            .iter()
            .chain(problems.well_formedness.iter())
            .zip(declarations)
            .map(|(p, declaration)| ValidityProblem {
                diagnostic: p.diagnostic.clone(),
                file: (p.source != 0).then(|| problems.sources.get(p.source).cloned()).flatten(),
                declaration,
            })
            .collect();
        let found = Found {
            problems: all,
            more: streamed.found.saturating_sub(listed),
            more_errors: streamed.errors.saturating_sub(listed_errors),
            ..Found::default()
        };
        return result(version, found, Some(LargeGrammar::Dtd));
    }
    let hinted = request.schema.is_none() && !schema_hints(head).is_empty();
    // A RELAX NG schema that is given takes the place of the grammar, and is not applied to a large document.
    let relaxng_given = request.schema.is_some_and(crate::relaxng::is_schema_name);
    let explicit = match request.schema {
        Some(_) if relaxng_given => None,
        Some(schema) => Some(schema.to_owned()),
        None if hinted => None,
        None => implicit_schema(head_text),
    };
    let mut schemas = Recording::new(schemas);
    let loaded = (hinted || explicit.is_some())
        .then(|| load_schema_with(head, request.location, explicit.as_deref(), &mut schemas, request.options.xsd_version));
    let loaded = match loaded {
        Some(Ok(loaded)) => loaded,
        // With nothing to validate against, the text is still read, to see that it is well-formed.
        other => {
            let mut reader = PieceReader::new(&Limits::default(), limits.construct);
            let pushed = feed(pieces, read, progress, &mut |piece| {
                reader.push(piece, &mut Nothing).map_err(StreamStop::TooLong)?;
                if reader.open_elements() > limits.depth {
                    return Err(StreamStop::TooDeep(limits.depth));
                }
                Ok(())
            });
            if let Err(why) = pushed {
                return stopped(version, why);
            }
            let syntax = reader.finish(&mut Nothing);
            if syntax.iter().any(|d| d.severity() == Severity::Error) {
                return not_well_formed(request, syntax.into_iter().map(problem).collect());
            }
            let (diagnostic, note) = match other {
                Some(Err(why)) => (Diagnostic::new(Code::XsdSchemaUnavailable, root_name_span(head), vec![why.why.clone()]), Some(why.why)),
                _ if relaxng_given => {
                    let what = "The document against the RELAX NG schema given".to_owned();
                    let why = format!("RELAX NG is applied to documents of at most {} MiB", crate::analysis::MAX_ANALYSED_BYTES >> 20);
                    let note = format!("{what} is not checked: {why}");
                    (Diagnostic::new(Code::CvcNotChecked, 0..0, vec![what, why]), Some(note))
                }
                _ => (Diagnostic::new(Code::VcNoDtd, 0..0, Vec::new()), None),
            };
            let problems = std::iter::once(diagnostic).chain(syntax).map(problem).collect();
            return LargeValidation { note, ..result(version, Found { problems, ..Found::default() }, None) };
        }
    };
    let streamed = {
        let mut stream = XsdStream::new(&loaded.assembly.schema, head, limits);
        if let Err(why) = feed(pieces, read, progress, &mut |piece| stream.push(piece)) {
            return stopped(version, why);
        }
        stream.finish()
    };
    if !streamed.is_well_formed() {
        return not_well_formed(request, streamed.well_formedness.into_iter().map(problem).collect());
    }
    let found = streamed.found;
    let listed = found.diagnostics.len().saturating_add(found.notes.len());
    let listed_errors = found.diagnostics.iter().chain(found.notes.iter().map(|(d, _)| d)).filter(|d| d.severity() == Severity::Error).count();
    let placed = |(diagnostic, declared): (Diagnostic, Option<xmlcraft_validate::Declaration>)| ValidityProblem {
        diagnostic,
        file: None,
        declaration: schemas.place(&declared, &loaded.sources),
    };
    let declarations = found.declarations.into_iter().chain(std::iter::repeat(None));
    let mut problems: Vec<ValidityProblem> = found.diagnostics.into_iter().zip(declarations).map(placed).collect();
    problems.extend(streamed.well_formedness.into_iter().map(problem));
    problems.extend(loaded.problems.iter().map(|p| ValidityProblem {
        diagnostic: p.diagnostic.clone(),
        file: loaded.sources.get(p.source).cloned(),
        declaration: None,
    }));
    let notes = found.notes.into_iter().map(placed).collect();
    let more = found.problems.saturating_sub(listed);
    let more_errors = found.errors.saturating_sub(listed_errors);
    let schema_errors = loaded.problems.iter().filter(|p| p.diagnostic.severity() == Severity::Error).count();
    let version_read = loaded.assembly.schema.version;
    let grammar = LargeGrammar::Xsd { documents: loaded.sources.clone(), version: version_read };
    result(version, Found { problems, notes, more, more_errors, schema_errors }, Some(grammar))
}

/// The byte range of the name of the root element.
fn root_name_span(head: &SyntaxNode) -> std::ops::Range<usize> {
    head.children()
        .find(|c| c.kind() == SyntaxKind::Element)
        .and_then(|e| e.children().find(|c| c.kind() == SyntaxKind::StartTag))
        .and_then(|t| t.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name))
        .map(|t| usize::from(t.text_range().start())..usize::from(t.text_range().end()))
        .unwrap_or(0..0)
}

/// The line and column (from 1, columns in characters) of each of `offsets`, which are in ascending order, of the text `pieces`
/// gives: as `Buffer::position` counts them, without the text in memory. An offset past the end is the end.
pub fn places(pieces: &mut dyn TextPieces, offsets: &[usize]) -> Result<Vec<(usize, usize)>, String> {
    let mut out = Vec::with_capacity(offsets.len());
    let mut wanted = offsets.iter().copied().peekable();
    // Where the next character is, its line and column, and whether the one before was a carriage return.
    let (mut at, mut line, mut column, mut after_return) = (0usize, 1usize, 1usize, false);
    let mut piece = String::new();
    while wanted.peek().is_some() {
        piece.clear();
        if !pieces.read_into(&mut piece)? {
            break;
        }
        for c in piece.chars() {
            let next = at.saturating_add(c.len_utf8());
            while wanted.next_if(|&offset| offset < next).is_some() {
                // The line break is not part of the line: an offset on the `\n` of a `\r\n` is at the end of the line's text.
                let column = if c == '\n' && after_return { column.saturating_sub(1) } else { column };
                out.push((line, column));
            }
            at = next;
            after_return = c == '\r';
            if c == '\n' {
                line = line.saturating_add(1);
                column = 1;
            } else {
                column = column.saturating_add(1);
            }
        }
    }
    out.extend(wanted.map(|_| (line, column)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use xmlcraft_dtd::{LoadRequest, Loaded};
    use xmlcraft_xsd::{LoadRequest as SchemaRequest, Loaded as SchemaLoaded};

    use super::*;
    use crate::validation::validate;

    /// A text in pieces of `size` bytes or a little more.
    struct Small<'a>(&'a str, usize);

    impl TextPieces for Small<'_> {
        fn read_into(&mut self, into: &mut String) -> Result<bool, String> {
            if self.0.is_empty() {
                return Ok(false);
            }
            let mut end = self.1.min(self.0.len());
            while !self.0.is_char_boundary(end) {
                end += 1;
            }
            let (piece, rest) = self.0.split_at(end);
            into.push_str(piece);
            self.0 = rest;
            Ok(true)
        }
    }

    /// Schema documents and DTD files by the name they are asked for with.
    struct Files(HashMap<&'static str, String>);

    impl SubsetLoader for Files {
        fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
            let found = self.0.get(request.system).map(|text| Loaded { text: text.clone(), location: format!("mem:{}", request.system) });
            found.ok_or_else(|| "not there".to_owned())
        }
    }

    impl SchemaLoader for Files {
        fn load(&mut self, request: &SchemaRequest<'_>) -> Result<SchemaLoaded, String> {
            let wanted = request.location.unwrap_or_default();
            let found = self.0.get(wanted).map(|text| SchemaLoaded { text: text.clone(), location: format!("mem:{wanted}") });
            found.ok_or_else(|| format!("{wanted}: no such file"))
        }
    }

    fn files() -> Files {
        let xs = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
        let order = format!(
            "<xs:schema {xs}><xs:element name=\"order\"><xs:complexType><xs:sequence>\
             <xs:element name=\"id\" type=\"xs:int\" maxOccurs=\"unbounded\"/></xs:sequence></xs:complexType>\
             <xs:unique name=\"ids\"><xs:selector xpath=\"id\"/><xs:field xpath=\".\"/></xs:unique></xs:element></xs:schema>"
        );
        let broken = format!("<xs:schema {xs}><xs:element name=\"order\"/><xs:element name=\"x\" type=\"xs:notAType\"/></xs:schema>");
        let dtd = "<!ELEMENT r (a*)><!ELEMENT a (#PCDATA)><!ATTLIST a i ID #REQUIRED r IDREF #IMPLIED>".to_owned();
        Files(HashMap::from([("order.xsd", order), ("broken.xsd", broken), ("r.dtd", dtd)]))
    }

    fn request<'a>(text: &str, schema: Option<&'a str>) -> LargeRequest<'a> {
        LargeRequest {
            length: text.len() as u64,
            version: 1,
            location: "",
            invoice_rules: false,
            schema,
            list_syntax: true,
            options: ValidationOptions::default(),
        }
    }

    fn large(text: &str, schema: Option<&str>, size: usize) -> LargeValidation {
        check_large(&mut Small(text, size), &request(text, schema), &mut files(), &mut files(), &mut |_| true)
    }

    fn listed(v: &Validation) -> Vec<(Option<String>, usize, usize, &'static str)> {
        let mut out: Vec<_> =
            v.problems.iter().map(|p| (p.file.clone(), p.diagnostic.span.start, p.diagnostic.span.end, p.diagnostic.code.key())).collect();
        out.sort();
        out
    }

    fn named(body: &str) -> String {
        format!("<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"order.xsd\">\n{body}\n</order>")
    }

    #[test]
    fn a_document_read_in_pieces_has_the_verdict_and_the_problems_of_the_tree() {
        let documents = [
            "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a i=\"x\">t</a><a i=\"y\" r=\"x\"/></r>".to_owned(),
            "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a i=\"x\" r=\"none\"/><a i=\"x\"/><a/><b/>text</r>".to_owned(),
            "<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]>\n<r>\u{e9}<x y=\"1\"/></r>".to_owned(),
            "<!DOCTYPE r SYSTEM \"gone.dtd\">\n<r/>".to_owned(),
            named("<id>1</id><id>2</id>"),
            named("<id>one</id><id>2</id><id>2</id><other/>"),
            named("<id>1</id>").replace("order.xsd", "gone.xsd"),
            named("<id>1</id>").replace("order.xsd", "broken.xsd"),
            "<plain><a/></plain>".to_owned(),
            "<plain><a></plain>".to_owned(),
            "<!DOCTYPE r [<!ELEMENT r ANY>]><r><a></r>".to_owned(),
            named("<id>1</id><oops>"),
            String::new(),
            "no element here".to_owned(),
        ];
        for text in &documents {
            let tree = validate(text, 1, "", &mut files(), &mut files());
            for size in [1, 5, 4096] {
                let pieces = large(text, None, size).validation;
                assert_eq!(pieces.verdict, tree.verdict, "{text:?} in pieces of {size}: {:?} and {:?}", listed(&pieces), listed(&tree));
                if tree.verdict != Verdict::NotWellFormed {
                    assert_eq!(listed(&pieces), listed(&tree), "{text:?} in pieces of {size}");
                }
            }
        }
    }

    #[test]
    fn what_it_was_validated_against_is_said_and_schema_errors_are_counted_apart() {
        let checked = large(&named("<id>one</id>"), None, 64);
        let against = Some(LargeGrammar::Xsd { documents: vec!["mem:order.xsd".to_owned()], version: XsdVersion::V1_0 });
        assert_eq!((checked.grammar, checked.errors, checked.schema_errors, checked.note), (against, 1, 0, None));
        let broken = large(&named("").replace("order.xsd", "broken.xsd"), None, 64);
        assert!(broken.schema_errors > 0, "{:?}", listed(&broken.validation));
        assert_eq!(broken.validation.verdict, Verdict::Invalid);
        let gone = large(&named("").replace("order.xsd", "gone.xsd"), None, 64);
        assert!(gone.grammar.is_none() && gone.errors == 1 && gone.note.is_some_and(|n| n.contains("gone.xsd")));
        let dtd = large("<!DOCTYPE r SYSTEM \"r.dtd\"><r/>", None, 64);
        assert_eq!((dtd.grammar, dtd.errors), (Some(LargeGrammar::Dtd), 0));
        // A schema that is given is used instead of a DOCTYPE or a hint.
        let given = large("<!DOCTYPE order [<!ELEMENT order EMPTY>]><order><id>1</id></order>", Some("order.xsd"), 64);
        assert_eq!((given.validation.verdict, given.errors), (Verdict::Valid, 0), "{:?}", listed(&given.validation));
        let syntax = large("<a><b></a>", None, 64);
        assert!(syntax.grammar.is_none() && syntax.errors > 0 && !syntax.validation.problems.is_empty());
    }

    #[test]
    fn what_is_not_run_on_a_large_document_is_said_and_it_is_not_valid() {
        let rules = "<?xml-model href=\"rules.sch\" schematypens=\"http://purl.oclc.org/dsdl/schematron\"?>";
        let checked = large(&format!("{rules}\n{}", named("<id>1</id>")), None, 4096);
        assert_eq!((checked.validation.verdict, checked.errors), (Verdict::Invalid, 1), "{:?}", listed(&checked.validation));
        assert_eq!(listed(&checked.validation), [(None, 0, 0, Code::CvcNotChecked.key())]);
        // With no grammar the rules are all there is, and they are not run: that is what is said.
        let checked = large(&format!("{rules}\n<r/>"), None, 4096);
        assert_eq!((checked.validation.found, checked.errors), (1, 1), "{:?}", listed(&checked.validation));
        assert_eq!(listed(&checked.validation), [(None, 0, 0, Code::CvcNotChecked.key())]);
    }

    #[test]
    fn a_large_document_is_not_reported_valid_against_a_relax_ng_schema_that_was_not_applied() {
        let rnc = "<?xml-model href=\"order.rnc\"?>";
        let not_checked = [(None, 0, 0, Code::CvcNotChecked.key())];
        // Valid against its XML Schema, but it names a RELAX NG schema too.
        let checked = large(&format!("{rnc}\n{}", named("<id>1</id>")), None, 4096);
        assert_eq!((checked.validation.verdict, checked.errors), (Verdict::Invalid, 1), "{:?}", listed(&checked.validation));
        assert_eq!(listed(&checked.validation), not_checked);
        // With nothing else named, that is what is said (not that there is no grammar).
        let checked = large(&format!("{rnc}\n<r/>"), None, 4096);
        assert_eq!(listed(&checked.validation), not_checked);
        // A schema that is given, too.
        let checked = large(&named("<id>1</id>"), Some("order.RNG"), 4096);
        assert_eq!((checked.validation.verdict, checked.errors), (Verdict::Invalid, 1), "{:?}", listed(&checked.validation));
        assert_eq!(listed(&checked.validation), not_checked);
        assert!(checked.note.is_some_and(|n| n.contains("RELAX NG")));
    }

    #[test]
    fn progress_is_told_and_can_cancel() {
        let text = format!("<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]><r>{}</r>", "a".repeat(3 * PIECE_BYTES));
        let mut seen = Vec::new();
        let checked = check_large(&mut StrPieces(&text), &request(&text, None), &mut files(), &mut files(), &mut |done| {
            seen.push(done);
            true
        });
        assert_eq!(checked.validation.verdict, Verdict::Valid);
        assert!(seen.len() >= 3 && seen.is_sorted() && seen.last() == Some(&(text.len() as u64)), "{seen:?}");
        let mut calls = 0;
        let cancelled = check_large(&mut StrPieces(&text), &request(&text, None), &mut files(), &mut files(), &mut |_| {
            calls += 1;
            calls < 2
        });
        assert_eq!((cancelled.validation.verdict, calls), (Verdict::Skipped(Skipped::Cancelled), 2));
        assert!(cancelled.grammar.is_none() && cancelled.validation.problems.is_empty());
    }

    #[test]
    fn a_text_that_cannot_be_read_to_its_end_is_not_valid() {
        struct Fails(bool);
        impl TextPieces for Fails {
            fn read_into(&mut self, into: &mut String) -> Result<bool, String> {
                if std::mem::replace(&mut self.0, true) {
                    return Err("the disk is gone".to_owned());
                }
                into.push_str("<!DOCTYPE r [<!ELEMENT r ANY>]><r>");
                Ok(true)
            }
        }
        let checked = check_large(&mut Fails(false), &request("", None), &mut files(), &mut files(), &mut |_| true);
        assert_eq!((checked.validation.verdict, checked.grammar), (Verdict::Invalid, None));
        assert_eq!(listed(&checked.validation), [(None, 0, 0, Code::CvcNotChecked.key())]);
    }

    #[test]
    fn places_are_those_of_a_buffer() {
        let text = "a\u{e9}\r\n\u{65e5}b\n\n\r\r\nlast \u{1F600}x";
        let buffer = Buffer::from_text(text);
        let offsets: Vec<usize> = (0..=text.len() + 2).filter(|&o| o >= text.len() || text.is_char_boundary(o)).collect();
        let expected: Vec<(usize, usize)> = offsets
            .iter()
            .map(|&o| {
                let p = buffer.position(o);
                (p.line + 1, p.col + 1)
            })
            .collect();
        for size in [1, 2, 3, 7, 100] {
            assert_eq!(places(&mut Small(text, size), &offsets), Ok(expected.clone()), "pieces of {size}");
        }
    }
}
