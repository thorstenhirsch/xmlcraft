//! Asking a model about problems, in the window: the warning before the free gateway, the wait, and then either what one problem
//! means, or the changes that would put problems right, with what checking them found, to be applied as one undo step.

use std::sync::Arc;

use xmlcraft_ai::{AiError, Config, Progress, Prompt};
use xmlcraft_engine::ai::explain::{self, Explanation};
use xmlcraft_engine::ai::fix::{self, Fix, Outcome, Task};
use xmlcraft_engine::analysis::{MAX_ANALYSED_BYTES, analyze_as};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_syntax::{Code, Diagnostic, Severity};
use xmlcraft_text::{Buffer, apply_edits};

use super::Job;
use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::widgets;

/// The most lines shown of one side of a change.
const SHOWN_LINES: usize = 12;

/// What is wanted of the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fix,
    /// What a problem means, in the language with this code.
    Explain(&'static str),
}

/// What was asked: the text as it was then, and what was wrong with it.
struct Question {
    kind: Kind,
    language: Language,
    text: String,
    location: String,
    asked: Vec<Diagnostic>,
    open: Vec<(String, Buffer)>,
}

impl Question {
    /// What the first request will say.
    fn prompt(&self) -> Prompt {
        match (self.kind, self.asked.first()) {
            (Kind::Explain(code), Some(problem)) => explain::prompt(self.language, &self.text, problem, explain::language_name(code)),
            _ => fix::prompt(self.language, &self.text, &self.asked),
        }
    }
}

enum Answer {
    Fix(Box<Fix>),
    Explanation(Explanation),
}

pub(crate) struct Review {
    document: u64,
    version: u64,
    question: Arc<Question>,
    config: Option<Config>,
    stage: Stage,
    /// "Always allow, don't ask again", as it is ticked.
    remember: bool,
}

enum Stage {
    /// The free gateway is about to be sent something.
    Consent,
    Asking(Job<Result<Answer, AiError>>),
    Ready(Box<Ready>),
    Explained(Explanation),
    Failed(String),
}

struct Ready {
    fix: Fix,
    /// Which of the changes are wanted.
    chosen: Vec<bool>,
    /// What checking the chosen ones found; `None` while they are checked.
    outcome: Option<Outcome>,
    checking: Option<Job<Outcome>>,
}

enum Act {
    Nothing,
    Send,
    Close,
    Apply,
    Retry,
    Settings,
    /// Other changes are chosen: what they do is checked again.
    Recheck,
    /// Ask to have the explained problem put right.
    FixIt,
    /// Explain again, in the language with this code.
    AnswerIn(&'static str),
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
    parts.push(if grammar { tl!("checked against its grammar").to_owned() } else { tl!("checked as text").to_owned() });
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

    /// Explain with AI: the problem of the document being shown that starts at the byte `at.0` and has the code `at.1`; without
    /// `at`, the one on the caret's line, else the first error, else the first.
    pub fn explain_with_ai(&mut self, at: Option<(usize, &str)>) {
        let Some(doc) = self.session.active_document() else { return };
        if doc.editor().buffer().len() > MAX_ANALYSED_BYTES {
            self.status = tl!("The document is too large to be checked, so there is nothing to explain.").to_owned();
            return;
        }
        let (id, version, language) = (doc.id(), doc.editor().version(), doc.language());
        let text = doc.editor().text();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let buffer = doc.editor().buffer();
        let caret_line = buffer.position(doc.editor().primary().head().min(buffer.len())).line;
        let found = self.problems_of_document(id, version, &text, language);
        let line_of = |d: &Diagnostic| buffer.position(d.span.start.min(buffer.len())).line;
        let problem = found
            .iter()
            .filter(|d| d.code != Code::VcNoDtd && at.is_none_or(|(start, code)| d.span.start == start && d.code.key() == code))
            .min_by_key(|d| (line_of(d) != caret_line, d.severity() != Severity::Error))
            .cloned();
        let Some(problem) = problem else {
            self.status = tl!("There is no problem to explain.").to_owned();
            return;
        };
        let question = Question { kind: Kind::Explain(self.answer_language()), language, text, location, asked: vec![problem], open: Vec::new() };
        self.ask_ai(id, version, question);
    }

    /// The language explanations are asked in: the chosen one, else that of the person's locale.
    fn answer_language(&self) -> &'static str {
        if let Some(chosen) = self.ai.prefs.answer_language.as_deref() {
            return explain::language_of_locale(chosen);
        }
        let environment = &self.ai.backend.environment;
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| environment(name).filter(|v| !v.is_empty()));
        explain::language_of_locale(&locale.unwrap_or_default())
    }

    /// Open the dialog for `question`, which is sent at once unless the free gateway has to be allowed first.
    fn ask_ai(&mut self, id: u64, version: u64, question: Question) {
        let question = Arc::new(question);
        let (config, stage) = match self.ai.backend.config(&self.ai.prefs) {
            Ok(config) => (Some(config), Stage::Consent),
            Err(e) => (None, Stage::Failed(e.to_string())),
        };
        let mut review = Box::new(Review { document: id, version, question, config, stage, remember: false });
        let allowed = review.config.as_ref().is_some_and(|c| !c.is_free_gateway() || self.ai.prefs.free_gateway_allowed);
        if allowed {
            self.send_question(&mut review);
        }
        self.ai.review = Some(review);
        self.dialog = Some(Dialog::Review);
    }

    /// What the Problems panel lists for this text: the reading of it, and what the grammar was last found to say about it.
    fn problems_of_document(&self, id: u64, version: u64, text: &str, language: Language) -> Vec<Diagnostic> {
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

    fn send_question(&mut self, review: &mut Review) {
        let Some(config) = review.config.clone() else { return };
        let question = review.question.clone();
        let network = self.network.clone();
        let transport = self.ai.backend.transport.clone();
        review.stage = Stage::Asking(Job::start(self.ctx.clone(), move |watch| {
            let mut ask = |prompt: &Prompt| {
                xmlcraft_ai::complete(&*transport, &config, prompt, &watch.stop, &mut |progress| {
                    if let Progress::Text(piece) = progress {
                        watch.arrived(piece.len());
                    }
                })
            };
            if let (Kind::Explain(code), Some(problem)) = (question.kind, question.asked.first()) {
                let answer_in = explain::language_name(code);
                return explain::explain(question.language, &question.text, problem, answer_in, &mut ask).map(Answer::Explanation);
            }
            let resolver = network.resolver(Arc::new(OpenDocuments::new(question.open.clone())));
            let task =
                Task { language: question.language, text: &question.text, location: &question.location, invoice_rules: true, asked: &question.asked };
            fix::fix(&resolver, &task, &mut ask).map(|fix| Answer::Fix(Box::new(fix)))
        }));
    }

    /// Check the text with only the chosen changes.
    fn recheck(&mut self, review: &mut Review) {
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

    /// Take what the threads have brought.
    fn collect_review(review: &mut Review) {
        match &mut review.stage {
            Stage::Asking(job) => {
                if let Some(result) = job.poll() {
                    review.stage = match result {
                        Ok(Ok(Answer::Fix(fix))) => {
                            let chosen = vec![true; fix.proposal.changes.len()];
                            let outcome = Some(fix.outcome.clone());
                            Stage::Ready(Box::new(Ready { fix: *fix, chosen, outcome, checking: None }))
                        }
                        Ok(Ok(Answer::Explanation(explanation))) => Stage::Explained(explanation),
                        Ok(Err(e)) => Stage::Failed(e.to_string()),
                        Err(()) => Stage::Failed(tl!("Asking failed. This is a bug; the document is unchanged.").to_owned()),
                    };
                }
            }
            Stage::Ready(ready) => {
                if let Some(result) = ready.checking.as_ref().and_then(Job::poll) {
                    ready.checking = None;
                    ready.outcome = result.ok();
                }
            }
            Stage::Consent | Stage::Explained(_) | Stage::Failed(_) => {}
        }
    }

    pub(crate) fn show_review(&mut self, ctx: &egui::Context) {
        let Some(mut review) = self.ai.review.take() else {
            self.dialog = None;
            return;
        };
        Self::collect_review(&mut review);
        let subtitle = review
            .config
            .as_ref()
            .map(|c| fmt(tl!("{provider}, {model}"), &[("provider", c.provider.label()), ("model", &c.model)]))
            .unwrap_or_default();
        let (icon, title) = match review.question.kind {
            Kind::Fix => ("wand-sparkles", tl!("Fix with AI")),
            Kind::Explain(_) => ("circle-help", tl!("Explain this problem")),
        };
        let (act, closed) = kit::dialog(ctx, "xmlcraft-ai-review", 700.0, icon, title, &subtitle, |ui| review_ui(ui, &mut review));
        let act = if closed { Act::Close } else { act };
        let keep = match act {
            Act::Nothing => true,
            Act::Send => {
                if review.remember {
                    self.ai.prefs.free_gateway_allowed = true;
                }
                self.send_question(&mut review);
                true
            }
            Act::Retry => {
                self.send_question(&mut review);
                true
            }
            Act::Recheck => {
                self.recheck(&mut review);
                true
            }
            Act::Apply => {
                self.apply_review(&mut review);
                matches!(review.stage, Stage::Failed(_))
            }
            Act::Settings => {
                self.open_ai_settings();
                return;
            }
            Act::FixIt => {
                let problem = review.question.asked.first().map(|d| (d.span.start, d.code.key()));
                self.dialog = None;
                self.fix_with_ai(problem);
                return;
            }
            Act::AnswerIn(code) => {
                self.ai.prefs.answer_language = Some(code.to_owned());
                let q = &review.question;
                let (language, text, location) = (q.language, q.text.clone(), q.location.clone());
                review.question =
                    Arc::new(Question { kind: Kind::Explain(code), language, text, location, asked: q.asked.clone(), open: Vec::new() });
                self.send_question(&mut review);
                true
            }
            Act::Close => false,
        };
        if keep {
            self.ai.review = Some(review);
        } else {
            self.dialog = None;
        }
    }

    fn apply_review(&mut self, review: &mut Review) {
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

fn review_ui(ui: &mut egui::Ui, review: &mut Review) -> Act {
    match &mut review.stage {
        Stage::Consent => consent_ui(ui, &review.question, &mut review.remember),
        Stage::Explained(explanation) => explained_ui(ui, &review.question, explanation),
        Stage::Asking(job) => {
            let t = Tokens::get(ui.ctx());
            ui.horizontal(|ui| {
                ui.spinner();
                let received = job.received();
                let text = if received == 0 {
                    tl!("Waiting for the answer…").to_owned()
                } else {
                    fmt(tl!("Receiving the answer ({size})…"), &[("size", &crate::preferences::human_size(received as u64))])
                };
                ui.label(egui::RichText::new(text).font(theme::regular(13.0)).color(t.text));
            });
            kit::help(
                ui,
                match review.question.kind {
                    Kind::Fix => tl!("The changes are checked before you see them. Nothing is applied until you say so."),
                    Kind::Explain(_) => tl!("An explanation is a model's opinion; the problem's own message is what was checked."),
                },
            );
            if kit::close_footer(ui, tl!("Stop")) { Act::Close } else { Act::Nothing }
        }
        Stage::Failed(why) => {
            kit::banner(ui, Tone::Bad, why);
            ui.add_space(6.0);
            let mut act = Act::Nothing;
            if kit::pill(ui, PillKind::Ghost, Some("settings"), tl!("AI settings…")).clicked() {
                act = Act::Settings;
            }
            match kit::footer(ui, tl!("Close"), tl!("Try again"), None, review.config.is_some(), "") {
                Footer::Primary => Act::Retry,
                Footer::Cancel => Act::Close,
                Footer::Nothing => act,
            }
        }
        Stage::Ready(ready) => ready_ui(ui, &review.question, ready),
    }
}

fn consent_ui(ui: &mut egui::Ui, question: &Question, remember: &mut bool) -> Act {
    kit::banner(
        ui,
        Tone::Warn,
        tl!(
            "This goes to Kilo's free gateway, without a key or an account. The companies that answer may keep what is sent: do not send confidential documents."
        ),
    );
    ui.add_space(8.0);
    let sent = question.prompt().shown();
    let what = match question.kind {
        Kind::Fix => tl!("The problems and the parts of the document around them are sent ({size})."),
        Kind::Explain(_) => tl!("The problem and the part of the document around it are sent ({size})."),
    };
    kit::help(ui, &fmt(what, &[("size", &crate::preferences::human_size(sent.len() as u64))]));
    what_is_sent(ui, tl!("What will be sent"), &sent);
    ui.add_space(8.0);
    ui.add(widgets::checkbox(remember, tl!("Always allow, don't ask again")));
    let mut act = Act::Nothing;
    if kit::pill(ui, PillKind::Ghost, Some("settings"), tl!("Set up your own provider…")).clicked() {
        act = Act::Settings;
    }
    match kit::footer(ui, tl!("Cancel"), tl!("Send"), Some("send"), true, "") {
        Footer::Primary => Act::Send,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}

fn explained_ui(ui: &mut egui::Ui, question: &Question, explanation: &Explanation) -> Act {
    let t = Tokens::get(ui.ctx());
    let Kind::Explain(code) = question.kind else { return Act::Nothing };
    let mut act = Act::Nothing;
    if let Some(problem) = question.asked.first() {
        kit::banner(ui, if problem.severity() == Severity::Error { Tone::Bad } else { Tone::Warn }, &problem.message());
    }
    ui.add_space(10.0);
    // The buttons stay in reach however long the explanation is.
    let height = (ui.ctx().content_rect().height() - 340.0).max(160.0);
    egui::ScrollArea::vertical().id_salt("xmlcraft-ai-explanation").max_height(height).show(ui, |ui| {
        ui.add(egui::Label::new(egui::RichText::new(&explanation.text).font(theme::regular(13.5)).color(t.text)).wrap().selectable(true));
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tl!("Answer in")).small().color(t.text_muted));
        let own = |code: &str| explain::ANSWER_LANGUAGES.iter().find(|(c, ..)| *c == code).map_or("English", |(.., own)| own);
        egui::ComboBox::from_id_salt("xmlcraft-ai-answer-language").selected_text(own(code)).show_ui(ui, |ui| {
            for (other, _, name) in explain::ANSWER_LANGUAGES {
                if ui.selectable_label(other == code, name).clicked() && other != code {
                    act = Act::AnswerIn(other);
                }
            }
        });
        if kit::pill(ui, PillKind::Ghost, Some("copy"), tl!("Copy")).clicked() {
            ui.ctx().copy_text(explanation.text.clone());
        }
        if !explanation.model.is_empty() {
            ui.label(egui::RichText::new(fmt(tl!("Answered by {model}"), &[("model", &explanation.model)])).small().color(t.text_faint));
        }
    });
    what_is_sent(ui, tl!("What was sent"), &explanation.sent);
    match kit::footer(ui, tl!("Close"), tl!("Fix it with AI…"), Some("wand-sparkles"), true, "") {
        Footer::Primary => Act::FixIt,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}

fn what_is_sent(ui: &mut egui::Ui, heading: &str, sent: &str) {
    let t = Tokens::get(ui.ctx());
    egui::CollapsingHeader::new(heading).id_salt("xmlcraft-ai-sent").show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("xmlcraft-ai-sent-text").max_height(200.0).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(sent).font(theme::mono(11.0)).color(t.text_muted)).wrap());
        });
    });
}

fn ready_ui(ui: &mut egui::Ui, question: &Question, ready: &mut Ready) -> Act {
    let t = Tokens::get(ui.ctx());
    let grammar = ready.fix.before.validity.is_some() || ready.outcome.as_ref().is_some_and(|o| !o.revealed.is_empty());
    match &ready.outcome {
        Some(outcome) => {
            let tone = if outcome.is_clean() { Tone::Good } else { Tone::Warn };
            kit::banner(ui, tone, &summary(outcome, question.asked.len(), grammar));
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
        if !ready.fix.model.is_empty() {
            ui.label(egui::RichText::new(fmt(tl!("Answered by {model}"), &[("model", &ready.fix.model)])).small().color(t.text_faint));
        }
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
        let outcome = Outcome { fixed: 1, left: 0, added: Vec::new(), revealed: Vec::new() };
        assert_eq!(summary(&outcome, 1, false), "Fixes 1 of 1 problem · adds none · checked as text");
        let outcome = Outcome { fixed: 2, left: 1, added: vec![Diagnostic::new(Code::VcNoDtd, 0..0, Vec::new())], revealed: Vec::new() };
        assert_eq!(summary(&outcome, 3, true), "Fixes 2 of 3 problems · adds 1 new one · checked against its grammar");
    }
}
