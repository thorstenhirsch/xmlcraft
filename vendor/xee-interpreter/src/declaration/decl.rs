use crate::{function, pattern::ModeLookup};

#[derive(Debug)]
pub struct Declarations {
    pub mode_lookup: ModeLookup<function::InlineFunctionId>,
    // XmlCraft patch: patterns the XSLT run-time helpers match against, by number.
    pub patterns: Vec<xee_xpath_ast::Pattern<function::InlineFunctionId>>,
    // XmlCraft patch: for each template rule's function, the import precedence of its module and the lowest of those its level
    // imports.
    pub rule_precedence: ahash::HashMap<function::InlineFunctionId, (u32, u32)>,
}

impl Declarations {
    pub(crate) fn new() -> Self {
        Self {
            mode_lookup: ModeLookup::new(),
            patterns: Vec::new(),
            rule_precedence: Default::default(),
        }
    }
}
