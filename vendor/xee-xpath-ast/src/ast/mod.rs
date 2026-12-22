mod ast_core;

mod rename;
mod visitor;
mod xslt;

pub use ast_core::*;
pub use xslt::{rewrite_for_xslt, XsltFunctions, XsltRewrite};
pub(crate) use rename::unique_names;
