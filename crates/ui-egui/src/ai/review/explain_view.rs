//! Explain this problem: what a model says one problem means, in the person's language, with one step on to having it fixed.

use xmlcraft_engine::ai::explain::{self, Explanation};
use xmlcraft_engine::analysis::MAX_ANALYSED_BYTES;
use xmlcraft_syntax::{Code, Diagnostic, Severity};

use super::{Act, Kind, Question, answered_by, what_is_sent};
use crate::XmlCraftApp;
use crate::i18n::tl;
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};

impl XmlCraftApp {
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
    pub(super) fn answer_language(&self) -> &'static str {
        if let Some(chosen) = self.ai.prefs.answer_language.as_deref() {
            return explain::language_of_locale(chosen);
        }
        let environment = &self.ai.backend.environment;
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| environment(name).filter(|v| !v.is_empty()));
        explain::language_of_locale(&locale.unwrap_or_default())
    }
}

pub(super) fn explained_ui(ui: &mut egui::Ui, question: &Question, explanation: &Explanation) -> Act {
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
        answered_by(ui, &explanation.model);
    });
    what_is_sent(ui, tl!("What was sent"), &explanation.sent);
    match kit::footer(ui, tl!("Close"), tl!("Fix it with AI…"), Some("wand-sparkles"), true, "") {
        Footer::Primary => Act::FixIt,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}
