#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! xmlcraft-xsd: XML Schema 1.0, and XSD 1.1 as far as it goes (see [`XsdVersion`]).
//!
//! - **Layer:** L3, no UI and no I/O, so it compiles for the web too.
//! - [`read`] reads one schema document into the model of [`model`]: the declarations and definitions as they are written, with where
//!   each was written, and the mistakes of the document reported (which elements and attributes may be where, the values of the
//!   attributes, which attributes may not be given together). It is total: whatever the text says it gives diagnostics and whatever
//!   could be read.
//! - [`dom`]: a document as a tree of elements with the namespaces resolved, which the reader works on and which other readers of XML
//!   (the schema inference) can use too.

mod build;
mod compile;
pub mod dom;
mod loader;
pub mod model;
mod reader;
mod resolving;
pub mod schema;
mod values;
mod versioning;
pub mod xdm;
pub mod xpath;

pub use build::overrides::standing_definitions;
pub use build::{Assembly, assemble, assemble_with};
pub use compile::{AllState, ContentModel, ModelState, Next, Symbol};
pub use loader::{
    Documents, LoadKind, LoadRequest, Loaded, LoadedDocument, MAX_DOCUMENTS, MAX_TOTAL_BYTES, NoLoader, SchemaLoader, SourcedDiagnostic, load,
    load_with,
};
pub use reader::{Read, XSD_NAMESPACE, read, read_with};
pub use resolving::ResolvingLoader;
pub use versioning::{VC_NAMESPACE, asked_for};
pub use xmlcraft_datatypes::{SimpleType, XsdVersion};
