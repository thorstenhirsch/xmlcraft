#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! xmlcraft-schema-view: content-model diagrams and documentation of XML Schemas.
//!
//! - **Layer:** L4, no UI and no I/O, so it compiles for the web.
//! - [`SchemaSet`] indexes the named components of the documents of a schema (as `xmlcraft_xsd::load` gives them).
//! - [`build`] makes a [`Diagram`] of some of them: elements, attributes, compositors, groups, wildcards and types, with their
//!   occurrences, types, facets, documentation and places. It is lazy and bounded ([`ViewState`]): recursive types are the normal
//!   case and nothing is expanded without end.
//! - [`info`] says what a schema says about one element, attribute or type, for an information pane.
//! - [`layout::layout`] places the boxes from left to right and [`svg::to_svg`] draws them.
//! - [`documentation`] writes one HTML file about a whole schema.

mod build;
mod doc;
mod facets;
pub mod layout;
mod model;
mod set;
pub mod svg;
pub mod text;

pub use build::info::{AttributeAnswer, AttributeInfo, Facet, Info, TypeStep, attribute_info, attribute_written_at, info};
pub use build::{MAX_LEVELS, MAX_NODES, ViewState, build, default_roots, reveal, root_key};
pub use doc::{DocOptions, Documentation, documentation};
pub use model::{Diagram, Expansion, Flags, Node, NodeKind, Place};
pub use set::{Component, ComponentId, ComponentKind, DocumentInfo, MAX_COMPONENTS, SchemaSet, Space, documentation_of};
