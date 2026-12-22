#![allow(dead_code)]

#[macro_use]
extern crate num_derive;

pub mod atomic;
pub mod context;
pub mod declaration;
pub mod error;
pub mod function;
pub mod interpreter;
// XmlCraft patch: public, for `library::hidden_xquery::set_xquery_host`.
pub mod library;
pub mod occurrence;
pub mod pattern;
pub mod sequence;
pub mod span;
pub mod stack;
pub mod string;
// XmlCraft patch: typed values of nodes for XML Schema 1.1 assertions, and limits on what one run may build.
pub mod limits;
mod merge_sort;
pub mod typed;
// XmlCraft patch (#216): regular expressions run by linear-time automata.
pub mod xpath_regex;
pub mod xml;

pub use xee_name::{Name, Namespaces, VariableNames};
