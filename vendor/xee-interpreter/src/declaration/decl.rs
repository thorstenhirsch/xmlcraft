use crate::{function, pattern::ModeLookup};

#[derive(Debug)]
pub struct Declarations {
    pub mode_lookup: ModeLookup<function::InlineFunctionId>,
    // XmlCraft patch: patterns the XSLT run-time helpers match against, by number.
    pub patterns: Vec<xee_xpath_ast::Pattern<function::InlineFunctionId>>,
}

impl Declarations {
    pub(crate) fn new() -> Self {
        Self {
            mode_lookup: ModeLookup::new(),
            patterns: Vec::new(),
        }
    }
}
