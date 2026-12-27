//! Fix with AI: the changes a model proposes, what checking them found, and applying the chosen ones as one undo step.

use std::sync::Arc;

use xmlcraft_engine::ai::fix::{self, Fix, Outcome};
use xmlcraft_engine::analysis::{MAX_ANALYSED_BYTES, analyze_as};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_syntax::{Code, Diagnostic, Severity};
use xmlcraft_text::apply_edits;

use super::{Act, Kind, Question, Review, Stage, answered_by, what_is_sent};
use crate::XmlCraftApp;
use crate::ai::Job;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::widgets;

/// The most lines shown of one side of a change.
const SHOWN_LINES: usize = 12;

/// A fix a model proposed, with what is chosen of it.
pub(super) struct Ready {
    fix: Fix,
    /// Which of the changes are wanted.
    chosen: Vec<bool>,
    /// What checking the chosen ones found; `None` while they are checked.
    outcome: Option<Outcome>,
    checking: Option<Job<Outcome>>,
}

impl Ready {
    /// All changes chosen, as they were checked.
    pub(super) fn new(fix: Fix) -> Ready {
        let chosen = vec![true; fix.proposal.changes.len()];
        let outcome = Some(fix.outcome.clone());
        Ready { fix, chosen, outcome, checking: None }
    }

    pub(super) fn collect(&mut self) {
        if let Some(result) = self.checking.as_ref().and_then(Job::poll) {
            self.checking = None;
            self.outcome = result.ok();
        }
    }
}

/// "Fixes 2 of 3 problems · adds none · checked against the grammar"
fn summary(outcome: &Outcome, asked: usize, grammar: bool) -> String {
    let fixes = if asked == 1 {
        fmt(tl!("Fixes {fixed} of 1 problem"), &[("fixed", &outcome.fixed.to_string())])
    } else {
        fmt(tl!("Fixes {fixed} of {asked} problems"), &[("fixed", &outcome.fixed.to_string()), ("asked", &asked.to_string())])
    };
    let adds = if outcome.added.is_empty() {
        tl!("adds none").to_owned()
    } else {
        plural(outcome.added.len(), tl!("adds {count} new one"), tl!("adds {count} new ones"))
    };
    let mut parts = vec![fixes, adds];
    if !outcome.revealed.is_empty() {
        parts.push(plural(outcome.revealed.len(), tl!("{count} more can be found now"), tl!("{count} more can be found now")));
    }
    let checked = match (outcome.grammar_changed, grammar) {
        (true, _) => tl!("not checked against its grammar"),
        (false, true) => tl!("checked against its grammar"),
        (false, false) => tl!("checked as text"),
    };
    parts.push(checked.to_owned());
    parts.join(" · ")
}

/// Lines of one side of a change, the first few of a long one.
fn shown(side: &str) -> String {
    let mut lines: Vec<&str> = side.lines().take(SHOWN_LINES + 1).collect();
    if lines.len() > SHOWN_LINES {
        lines.truncate(SHOWN_LINES);
        lines.push("…");
    }
    lines.join("\n")
}

/// One side of a change, on the colour that says which.
fn side(ui: &mut egui::Ui, tone: Tone, mark: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    let (_, background) = kit::tone_colors(&t, tone);
    egui::Frame::NONE.fill(background).corner_radius(egui::CornerRadius::same(5)).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.label(egui::RichText::new(mark).font(theme::mono(12.0)).color(t.text_muted));
            ui.add(egui::Label::new(egui::RichText::new(shown(text)).font(theme::mono(12.0)).color(t.text)).wrap());
        });
    });
}

impl XmlCraftApp {
    /// Fix with AI: what is wrong with the document being shown, or the one problem that starts at the byte `at.0` and has the
    /// code `at.1` (as `doc_problems` names it).
    pub fn fix_with_ai(&mut self, at: Option<(usize, &str)>) {
        let Some(doc) = self.session.active_document() else { return };
        if doc.editor().buffer().len() > MAX_ANALYSED_BYTES {
            self.status = tl!("The document is too large to be checked, so a fix could not be verified.").to_owned();
            return;
        }
        let (id, version, language) = (doc.id(), doc.editor().version(), doc.language());
        let text = doc.editor().text();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let found = self.problems_of_document(id, version, &text, language);
        let wanted = |d: &&Diagnostic| d.code != Code::VcNoDtd && at.is_none_or(|(start, code)| d.span.start == start && d.code.key() == code);
        let mut asked: Vec<Diagnostic> = found.iter().filter(wanted).cloned().collect();
        if at.is_none() && asked.iter().any(|d| d.severity() == Severity::Error) {
            asked.retain(|d| d.severity() == Severity::Error);
        }
        asked.truncate(fix::MAX_PROBLEMS_ASKED);
        if asked.is_empty() {
            self.status = tl!("There is nothing to fix.").to_owned();
            return;
        }
        let question = Question { kind: Kind::Fix, language, text, location, asked, open: self.open_documents() };
        self.ask_ai(id, version, question);
    }

    /// What the Problems panel lists for this text: the reading of it, and what the grammar was last found to say about it.
    pub(super) fn problems_of_document(&self, id: u64, version: u64, text: &str, language: Language) -> Vec<Diagnostic> {
        let view = self.views.get(&id);
        let mut found = match view.and_then(|v| v.analysis.as_ref()).filter(|a| a.version == version) {
            Some(analysis) => analysis.diagnostics.clone(),
            None => analyze_as(language, text, version).diagnostics,
        };
        if let Some(validation) = view.and_then(|v| v.validation.as_ref()).filter(|v| v.version == version) {
            found.extend(validation.in_document().cloned());
        }
        found
    }

    /// Check the text with only the chosen changes.
    pub(super) fn recheck(&mut self, review: &mut Review) {
        let Stage::Ready(ready) = &mut review.stage else { return };
        if ready.chosen.iter().all(|c| *c) {
            ready.outcome = Some(ready.fix.outcome.clone());
            ready.checking = None;
            return;
        }
        let chosen = ready.chosen.clone();
        let edits = ready.fix.proposal.edits(|i| chosen.get(i).copied().unwrap_or(false));
        let before = ready.fix.before.clone();
        let question = review.question.clone();
        let network = self.network.clone();
        ready.outcome = None;
        ready.checking = Some(Job::start(self.ctx.clone(), move |_| {
            let resolver = network.resolver(Arc::new(OpenDocuments::new(question.open.clone())));
            let text = apply_edits(&question.text, &edits);
            let after = fix::check(&resolver, question.language, &text, &question.location, true);
            fix::compare(&question.asked, &before, &after)
        }));
    }

    pub(super) fn apply_review(&mut self, review: &mut Review) {
        let Stage::Ready(ready) = &review.stage else { return };
        let edits = ready.fix.proposal.edits(|i| ready.chosen.get(i).copied().unwrap_or(false));
        let Some(index) = self.session.position_of(review.document) else {
            review.stage = Stage::Failed(tl!("The document was closed.").to_owned());
            return;
        };
        let Some(doc) = self.session.document_mut(index) else { return };
        if doc.editor().version() != review.version || !doc.editor_mut().apply_edits(&edits) {
            review.stage = Stage::Failed(tl!("The document changed after the question was asked. Nothing was applied; ask again.").to_owned());
            return;
        }
        if let Some(first) = edits.first() {
            let at = first.range.start.min(doc.editor().buffer().len());
            doc.editor_mut().set_selection(at, at);
        }
        self.status = plural(edits.len(), tl!("Applied {count} change. Undo takes it back."), tl!("Applied {count} changes. Undo takes them back."));
    }
}

pub(super) fn ready_ui(ui: &mut egui::Ui, question: &Question, ready: &mut Ready) -> Act {
    let t = Tokens::get(ui.ctx());
    let grammar = ready.fix.before.validity.is_some() || ready.outcome.as_ref().is_some_and(|o| !o.revealed.is_empty());
    match &ready.outcome {
        Some(outcome) => {
            let tone = if outcome.is_clean() { Tone::Good } else { Tone::Warn };
            kit::banner(ui, tone, &summary(outcome, question.asked.len(), grammar));
            if outcome.grammar_changed {
                kit::help(
                    ui,
                    tl!("These changes remove or replace what names the document's schema or DTD, so the result cannot be checked against it."),
                );
            }
            for problem in outcome.added.iter().take(3) {
                kit::help(ui, &fmt(tl!("New: {problem}"), &[("problem", &problem.message())]));
            }
        }
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Checking…"));
            });
        }
    }
    ui.add_space(8.0);
    let mut toggled = false;
    // The buttons stay in reach however many changes there are.
    let height = (ui.ctx().content_rect().height() - 360.0).max(160.0);
    egui::ScrollArea::vertical().id_salt("xmlcraft-ai-changes").max_height(height).show(ui, |ui| {
        for (change, chosen) in ready.fix.proposal.changes.iter().zip(ready.chosen.iter_mut()) {
            let line = fmt(tl!("Line {line}"), &[("line", &change.line.to_string())]);
            ui.horizontal(|ui| {
                toggled |= ui.add(widgets::checkbox(chosen, line)).changed();
                ui.add(egui::Label::new(egui::RichText::new(&change.why).font(theme::regular(12.0)).color(t.text_muted)).wrap());
            });
            let (before, after) = fix::lines_of(&question.text, &change.edit);
            side(ui, Tone::Bad, "−", &before);
            side(ui, Tone::Good, "+", &after);
            ui.add_space(8.0);
        }
        for why in &ready.fix.proposal.left_out {
            kit::help(ui, why);
        }
    });
    let mut act = Act::Nothing;
    ui.horizontal(|ui| {
        if kit::pill(ui, PillKind::Ghost, Some("redo-2"), tl!("Ask again")).clicked() {
            act = Act::Retry;
        }
        answered_by(ui, &ready.fix.model);
    });
    what_is_sent(ui, tl!("What was sent"), &ready.fix.sent);
    let wanted = ready.chosen.iter().filter(|c| **c).count();
    let apply = plural(wanted, tl!("Apply {count} change"), tl!("Apply {count} changes"));
    let pressed = kit::footer(ui, tl!("Discard"), &apply, Some("check"), wanted > 0 && ready.outcome.is_some(), tl!("Choose at least one change."));
    match pressed {
        Footer::Primary => Act::Apply,
        Footer::Cancel => Act::Close,
        Footer::Nothing if toggled => Act::Recheck,
        Footer::Nothing => act,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_side_of_a_change_is_cut() {
        let long = "x\n".repeat(40);
        assert_eq!(shown(&long).lines().count(), SHOWN_LINES + 1);
        assert_eq!(shown("a\nb"), "a\nb");
    }

    #[test]
    fn the_summary_says_what_was_found() {
        let outcome = Outcome { fixed: 1, left: 0, added: Vec::new(), revealed: Vec::new(), grammar_changed: false };
        assert_eq!(summary(&outcome, 1, false), "Fixes 1 of 1 problem · adds none · checked as text");
        let outcome = Outcome {
            fixed: 2,
            left: 1,
            added: vec![Diagnostic::new(Code::VcNoDtd, 0..0, Vec::new())],
            revealed: Vec::new(),
            grammar_changed: false,
        };
        assert_eq!(summary(&outcome, 3, true), "Fixes 2 of 3 problems · adds 1 new one · checked against its grammar");
        let dropped = Outcome { fixed: 0, left: 1, added: Vec::new(), revealed: Vec::new(), grammar_changed: true };
        assert_eq!(summary(&dropped, 1, true), "Fixes 0 of 1 problem · adds none · not checked against its grammar");
    }
}
