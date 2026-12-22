use ahash::{HashMap, HashMapExt};

use xee_xpath_ast::Pattern;

use crate::function;

use super::pattern_lookup::PatternLookup;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModeId(usize);

impl ModeId {
    pub fn new(id: usize) -> Self {
        ModeId(id)
    }

    pub fn get(&self) -> usize {
        self.0
    }
}

#[derive(Debug, Default)]
pub struct ModeLookup<V: Clone> {
    pub(crate) modes: HashMap<ModeId, PatternLookup<V>>,
}

impl<V: Clone> ModeLookup<V> {
    pub(crate) fn new() -> Self {
        Self {
            modes: HashMap::new(),
        }
    }

    // XmlCraft patch: the first rule of the mode at or after place `start` that `matches`, with its place.
    pub(crate) fn lookup(
        &self,
        mode: ModeId,
        start: usize,
        mut matches: impl FnMut(&Pattern<function::InlineFunctionId>, &V) -> bool,
    ) -> Option<(usize, &V)> {
        let pattern_lookup = self.modes.get(&mode)?;
        pattern_lookup.lookup(start, &mut matches)
    }

    /// The rule at place `index` of the mode.
    pub(crate) fn get(&self, mode: ModeId, index: usize) -> Option<&V> {
        self.modes.get(&mode)?.get(index)
    }

    pub fn add_rules(
        &mut self,
        mode: ModeId,
        rules: Vec<(Pattern<function::InlineFunctionId>, V)>,
    ) {
        let pattern_lookup = self.modes.entry(mode).or_insert_with(PatternLookup::new);

        pattern_lookup.add_rules(rules);
    }
}

impl ModeLookup<function::InlineFunctionId> {
    /// XmlCraft patch: the functions the template rules of every mode run (each a template's body), each once and in ascending
    /// order, as indexes into `Program::functions`. Read-only, for XmlCraft's XSLT profiler and debugger, which tell a template's
    /// frame from the others by it.
    pub fn rule_functions(&self) -> Vec<usize> {
        let mut functions: Vec<usize> = self
            .modes
            .values()
            .flat_map(|lookup| lookup.patterns.iter().map(|(_, function)| function.0))
            .collect();
        functions.sort_unstable();
        functions.dedup();
        functions
    }
}
