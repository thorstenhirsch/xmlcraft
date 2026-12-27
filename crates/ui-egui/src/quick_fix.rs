//! Quick fixes in the window: the Fix button of a problem in the Problems panel, and Edit ▸ Quick Fix, which puts right the problem at
//! the caret, or asks which way in a small menu there when there is more than one. The fixes themselves are
//! `xmlcraft_engine::quickfix` (the syntax) and `xmlcraft_engine::validity_fix` (what a DTD or a schema finds): the first are worked
//! out once per version of the text, the second for a problem when it is asked about.

use std::collections::{BTreeMap, BTreeSet};

use xmlcraft_engine::language::Language;
use xmlcraft_engine::quickfix::{QuickFix, quick_fixes_for};
use xmlcraft_engine::validity_fix::{OwnedRules, ValidityFixer};

use crate::XmlCraftApp;
use crate::completion::{Completion, Item};
use crate::documents::DocView;
use crate::i18n::{fmt, tl};

/// Where a problem starts and its code: two problems can start at the same place.
type Key = (usize, &'static str);
/// What the fixes were worked out from: the text, the validation of it, and the grammar.
type Version = (u64, Option<u64>, usize);

/// The fixes of the problems of one version of a text (and of one validation of it).
pub(crate) struct FixCache {
    key: Version,
    by_problem: BTreeMap<Key, Vec<QuickFix>>,
    /// The text read once, and its grammar, for the validity problems, and those of them that were asked about.
    validity: Option<(ValidityFixer, OwnedRules)>,
    worked_out: BTreeSet<Key>,
}

/// The most problems that get their fixes worked out (a text with thousands of them is not helped by thousands of buttons).
const MAX_PROBLEMS: usize = 2_000;
/// The most problems of one place, or one line, whose fixes the menu at the caret lists, and the most fixes it has.
const MAX_HERE: usize = 20;
const MAX_MENU: usize = 8;

/// The grammar the helpers hold for a document, and a number that tells one from another.
fn rules_of(view: &DocView) -> Option<(OwnedRules, usize)> {
    if let Some(grammar) = &view.helpers.grammar {
        return Some((OwnedRules::Dtd(grammar.clone()), std::sync::Arc::as_ptr(grammar).cast::<u8>() as usize));
    }
    if let Some(schema) = &view.helpers.xsd {
        return Some((OwnedRules::Xsd(schema.clone()), std::sync::Arc::as_ptr(schema).cast::<u8>() as usize));
    }
    let schema = view.helpers.rng.as_ref()?;
    Some((OwnedRules::RelaxNg(schema.clone()), std::sync::Arc::as_ptr(schema).cast::<u8>() as usize))
}

fn version_of(view: &DocView, analysis: u64) -> Version {
    (analysis, view.current_validation().map(|v| v.version), rules_of(view).map_or(0, |(_, id)| id))
}

impl XmlCraftApp {
    /// Work out the fixes of the problems of the document being shown, when that has not been done for its text as it is. Nothing when the
    /// problems are those of older text: a fix made for it would change the wrong place.
    pub(crate) fn ensure_fixes(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version) = (doc.id(), doc.editor().version());
        let Some(view) = self.views.get(&id) else { return };
        let Some(analysis) = view.analysis.as_ref().filter(|a| a.version == version) else { return };
        let validation = view.current_validation();
        let key = version_of(view, analysis.version);
        if view.fixes.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let text = doc.editor().text();
        let language = doc.language();
        let mut by_problem: BTreeMap<Key, Vec<QuickFix>> = BTreeMap::new();
        let own = analysis.diagnostics.iter().take(MAX_PROBLEMS).map(|d| (d, analysis.diagnostics.as_slice()));
        let validity = validation.into_iter().flat_map(|v| v.problems.iter()).filter(|p| p.file.is_none()).map(|p| (&p.diagnostic, &[][..]));
        for (diagnostic, all) in own.chain(validity.take(MAX_PROBLEMS)) {
            let fixes = quick_fixes_for(language, &text, diagnostic, all);
            if !fixes.is_empty() {
                by_problem.entry((diagnostic.span.start, diagnostic.code.key())).or_default().extend(fixes);
            }
        }
        // The grammar's fixes need the text read into a tree: only when there is a validity problem to fix.
        let judged = language == Language::Xml && validation.is_some_and(|v| v.problems.iter().any(|p| p.file.is_none()));
        let validity = rules_of(view).filter(|_| judged).and_then(|(rules, _)| {
            let settings = doc.editor().settings();
            let indent = if settings.use_tabs { "\t".to_owned() } else { " ".repeat(settings.indent_size.clamp(1, 16)) };
            Some((ValidityFixer::new(text.clone(), &indent, settings.eol.in_buffer().as_str())?, rules))
        });
        if let Some(view) = self.views.get_mut(&id) {
            view.fixes = Some(FixCache { key, by_problem, validity, worked_out: BTreeSet::new() });
        }
    }

    /// The fixes worked out for the text as it is now: none when the problems are those of older text (a fix made for that would change
    /// the wrong place).
    fn current_fixes(&self) -> Option<&FixCache> {
        let doc = self.session.active_document()?;
        let view = self.views.get(&doc.id())?;
        let analysis = view.analysis.as_ref().filter(|a| a.version == doc.editor().version())?;
        let cache = view.fixes.as_ref()?;
        (cache.key == version_of(view, analysis.version)).then_some(cache)
    }

    /// Work out what the grammar offers for the problem with this code at `start`, when that has not been done.
    fn ensure_validity_fixes(&mut self, key: Key) {
        if !self.current_fixes().is_some_and(|c| c.validity.is_some() && !c.worked_out.contains(&key)) {
            return;
        }
        let Some(id) = self.session.active_document().map(xmlcraft_engine::Document::id) else { return };
        let Some(view) = self.views.get_mut(&id) else { return };
        let problems: Vec<_> = view
            .current_validation()
            .into_iter()
            .flat_map(|v| v.problems.iter())
            .filter(|p| p.file.is_none() && (p.diagnostic.span.start, p.diagnostic.code.key()) == key)
            .take(MAX_HERE)
            .map(|p| p.diagnostic.clone())
            .collect();
        let Some(cache) = view.fixes.as_mut() else { return };
        cache.worked_out.insert(key);
        let Some((fixer, rules)) = &cache.validity else { return };
        for diagnostic in &problems {
            for fix in fixer.fixes(rules.rules(), diagnostic) {
                let found = cache.by_problem.entry(key).or_default();
                if !found.contains(&fix) {
                    found.push(fix);
                }
            }
        }
    }

    /// The fixes of the problem with this code that starts at `start` in the document being shown.
    pub(crate) fn fixes_of_problem(&mut self, start: usize, code: &'static str) -> Vec<QuickFix> {
        self.ensure_validity_fixes((start, code));
        self.current_fixes().and_then(|c| c.by_problem.get(&(start, code))).cloned().unwrap_or_default()
    }

    /// The problems a quick fix at the caret is about: those whose span holds it; when there is none there, those that start on the
    /// caret's line.
    fn problems_here(&self) -> Vec<Key> {
        let (Some(doc), Some(analysis)) = (self.session.active_document(), self.active_analysis()) else { return Vec::new() };
        let editor = doc.editor();
        let caret = editor.primary().head();
        let buffer = editor.buffer();
        let line = buffer.line_of(caret.min(buffer.len()));
        let holds = |span: &std::ops::Range<usize>| span.start <= caret && caret < span.end.max(span.start.saturating_add(1));
        let on_line = |span: &std::ops::Range<usize>| buffer.line_of(span.start.min(buffer.len())) == line;
        let pick = |wanted: &dyn Fn(&std::ops::Range<usize>) -> bool| -> Vec<Key> {
            let validity = self.active_validation().into_iter().flat_map(|v| v.problems.iter()).filter(|p| p.file.is_none());
            let mut keys: Vec<Key> = Vec::new();
            for d in analysis.diagnostics.iter().chain(validity.map(|p| &p.diagnostic)).filter(|d| wanted(&d.span)) {
                let key = (d.span.start, d.code.key());
                if !keys.contains(&key) {
                    keys.push(key);
                    if keys.len() == MAX_HERE {
                        break;
                    }
                }
            }
            keys
        };
        let here = pick(&holds);
        if here.is_empty() { pick(&on_line) } else { here }
    }

    /// The fixes for what is wrong where the caret is (the problems whose span holds it, else those of the caret's line), the first
    /// problem's first.
    pub fn quick_fixes_at_caret(&mut self) -> Vec<QuickFix> {
        self.ensure_fixes();
        if self.current_fixes().is_none() {
            return Vec::new();
        }
        let mut fixes: Vec<QuickFix> = Vec::new();
        for (start, code) in self.problems_here() {
            for fix in self.fixes_of_problem(start, code) {
                if fixes.len() < MAX_MENU && !fixes.contains(&fix) {
                    fixes.push(fix);
                }
            }
        }
        fixes
    }

    /// Put `fix` in the text as one undoable step. Whether it was.
    pub fn apply_quick_fix(&mut self, fix: &QuickFix) -> bool {
        let Some(doc) = self.session.active_document_mut() else { return false };
        let editor = doc.editor_mut();
        let done = editor.apply_edits(&fix.edits);
        if done {
            if let Some(caret) = fix.caret.filter(|c| *c <= editor.buffer().len()) {
                editor.set_selection(caret, caret);
            }
            self.focus_editor = true;
            self.status = fmt(tl!("Fixed: {what}"), &[("what", &fix.title)]);
        }
        done
    }

    /// Edit ▸ Quick Fix: the fix for what is wrong at the caret, or, when there are several, a menu of them there.
    pub(crate) fn quick_fix_at_caret(&mut self) {
        let fixes = self.quick_fixes_at_caret();
        match fixes.as_slice() {
            [] => self.status = tl!("There is nothing to fix at the caret.").to_owned(),
            [only] => {
                self.apply_quick_fix(only);
            }
            _ => self.open_fix_menu(fixes),
        }
    }

    /// The list at the caret that the arrow keys and Enter choose from (the one completion uses).
    fn open_fix_menu(&mut self, fixes: Vec<QuickFix>) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, caret) = (doc.id(), doc.editor().version(), doc.editor().primary().head());
        if self.views.get(&id).is_some_and(|v| v.grid.is_some()) {
            self.status = tl!("There is more than one fix: choose one in the Problems panel.").to_owned();
            return;
        }
        let items = fixes
            .iter()
            .map(|f| Item { also: None, label: f.title.clone(), detail: String::new(), text: String::new(), caret: 0, info: String::new() })
            .collect();
        self.completion = Some(Completion { doc: id, version, start: caret, caret, end: caret, items, selected: 0, fixes });
        // The keyboard goes to the editor, and so to the list, also when the command came from a menu or the palette.
        self.focus_editor = true;
    }
}
