//! The problems a validator finds, and what it keeps of a document to find them. A document validated from a syntax tree is bounded in
//! size and keeps everything; one read in pieces must not grow with its length, and what is left out for that is said, never passed over.

use std::ops::Range;

use xmlcraft_syntax::{Code, Diagnostic, Severity};

use crate::declaration::Declaration;

/// What an entry of a table costs besides its text.
pub(crate) const ENTRY_BYTES: usize = 64;

/// What validating found, when not all of it was kept.
#[derive(Debug, Default)]
pub struct Findings {
    /// The problems, the first ones in the order of the text when there were more than are listed.
    pub diagnostics: Vec<Diagnostic>,
    /// For each of `diagnostics`, where the rule it is about is declared.
    pub declarations: Vec<Option<Declaration>>,
    /// Problems that say that something as a whole was not checked (each is said once or a few times): never left out.
    pub notes: Vec<(Diagnostic, Option<Declaration>)>,
    /// How many problems were found, kept or not (the notes included).
    pub problems: usize,
    /// How many of them are errors.
    pub errors: usize,
}

impl Findings {
    /// All that was kept: the problems, then the notes.
    pub(crate) fn into_lists(mut self) -> (Vec<Diagnostic>, Vec<Option<Declaration>>) {
        for (diagnostic, declared) in self.notes {
            self.diagnostics.push(diagnostic);
            self.declarations.push(declared);
        }
        (self.diagnostics, self.declarations)
    }
}

/// The findings of a validator, and how much it may keep.
pub(crate) struct Tally {
    found: Findings,
    /// The most problems listed (all, by default).
    pub(crate) listed: usize,
    /// The bytes of keys, IDs and references that may be kept, and that are.
    pub(crate) tables: usize,
    used: usize,
    full: bool,
    /// The entity whose text is being read, which the problems found in it name.
    pub(crate) within: Option<String>,
}

impl Default for Tally {
    fn default() -> Self {
        Self { found: Findings::default(), listed: usize::MAX, tables: usize::MAX, used: 0, full: false, within: None }
    }
}

impl Tally {
    fn counted(&mut self, code: Code, range: Range<usize>, args: &[&str]) -> Diagnostic {
        let mut diagnostic = Diagnostic::new(code, range, args.iter().map(|a| (*a).to_owned()).collect());
        diagnostic.within = self.within.clone();
        self.found.problems = self.found.problems.saturating_add(1);
        if diagnostic.severity() == Severity::Error {
            self.found.errors = self.found.errors.saturating_add(1);
        }
        diagnostic
    }

    /// A problem, with where the rule it is about is declared.
    pub(crate) fn report(&mut self, code: Code, range: Range<usize>, args: &[&str], declared: Option<Declaration>) {
        let diagnostic = self.counted(code, range, args);
        self.found.diagnostics.push(diagnostic);
        self.found.declarations.push(declared);
        if self.found.diagnostics.len() >= self.listed.saturating_mul(2) {
            self.keep_the_first();
        }
    }

    /// A problem that says something as a whole was not checked: it is not left out of a list that is too long. Say each only once.
    pub(crate) fn note(&mut self, code: Code, range: Range<usize>, args: &[&str], declared: Option<Declaration>) {
        if self.listed == usize::MAX {
            return self.report(code, range, args, declared);
        }
        let diagnostic = self.counted(code, range, args);
        self.found.notes.push((diagnostic, declared));
    }

    /// Count errors that are not kept at all.
    pub(crate) fn left_out(&mut self, errors: usize) {
        self.found.problems = self.found.problems.saturating_add(errors);
        self.found.errors = self.found.errors.saturating_add(errors);
    }

    /// Drop all but the first problems in the order of the text.
    fn keep_the_first(&mut self) {
        let found = &mut self.found;
        let mut all: Vec<(Diagnostic, Option<Declaration>)> = found.diagnostics.drain(..).zip(found.declarations.drain(..)).collect();
        // (Stable: problems at one place stay in the order they were found.)
        all.sort_by_key(|(d, _)| (d.span.start, d.span.end));
        all.truncate(self.listed);
        (found.diagnostics, found.declarations) = all.into_iter().unzip();
    }

    /// Room in the tables for `bytes` more, which is then taken. `Err(true)` the first time there is none.
    pub(crate) fn keep(&mut self, bytes: usize) -> Result<(), bool> {
        let used = self.used.saturating_add(bytes);
        if used > self.tables {
            return Err(!std::mem::replace(&mut self.full, true));
        }
        self.used = used;
        Ok(())
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        self.used = self.used.saturating_sub(bytes);
    }

    pub(crate) fn finish(mut self) -> Findings {
        if self.found.diagnostics.len() > self.listed {
            self.keep_the_first();
        }
        self.found
    }
}
