// XmlCraft patch: a stylesheet in several modules. `xsl:include` and `xsl:import` are followed through the embedder's loader, each
// declaration gets its import precedence (XSLT 3.0 §3.11), and the whole is compiled as one.

use xee_xslt_ast::{ast, parse_transform};

use crate::ast_ir::{module_error, parse_error};
use xee_interpreter::error;

/// The most modules one stylesheet is made of (a module included twice counts twice).
const MAX_MODULES: usize = 500;
/// The most bytes of module text in all.
const MAX_MODULE_BYTES: usize = 32 * 1024 * 1024;
/// The most includes and imports inside one another.
const MAX_MODULE_DEPTH: usize = 64;

/// The text of a module and where it was read from, which its own relative references are resolved against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleText {
    pub location: String,
    pub text: String,
}

/// What reads a module: the `href` as written and the location of the module that writes it.
pub type Loader<'a> = dyn FnMut(&str, &str) -> Result<ModuleText, String> + 'a;

pub(crate) struct Unit {
    pub location: String,
    pub text: String,
    pub transform: ast::Transform,
    /// Higher wins. Those of the modules this one's level imports are `lowest..precedence`.
    pub precedence: u32,
    pub lowest: u32,
    /// The locations of the modules that led here, and this one's: a module may not come again below itself.
    chain: Vec<String>,
}

/// A stylesheet read with all its modules.
pub struct Stylesheet {
    pub(crate) units: Vec<Unit>,
    /// (module, declaration): in ascending import precedence, an included module's declarations where it is included.
    pub(crate) order: Vec<(usize, usize)>,
}

struct Reading<'a, 'b> {
    load: &'a mut Loader<'b>,
    units: Vec<Unit>,
    order: Vec<(usize, usize)>,
    bytes: usize,
    precedence: u32,
}

impl Reading<'_, '_> {
    fn open(&mut self, location: String, text: String, chain: Vec<String>) -> error::SpannedResult<usize> {
        if self.units.len() >= MAX_MODULES {
            return Err(module_error("XTSE0165", format!("the stylesheet has more than {MAX_MODULES} modules")));
        }
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_MODULE_BYTES {
            return Err(module_error("XTSE0165", format!("the stylesheet's modules are more than {MAX_MODULE_BYTES} bytes")));
        }
        let transform = parse_transform(&text).map_err(|e| {
            let error = parse_error(&text, &e);
            if self.units.is_empty() {
                error
            } else {
                crate::ast_ir::in_module(error, &location)
            }
        })?;
        self.units.push(Unit { location, text, transform, precedence: 0, lowest: 0, chain });
        Ok(self.units.len().saturating_sub(1))
    }

    /// The module `href` names in module `from` (`code` when it names one that is already on the way to it).
    fn follow(&mut self, from: usize, href: &str, code: &str) -> error::SpannedResult<usize> {
        let (base, chain) = match self.units.get(from) {
            Some(unit) => (unit.location.clone(), unit.chain.clone()),
            None => (String::new(), Vec::new()),
        };
        if chain.len() >= MAX_MODULE_DEPTH {
            return Err(module_error("XTSE0165", format!("modules are included or imported more than {MAX_MODULE_DEPTH} deep")));
        }
        let module = (self.load)(href, &base).map_err(|why| module_error("XTSE0165", format!("the module '{href}' cannot be read: {why}")))?;
        if chain.contains(&module.location) {
            return Err(module_error(code, format!("the module '{href}' includes or imports itself")));
        }
        let mut chain = chain;
        chain.push(module.location.clone());
        self.open(module.location, module.text, chain)
    }

    /// The declarations of one level: module `unit` and what it includes. Its imports are collected.
    fn gather(
        &mut self,
        unit: usize,
        items: &mut Vec<(usize, usize)>,
        imports: &mut Vec<(usize, String)>,
        members: &mut Vec<usize>,
    ) -> error::SpannedResult<()> {
        members.push(unit);
        let count = self.units.get(unit).map_or(0, |u| u.transform.declarations.len());
        for i in 0..count {
            let (include, import) = match self.units.get(unit).and_then(|u| u.transform.declarations.get(i)) {
                Some(ast::Declaration::Include(include)) => (Some(include.href.to_string()), None),
                Some(ast::Declaration::Import(import)) => (None, Some(import.href.to_string())),
                _ => (None, None),
            };
            if let Some(href) = include {
                let included = self.follow(unit, &href, "XTSE0180")?;
                self.gather(included, items, imports, members)?;
            } else if let Some(href) = import {
                imports.push((unit, href));
            } else {
                items.push((unit, i));
            }
        }
        Ok(())
    }

    /// Number module `unit`'s level after the levels it imports (the import tree in post-order).
    fn level(&mut self, unit: usize) -> error::SpannedResult<()> {
        let (mut items, mut imports, mut members) = (Vec::new(), Vec::new(), Vec::new());
        self.gather(unit, &mut items, &mut imports, &mut members)?;
        let lowest = self.precedence;
        for (from, href) in imports {
            let imported = self.follow(from, &href, "XTSE0210")?;
            self.level(imported)?;
        }
        let precedence = self.precedence;
        self.precedence = self.precedence.saturating_add(1);
        for member in members {
            if let Some(u) = self.units.get_mut(member) {
                u.precedence = precedence;
                u.lowest = lowest;
            }
        }
        self.order.append(&mut items);
        Ok(())
    }
}

impl Stylesheet {
    /// Read the stylesheet `text` found at `location` (empty when it has none) and every module it includes or imports.
    pub fn load(text: &str, location: &str, load: &mut Loader<'_>) -> error::SpannedResult<Stylesheet> {
        // (Precedence 0 is the built-in rules'.)
        let mut reading = Reading { load, units: Vec::new(), order: Vec::new(), bytes: 0, precedence: 1 };
        let chain = if location.is_empty() { Vec::new() } else { vec![location.to_string()] };
        let main = reading.open(location.to_string(), text.to_string(), chain)?;
        reading.level(main)?;
        Ok(Stylesheet { units: reading.units, order: reading.order })
    }

    /// XmlCraft patch: the modules in the order they were read, the main one first: location and text.
    pub fn units(&self) -> Vec<(&str, &str)> {
        self.units.iter().map(|u| (u.location.as_str(), u.text.as_str())).collect()
    }

    /// XmlCraft patch: what to add to an offset in the text of each of [`Stylesheet::units`] so that the offsets of the marks of
    /// all modules are different (see [`crate::markers`]); the main module's is 0.
    pub fn mark_bases(&self) -> Vec<usize> {
        let mut at = 0usize;
        self.units
            .iter()
            .map(|u| {
                let base = at;
                at = at.saturating_add(u.text.len()).saturating_add(1);
                base
            })
            .collect()
    }

    /// XmlCraft patch: the offset the marks of the built-in template rules start at, past every module's.
    pub fn built_in_base(&self) -> usize {
        self.units.iter().fold(0usize, |at, u| at.saturating_add(u.text.len()).saturating_add(1))
    }

    /// The modules in ascending import precedence (the main one has the highest): location, text and precedence.
    pub fn modules(&self) -> Vec<(&str, &str, u32)> {
        let mut units: Vec<&Unit> = self.units.iter().collect();
        units.sort_by_key(|u| u.precedence);
        units.into_iter().map(|u| (u.location.as_str(), u.text.as_str(), u.precedence)).collect()
    }
}
