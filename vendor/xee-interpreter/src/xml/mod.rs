/// XML integration.
mod fixup;
mod document_order;
mod base;
mod document;
pub(crate) mod kind_test;
mod step;
mod white_space;

pub(crate) use document_order::DocumentOrderAccess;
pub(crate) use base::BaseUriResolver;
pub use document::{Document, DocumentHandle, Documents, DocumentsError};
pub(crate) use kind_test::kind_test;
pub(crate) use step::resolve_step;
pub use step::Step;
pub use fixup::undeclare_default_namespaces;
pub use white_space::keep_white_space;
