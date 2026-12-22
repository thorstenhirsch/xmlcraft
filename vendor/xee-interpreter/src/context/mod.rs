/// The static context is used during compile time. It is then used to
/// construct a dynamic context, which is used during runtime.
// XmlCraft patch: decimal formats.
mod decimal_format;
mod dynamic_context;
mod dynamic_context_builder;
mod static_context;
mod static_context_builder;
// XmlCraft patch: text resources.
mod text_resources;

pub use decimal_format::{digit_family_zero, family_digit, DecimalFormat, DecimalFormatError};
pub use dynamic_context::{DynamicContext, ResultDocument, Variables, MAX_MESSAGES, MAX_MESSAGE_BYTES, MAX_RESULT_DOCUMENTS};
pub use dynamic_context_builder::{DocumentsRef, DynamicContextBuilder};
pub use static_context::StaticContext;
pub use static_context_builder::StaticContextBuilder;
pub use text_resources::{TextResources, TextResourcesRef};
