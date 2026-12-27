//! Asking a model, in the window: what is wanted (for the features that are asked in words), the warning before the free
//! gateway, the wait, and then what the feature shows of the answer. One flow; each feature's own part is in a module of this one.

mod explain_view;
mod fix_view;
mod query_view;

use std::sync::Arc;

use xmlcraft_ai::{AiError, Config, Progress, Prompt};
use xmlcraft_engine::ai::explain::{self, Explanation};
use xmlcraft_engine::ai::fix::{self, Fix, Task};
use xmlcraft_engine::ai::query::{self, Proposed};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_syntax::Diagnostic;
use xmlcraft_text::Buffer;

use self::fix_view::Ready;
use super::Job;
use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::widgets;

/// What is wanted of the model.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Fix,
    /// What a problem means, in the language with this code.
    Explain(&'static str),
    /// An expression for what these words say.
    Query(String),
}

/// What was asked: the text as it was then, and what was wrong with it.
#[derive(Clone)]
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
        match (&self.kind, self.asked.first()) {
            (Kind::Explain(code), Some(problem)) => explain::prompt(self.language, &self.text, problem, explain::language_name(code)),
            (Kind::Query(wish), _) => query::prompt(&self.text, wish),
            _ => fix::prompt(self.language, &self.text, &self.asked),
        }
    }
}

enum Answer {
    Fix(Box<Fix>),
    Explanation(Explanation),
    Query(Proposed),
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
    /// What is wanted is being typed.
    Wish {
        wish: String,
        focus: bool,
    },
    /// The free gateway is about to be sent something.
    Consent,
    Asking(Job<Result<Answer, AiError>>),
    Ready(Box<Ready>),
    Explained(Explanation),
    Proposed(Proposed),
    Failed(String),
}

enum Act {
    Nothing,
    /// The words are typed.
    Submit,
    /// Back to the words.
    Reword,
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
    /// Put the proposed expression into the Query panel and run it.
    UseQuery,
}

impl XmlCraftApp {
    /// Open the dialog for `question`, which is sent at once unless the free gateway has to be allowed first.
    fn ask_ai(&mut self, id: u64, version: u64, question: Question) {
        let (mut review, usable) = self.review_of(id, version, question);
        if usable {
            self.send_or_warn(&mut review);
        }
        self.show_in_dialog(review);
    }

    /// A review of `question`, and whether there is a provider to send it to (when not, it says why).
    fn review_of(&self, id: u64, version: u64, question: Question) -> (Box<Review>, bool) {
        let (config, stage) = match self.ai.backend.config(&self.ai.prefs) {
            Ok(config) => (Some(config), Stage::Consent),
            Err(e) => (None, Stage::Failed(e.to_string())),
        };
        let usable = config.is_some();
        (Box::new(Review { document: id, version, question: Arc::new(question), config, stage, remember: false }), usable)
    }

    fn show_in_dialog(&mut self, review: Box<Review>) {
        self.ai.review = Some(review);
        self.dialog = Some(Dialog::Review);
    }

    /// Send the question, or show the warning that comes first.
    fn send_or_warn(&mut self, review: &mut Review) {
        let allowed = review.config.as_ref().is_some_and(|c| !c.is_free_gateway() || self.ai.prefs.free_gateway_allowed);
        if allowed {
            self.send_question(review);
        } else {
            review.stage = Stage::Consent;
        }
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
            match (&question.kind, question.asked.first()) {
                (Kind::Explain(code), Some(problem)) => {
                    explain::explain(question.language, &question.text, problem, explain::language_name(code), &mut ask).map(Answer::Explanation)
                }
                (Kind::Query(wish), _) => query::propose(&question.text, wish, &mut ask).map(Answer::Query),
                _ => {
                    let resolver = network.resolver(Arc::new(OpenDocuments::new(question.open.clone())));
                    let task = Task {
                        language: question.language,
                        text: &question.text,
                        location: &question.location,
                        invoice_rules: true,
                        asked: &question.asked,
                    };
                    fix::fix(&resolver, &task, &mut ask).map(|fix| Answer::Fix(Box::new(fix)))
                }
            }
        }));
    }

    /// Take what the threads have brought.
    fn collect_review(review: &mut Review) {
        match &mut review.stage {
            Stage::Asking(job) => {
                if let Some(result) = job.poll() {
                    review.stage = match result {
                        Ok(Ok(Answer::Fix(fix))) => Stage::Ready(Box::new(Ready::new(*fix))),
                        Ok(Ok(Answer::Explanation(explanation))) => Stage::Explained(explanation),
                        Ok(Ok(Answer::Query(proposed))) => Stage::Proposed(proposed),
                        Ok(Err(e)) => Stage::Failed(e.to_string()),
                        Err(()) => Stage::Failed(tl!("Asking failed. This is a bug; the document is unchanged.").to_owned()),
                    };
                }
            }
            Stage::Ready(ready) => ready.collect(),
            Stage::Wish { .. } | Stage::Consent | Stage::Explained(_) | Stage::Proposed(_) | Stage::Failed(_) => {}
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
            Kind::Query(_) => ("search", tl!("Write a query with AI")),
        };
        let (act, closed) = kit::dialog(ctx, "xmlcraft-ai-review", 700.0, icon, title, &subtitle, |ui| review_ui(ui, &mut review));
        let act = if closed { Act::Close } else { act };
        let keep = match act {
            Act::Nothing => true,
            Act::Submit => {
                self.submit_wish(&mut review);
                true
            }
            Act::Reword => {
                if let Kind::Query(wish) = &review.question.kind {
                    review.stage = Stage::Wish { wish: wish.clone(), focus: true };
                }
                true
            }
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
                Arc::make_mut(&mut review.question).kind = Kind::Explain(code);
                self.send_question(&mut review);
                true
            }
            Act::UseQuery => {
                self.use_proposed(&review);
                false
            }
            Act::Close => false,
        };
        if keep {
            self.ai.review = Some(review);
        } else {
            self.dialog = None;
        }
    }
}

fn review_ui(ui: &mut egui::Ui, review: &mut Review) -> Act {
    match &mut review.stage {
        Stage::Wish { wish, focus } => query_view::wish_ui(ui, wish, focus),
        Stage::Consent => consent_ui(ui, &review.question, &mut review.remember),
        Stage::Explained(explanation) => explain_view::explained_ui(ui, &review.question, explanation),
        Stage::Proposed(proposed) => query_view::proposed_ui(ui, proposed),
        Stage::Ready(ready) => fix_view::ready_ui(ui, &review.question, ready),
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
                    Kind::Query(_) => tl!("The expression is run here before you see it."),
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
        Kind::Query(_) => tl!("Your words and the outline of the document are sent ({size})."),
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

fn what_is_sent(ui: &mut egui::Ui, heading: &str, sent: &str) {
    let t = Tokens::get(ui.ctx());
    egui::CollapsingHeader::new(heading).id_salt("xmlcraft-ai-sent").show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("xmlcraft-ai-sent-text").max_height(200.0).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(sent).font(theme::mono(11.0)).color(t.text_muted)).wrap());
        });
    });
}

/// "Answered by …", when the answer says which model it was.
fn answered_by(ui: &mut egui::Ui, model: &str) {
    if !model.is_empty() {
        let t = Tokens::get(ui.ctx());
        ui.label(egui::RichText::new(fmt(tl!("Answered by {model}"), &[("model", model)])).small().color(t.text_faint));
    }
}
