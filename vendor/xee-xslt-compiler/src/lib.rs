mod ast_ir;
pub mod markers;
mod priority;
mod run;

pub use ast_ir::parse;
// XmlCraft patch: a compilation with instruction marks (see `markers`).
pub use ast_ir::parse_with_markers;
pub use run::evaluate;
