//! Validating a document against its DTD as it is read in pieces, with no syntax tree of it: what [`crate::check`] does to a tree, with
//! the same validator and the same checks of entity references and namespaces. The DTD is read from the head of the document (up to
//! the end of its root element's start tag).

use std::ops::Range;

use xmlcraft_dtd::{Compiled, DtdDiagnostic, NamespaceCheck, Parsed, References, SubsetLoader, compile, doctype_parts, is_standalone, read_doctype};
use xmlcraft_syntax::{Severity, SyntaxKind, SyntaxNode};

use crate::check::Problems;
use crate::declaration::Declaration;
use crate::document::{Limits, Walker};
use crate::stream_events::{Content, Pieces};
use crate::validator::Attribute;
use crate::xsd_feed::Written;
use crate::xsd_stream::{StreamLimits, StreamStop};

/// The DTD of a document that is read in pieces.
pub struct StreamDtd {
    parsed: Parsed,
    compiled: Compiled,
    /// Where the internal subset is in the document: the problems of the syntax there are the DTD reader's to report.
    subset: Option<Range<usize>>,
}

impl StreamDtd {
    /// Read the DTD of a document from its head (`head` is the syntax tree of `head_text`); `loader` reads its external parts. `None`
    /// when the document has no DOCTYPE.
    pub fn read(head: &SyntaxNode, head_text: &str, location: &str, loader: &mut dyn SubsetLoader) -> Option<Self> {
        let subset = doctype_parts(head)?.subset;
        let (parsed, root_name) = read_doctype(head, head_text, location, loader)?;
        let compiled = compile(&parsed.dtd, root_name.as_deref());
        Some(Self { parsed, compiled, subset })
    }

    /// Where the external texts of the DTD were read from (see [`Problems::sources`]).
    pub fn sources(&self) -> &[String] {
        &self.parsed.sources
    }
}

struct Feed<'a> {
    walker: Walker<'a>,
    references: References<'a>,
    namespaces: Option<NamespaceCheck<'a>>,
    /// The problems with the namespaces, kept as far as they are listed.
    namespace_problems: Vec<DtdDiagnostic>,
    /// The most of them that are kept.
    listed: usize,
    /// The document is not well-formed: it is not validated.
    broken: bool,
}

impl Content for Feed<'_> {
    fn start_element(&mut self, name: &str, name_range: Range<usize>, attributes: &[Written<'_>]) {
        if let Some(namespaces) = &mut self.namespaces {
            let declared: Vec<(&str, &str, Range<usize>)> = attributes
                .iter()
                // (The name of an attribute is where its range starts.)
                .map(|a| (a.name, a.inner, a.range.start..a.range.start.saturating_add(a.name.len())))
                .collect();
            let found = namespaces.start_element(name, &declared);
            if !found.is_empty() {
                self.broken = true;
                let room = self.listed.saturating_sub(self.namespace_problems.len());
                self.namespace_problems.extend(found.into_iter().take(room));
            }
        }
        if !self.broken {
            let attributes: Vec<Attribute<'_>> =
                attributes.iter().map(|a| Attribute { name: a.name, value: a.inner, range: a.range.clone() }).collect();
            self.walker.outer_start(name, name_range, &attributes);
        }
    }

    fn end_element(&mut self, close: Range<usize>) {
        if let Some(namespaces) = &mut self.namespaces {
            namespaces.end_element();
        }
        if !self.broken {
            self.walker.outer_end(close);
        }
    }

    fn text(&mut self, kind: SyntaxKind, written: &str, range: Range<usize>) {
        if !self.broken {
            self.walker.outer_text(kind, written, range);
        }
    }

    fn cdata(&mut self, _written: &str, range: Range<usize>) {
        if !self.broken {
            self.walker.outer_cdata(range);
        }
    }

    fn other(&mut self, range: Range<usize>) {
        if !self.broken {
            self.walker.outer_other(range);
        }
    }

    fn reference(&mut self, name: &str, in_attribute: bool, range: Range<usize>) {
        self.references.reference(name, in_attribute, range);
        // What an external entity holds was read just now: the walker is told it before it comes to the reference.
        self.references.take_texts().into_iter().for_each(|entity| self.walker.add_external(entity));
    }

    fn not_well_formed(&mut self) {
        self.broken = true;
    }
}

/// What came of reading a document in pieces against its DTD.
pub struct StreamedDtd {
    /// As [`crate::check`] gives them for a tree, the lists no longer than is listed.
    pub problems: Problems,
    /// How many validity problems were found, listed or not.
    pub found: usize,
    /// How many of them are errors.
    pub errors: usize,
}

/// A document validated against its DTD as its pieces are given.
pub struct DtdStream<'a> {
    pieces: Pieces<Feed<'a>>,
    dtd: &'a StreamDtd,
    listed: usize,
}

impl<'a> DtdStream<'a> {
    /// A validation against `dtd` of the document whose head `head` is. `loader` reads the external entities the document refers to
    /// in its text; `entities` says what may be spent on them.
    pub fn new(
        dtd: &'a StreamDtd,
        head: &SyntaxNode,
        location: &'a str,
        loader: &'a mut dyn SubsetLoader,
        limits: StreamLimits,
        entities: &Limits,
    ) -> Self {
        let mut walker = Walker::new(&dtd.compiled.grammar, is_standalone(head), entities);
        walker.validator_mut().set_limits(limits.xsd.problems, limits.xsd.tables);
        let feed = Feed {
            walker,
            references: References::new(head, &dtd.parsed.dtd, location, loader),
            namespaces: xmlcraft_dtd::namespaces_need_grammar(&dtd.parsed.dtd).then(|| NamespaceCheck::new(&dtd.compiled.grammar)),
            namespace_problems: Vec::new(),
            listed: limits.xsd.problems,
            broken: false,
        };
        Self { pieces: Pieces::new(feed, limits.construct, limits.depth), dtd, listed: limits.xsd.problems }
    }

    /// Give the next piece of the document.
    pub fn push(&mut self, piece: &str) -> Result<(), StreamStop> {
        self.pieces.push(piece)
    }

    /// Whether the document is not well-formed, as far as it has been read.
    pub fn is_broken(&self) -> bool {
        self.pieces.is_broken()
    }

    /// The end of the document.
    pub fn finish(self) -> StreamedDtd {
        let (feed, syntax) = self.pieces.finish();
        let dtd = self.dtd;
        let in_document = |diagnostic| DtdDiagnostic { source: 0, diagnostic };
        let inside = |span: &Range<usize>| dtd.subset.as_ref().is_some_and(|s| span.start >= s.start && span.end <= s.end);
        let mut all: Vec<DtdDiagnostic> = syntax.into_iter().filter(|d| !inside(&d.span)).map(in_document).collect();
        all.extend(feed.references.finish());
        all.extend(feed.namespace_problems);
        all.extend(dtd.parsed.diagnostics.iter().cloned());
        all.sort_by_key(|d| (d.source, d.diagnostic.span.start, d.diagnostic.span.end));
        // The reader finds validity constraints too.
        let (validity, well_formedness): (Vec<DtdDiagnostic>, Vec<DtdDiagnostic>) = all.into_iter().partition(|p| p.diagnostic.code.is_validity());
        let sources = dtd.parsed.sources.clone();
        if well_formedness.iter().any(|p| p.diagnostic.severity() == Severity::Error) {
            let problems = Problems { well_formedness, validity: Vec::new(), declarations: Vec::new(), sources };
            return StreamedDtd { problems, found: 0, errors: 0 };
        }
        let mut validity: Vec<(DtdDiagnostic, Option<Declaration>)> = validity.into_iter().map(|d| (d, None)).collect();
        validity.extend(dtd.compiled.diagnostics.iter().cloned().map(|d| (d, None)));
        let mut found = validity.len();
        let mut errors = validity.iter().filter(|(d, _)| d.diagnostic.severity() == Severity::Error).count();
        let walked = feed.walker.finish();
        found = found.saturating_add(walked.problems);
        errors = errors.saturating_add(walked.errors);
        validity.extend(walked.diagnostics.into_iter().map(in_document).zip(walked.declarations));
        // What is past the most that are listed is left out; what says that something was not checked never is.
        validity.sort_by_key(|(d, _)| (d.source, d.diagnostic.span.start, d.diagnostic.span.end));
        validity.truncate(self.listed);
        validity.extend(walked.notes.into_iter().map(|(d, declared)| (in_document(d), declared)));
        validity.sort_by_key(|(d, _)| (d.source, d.diagnostic.span.start, d.diagnostic.span.end));
        let (validity, declarations) = validity.into_iter().unzip();
        StreamedDtd { problems: Problems { well_formedness, validity, declarations, sources }, found, errors }
    }
}
