mod ast_ir;
pub mod markers;
// XmlCraft patch: xsl:include and xsl:import.
mod modules;
mod priority;
mod run;

pub use ast_ir::parse;
// XmlCraft patch: a compilation with instruction marks (see `markers`).
pub use ast_ir::parse_with_markers;
// XmlCraft patch: a stylesheet of several modules.
pub use ast_ir::compile_stylesheet;
pub use modules::{Loader, ModuleText, Stylesheet};
pub use run::evaluate;
