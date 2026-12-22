//! Validating a document against a schema as it is read in pieces, with no syntax tree. The validator is the one that walks a tree
//! (and is fed the same way); what is kept grows with how deep the document nests, and with its keys and IDs, which are bounded.

use std::ops::Range;

use xmlcraft_syntax::{Diagnostic, Limits, PieceReader, PieceTooLong, Severity, SyntaxKind, SyntaxNode};
use xmlcraft_xsd::schema::Schema;

use crate::stream_events::{Assembler, Content};
use crate::xsd_document::unparsed_entities;
use crate::xsd_feed::{Feeder, Written};
use crate::xsd_validator::{XsdFound, XsdLimits, XsdValidator};

/// What validating a document read in pieces keeps and allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamLimits {
    /// What the validator keeps.
    pub xsd: XsdLimits,
    /// The longest single construct that is read (a tag, a comment, a CDATA section, a DOCTYPE).
    pub construct: usize,
    /// The most elements open at once.
    pub depth: usize,
}

/// The problems listed of a document read in pieces.
pub const STREAM_PROBLEMS: usize = 10_000;

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            xsd: XsdLimits { problems: STREAM_PROBLEMS, tables: 256 << 20, text: 64 << 20, ..XsdLimits::default() },
            construct: 64 << 20,
            depth: 100_000,
        }
    }
}

/// Why reading in pieces stopped before the end of the document: nothing after that was checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamStop {
    /// A construct is longer than [`StreamLimits::construct`].
    TooLong(PieceTooLong),
    /// More than [`StreamLimits::depth`] elements are open at once.
    TooDeep(usize),
}

impl std::fmt::Display for StreamStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamStop::TooLong(e) => e.fmt(f),
            StreamStop::TooDeep(max) => write!(f, "more than {max} elements are open at once"),
        }
    }
}

impl std::error::Error for StreamStop {}

/// The elements of a document fed to the XSD validator.
struct Feed<'s> {
    feeder: Feeder<'s>,
    /// The document is not well-formed: it is not validated.
    broken: bool,
}

impl Content for Feed<'_> {
    fn start_element(&mut self, name: &str, name_range: Range<usize>, attributes: &[Written<'_>]) {
        if !self.broken {
            self.feeder.start_element(name, name_range, attributes);
        }
    }

    fn end_element(&mut self, close: Range<usize>) {
        if !self.broken {
            self.feeder.end_element(close);
        }
    }

    fn text(&mut self, kind: SyntaxKind, written: &str, range: Range<usize>) {
        if self.broken {
            return;
        }
        match kind {
            SyntaxKind::CharRef => self.feeder.char_reference(written, range),
            SyntaxKind::EntityRef => self.feeder.entity_reference(written, range),
            _ => self.feeder.text(written, range),
        }
    }

    fn cdata(&mut self, written: &str, range: Range<usize>) {
        if !self.broken {
            self.feeder.cdata(written, range);
        }
    }

    fn other(&mut self, _range: Range<usize>) {}
}

/// What came of reading a document in pieces.
#[derive(Debug, Default)]
pub struct Streamed {
    /// The problems of the syntax (the first ones only: a parser keeps no more than it lists).
    pub well_formedness: Vec<Diagnostic>,
    /// What the validation found; nothing for a document that is not well-formed, which is not validated.
    pub found: XsdFound,
}

impl Streamed {
    pub fn is_well_formed(&self) -> bool {
        self.well_formedness.iter().all(|d| d.severity() != Severity::Error)
    }
}

/// A document validated against a schema as its pieces are given. It belongs to the thread that made it (the budget of the XPath
/// expressions of the schema is the thread's).
pub struct XsdStream<'s> {
    reader: PieceReader,
    events: Assembler<Feed<'s>>,
    limits: StreamLimits,
    _run: xmlcraft_xsd::xdm::Run,
}

impl<'s> XsdStream<'s> {
    /// A validation against `schema` of the document whose head (up to the end of its root element's start tag) `head` is.
    pub fn new(schema: &'s Schema, head: &SyntaxNode, limits: StreamLimits) -> Self {
        let run = xmlcraft_xsd::xdm::begin_run();
        let mut validator = XsdValidator::new(schema);
        validator.set_limits(limits.xsd);
        if schema.version == xmlcraft_datatypes::XsdVersion::V1_1 {
            validator.set_unparsed_entities(unparsed_entities(head));
        }
        Self {
            reader: PieceReader::new(&Limits::default(), limits.construct),
            events: Assembler::new(Feed { feeder: Feeder::new(validator), broken: false }),
            limits,
            _run: run,
        }
    }

    /// Give the next piece of the document.
    pub fn push(&mut self, piece: &str) -> Result<(), StreamStop> {
        self.reader.push(piece, &mut self.events).map_err(StreamStop::TooLong)?;
        if self.reader.open_elements() > self.limits.depth {
            return Err(StreamStop::TooDeep(self.limits.depth));
        }
        if !self.events.content.broken && self.reader.diagnostics().iter().any(|d| d.severity() == Severity::Error) {
            self.events.content.broken = true;
        }
        Ok(())
    }

    /// Whether the document is not well-formed, as far as it has been read.
    pub fn is_broken(&self) -> bool {
        self.events.content.broken
    }

    /// The end of the document.
    pub fn finish(mut self) -> Streamed {
        let well_formedness = self.reader.finish(&mut self.events);
        let broken = well_formedness.iter().any(|d| d.severity() == Severity::Error);
        let found = if broken { XsdFound::default() } else { self.events.content.feeder.validator.finish_counted() };
        Streamed { well_formedness, found }
    }
}
