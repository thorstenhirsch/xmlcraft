//! The files a stylesheet names (`xsl:include`, `xsl:import`, `document()`, `unparsed-text()`): read through what the embedder
//! gives ([`XsltFiles`]), or not at all. XML files are read in the encoding they say they have.

use std::rc::Rc;
use std::sync::Arc;

use xee_interpreter::context::{TextResources, TextResourcesRef};

use crate::xslt_output::Declared;

/// A file a stylesheet names, as it was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XsltFile {
    /// Where it was found: it is known by this, and the relative references it writes are resolved against it.
    pub location: String,
    pub bytes: Vec<u8>,
}

/// Reads the files a stylesheet names. The engine reads nothing itself.
pub trait XsltFiles: Send + Sync {
    /// The file `href` names, as the module or document at `base` writes it (`base` is empty when that has no location), or why
    /// it cannot be read.
    fn read(&self, href: &str, base: &str) -> Result<XsltFile, String>;
}

/// Where a stylesheet and its document are, and what reads the files they name.
#[derive(Clone, Default)]
pub struct Sources {
    /// The stylesheet's location (empty: it has none).
    pub stylesheet: String,
    /// The document's location (empty: it has none).
    pub document: String,
    /// `None`: no other file is read.
    pub files: Option<Arc<dyn XsltFiles>>,
}

impl std::fmt::Debug for Sources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sources")
            .field("stylesheet", &self.stylesheet)
            .field("document", &self.document)
            .field("files", &self.files.is_some())
            .finish()
    }
}

impl Sources {
    pub(crate) fn read(&self, href: &str, base: &str) -> Result<XsltFile, String> {
        match &self.files {
            Some(files) => files.read(href, base),
            None => Err("no other files are read here".to_owned()),
        }
    }

    /// The location and text of the XML file `href` names.
    pub(crate) fn xml(&self, href: &str, base: &str) -> Result<(String, String), String> {
        let file = self.read(href, base)?;
        let detected = xmlcraft_text::encoding::sniff(&file.bytes);
        let decoded = xmlcraft_text::encoding::decode(&file.bytes, &detected);
        if decoded.lossy {
            return Err(format!("{} cannot be read in its encoding", file.location));
        }
        Ok((file.location, decoded.text))
    }
}

/// What a running stylesheet reads through: `document()` and `unparsed-text()`.
struct RunFiles {
    sources: Sources,
    /// The source document's root: what it names is relative to its location.
    source: xot::Node,
    /// A document read is prepared as the source document is (`xsl:strip-space`).
    declared: Declared,
}

impl TextResources for RunFiles {
    fn read(&self, href: &str) -> Result<Vec<u8>, String> {
        self.sources.read(href, &self.sources.stylesheet).map(|f| f.bytes)
    }

    fn document(&self, href: &str, base: &str) -> Result<(String, String), String> {
        let (location, text) = self.sources.xml(href, base)?;
        Ok((location, crate::without_doctype(&text)))
    }

    fn prepare(&self, xot: &mut xot::Xot, root: xot::Node) {
        self.declared.strip(xot, root);
    }

    fn location(&self, root: xot::Node) -> Option<String> {
        (root == self.source && !self.sources.document.is_empty()).then(|| self.sources.document.clone())
    }
}

/// The reader of a run over the source document `source`.
pub(crate) fn run_files(sources: &Sources, source: xot::Node, declared: &Declared) -> TextResourcesRef {
    TextResourcesRef(Rc::new(RunFiles { sources: sources.clone(), source, declared: declared.clone() }))
}
