//! Asking a model, in the window: what is wanted (for the features that are asked in words), the warning before the free
//! gateway, the wait, and then what the feature shows of the answer. One flow; each feature's own part is in a module of this one.

mod explain_view;
mod fix_view;
mod opinion_view;
mod query_view;
mod transform_view;
mod values_view;

use std::sync::Arc;

use xmlcraft_ai::{AiError, Config, Progress, Prompt};
use xmlcraft_engine::ai::explain::{self, Explanation};
use xmlcraft_engine::ai::fix::{self, Fix, Task};
use xmlcraft_engine::ai::grammar::Grammar;
use xmlcraft_engine::ai::opinion::{self, Opinion};
use xmlcraft_engine::ai::query;
use xmlcraft_engine::ai::transform;
use xmlcraft_engine::ai::values::{self, Filled};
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
#[derive(Clone, Debug)]
enum Kind {
    Fix,
    /// What a problem means, in the language with this code.
    Explain(&'static str),
    /// An expression for what these words say.
    Query(String),
    /// A program that makes what these words say of this input.
    Transform {
        wish: String,
        input: Arc<transform::Input>,
    },
    /// Realistic values, for a document about what these words say, held against this grammar (else the one it names).
    Values {
        wish: String,
        grammar: Option<Arc<Grammar>>,
    },
    /// A second opinion on an invoice PDF, written in the language with this code.
    Opinion {
        about: opinion_view::About,
        language: &'static str,
    },
}

impl Kind {
    /// What was typed, for the features that are asked in words.
    fn wish(&self) -> Option<&str> {
        match self {
            Kind::Query(wish) | Kind::Transform { wish, .. } | Kind::Values { wish, .. } => Some(wish),
            Kind::Fix | Kind::Explain(_) | Kind::Opinion { .. } => None,
        }
    }

    fn set_wish(&mut self, words: String) {
        if let Kind::Query(wish) | Kind::Transform { wish, .. } | Kind::Values { wish, .. } = self {
            *wish = words;
        }
    }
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
            (Kind::Transform { wish, input }, _) => transform::prompt(input, wish),
            (Kind::Values { wish, .. }, _) => {
                let fields = values::fields(self.language, &self.text).map(|(fields, _)| fields).unwrap_or_default();
                values::prompt(&fields, wish)
            }
            // (The pictures of pages without text are made as the question is sent; the dialog names them.)
            (Kind::Opinion { about, language }, _) => opinion::prompt(&about.check, &about.pages, &[], explain::language_name(language)),
            _ => fix::prompt(self.language, &self.text, &self.asked),
        }
    }
}

enum Answer {
    Fix(Box<Fix>),
    Explanation(Explanation),
    Query(query::Proposed),
    Transform(transform::Proposed),
    /// The values, and whether they were checked against a grammar.
    Values(Box<Filled>, bool),
    Opinion(Box<Opinion>),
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
    Proposed(query::Proposed),
    Transformed(transform::Proposed),
    Filled(Box<Filled>, bool),
    /// A second opinion is here: it is shown with the comparison, not in the dialog.
    Opined(Box<Opinion>),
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
    /// Open what the proposed program made.
    OpenResult,
    /// Open the proposed program.
    OpenProgram,
}

/// How a feature that is asked in words asks for them.
struct Wording {
    question: &'static str,
    hint: &'static str,
    help: &'static str,
    missing: &'static str,
    /// The words may be left out.
    optional: bool,
}

fn wording(kind: &Kind) -> Wording {
    let help = tl!("The model is told the outline of the document (its names, how often each occurs and one value of each), not the document.");
    match kind {
        Kind::Transform { .. } => Wording {
            question: tl!("What should come out?"),
            hint: tl!("For example: a CSV with the id and price of every item"),
            help,
            missing: tl!("Say what should come out."),
            optional: false,
        },
        Kind::Values { .. } => Wording {
            question: tl!("What is the document about? (optional)"),
            hint: tl!("For example: an order of office supplies from a shop in Vienna"),
            help: tl!("The model is sent each value with its path, not the rest of the document."),
            missing: "",
            optional: true,
        },
        _ => Wording {
            question: tl!("What are you looking for?"),
            hint: tl!("For example: the names of all buyers with more than ten items"),
            help,
            missing: tl!("Say what you are looking for."),
            optional: false,
        },
    }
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

    /// Open the dialog that asks what is wanted, for `question`.
    fn ask_for_wish(&mut self, id: u64, version: u64, question: Question) {
        let (mut review, usable) = self.review_of(id, version, question);
        if usable {
            review.stage = Stage::Wish { wish: String::new(), focus: true };
        }
        self.show_in_dialog(review);
    }

    /// The words are typed: ask (after the warning, for the free gateway).
    fn submit_wish(&mut self, review: &mut Review) {
        let Stage::Wish { wish, .. } = &review.stage else { return };
        let wish = wish.trim().to_owned();
        if wish.is_empty() && !wording(&review.question.kind).optional {
            return;
        }
        Arc::make_mut(&mut review.question).kind.set_wish(wish);
        self.send_or_warn(review);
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
                (Kind::Transform { wish, input }, _) => transform::propose(input, wish, &mut ask).map(Answer::Transform),
                (Kind::Values { wish, grammar }, _) => {
                    let resolver = network.resolver(Arc::new(OpenDocuments::new(question.open.clone())));
                    let (language, text, location) = (question.language, question.text.as_str(), question.location.as_str());
                    match grammar.as_deref().and_then(|g| g.checker(&resolver).ok()) {
                        Some(mut check) => values::fill(language, text, wish, &mut ask, &mut *check).map(|f| Answer::Values(Box::new(f), true)),
                        None => {
                            let named = fix::check(&resolver, language, text, location, false).validity.is_some();
                            let mut check = |text: &str| fix::check(&resolver, language, text, location, false).all().cloned().collect();
                            values::fill(language, text, wish, &mut ask, &mut check).map(|f| Answer::Values(Box::new(f), named))
                        }
                    }
                }
                (Kind::Opinion { about, language }, _) => {
                    let pictures = opinion::pictures(&about.pdf, &about.pages, &watch.stop);
                    opinion::second_opinion(&about.check, &about.pages, &pictures, explain::language_name(language), &mut ask)
                        .map(|o| Answer::Opinion(Box::new(o)))
                }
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
                        Ok(Ok(Answer::Transform(proposed))) => Stage::Transformed(proposed),
                        Ok(Ok(Answer::Values(filled, grammar))) => Stage::Filled(filled, grammar),
                        Ok(Ok(Answer::Opinion(opinion))) => Stage::Opined(opinion),
                        Ok(Err(e)) => Stage::Failed(e.to_string()),
                        Err(()) => Stage::Failed(tl!("Asking failed. This is a bug; the document is unchanged.").to_owned()),
                    };
                }
            }
            Stage::Ready(ready) => ready.collect(),
            Stage::Wish { .. }
            | Stage::Consent
            | Stage::Explained(_)
            | Stage::Proposed(_)
            | Stage::Transformed(_)
            | Stage::Filled(..)
            | Stage::Opined(_)
            | Stage::Failed(_) => {}
        }
    }

    pub(crate) fn show_review(&mut self, ctx: &egui::Context) {
        let Some(mut review) = self.ai.review.take() else {
            self.dialog = None;
            return;
        };
        Self::collect_review(&mut review);
        if let Stage::Opined(found) = &review.stage {
            if let Kind::Opinion { about, .. } = &review.question.kind {
                self.put_opinion(review.document, review.version, about.pdf.clone(), (**found).clone());
            }
            self.dialog = None;
            return;
        }
        let subtitle = review
            .config
            .as_ref()
            .map(|c| fmt(tl!("{provider}, {model}"), &[("provider", c.provider.label()), ("model", &c.model)]))
            .unwrap_or_default();
        let (icon, title) = match review.question.kind {
            Kind::Fix => ("wand-sparkles", tl!("Fix with AI")),
            Kind::Explain(_) => ("circle-help", tl!("Explain this problem")),
            Kind::Query(_) => ("search", tl!("Write a query with AI")),
            Kind::Transform { .. } => ("wand-sparkles", tl!("Transform with AI")),
            Kind::Values { .. } => ("sparkles", tl!("Fill in realistic values")),
            Kind::Opinion { .. } => ("sparkles", tl!("Second opinion on the invoice")),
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
                if let Some(wish) = review.question.kind.wish() {
                    review.stage = Stage::Wish { wish: wish.to_owned(), focus: true };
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
                if matches!(review.stage, Stage::Filled(..)) {
                    self.apply_filled(&mut review);
                } else {
                    self.apply_review(&mut review);
                }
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
            Act::OpenResult => {
                self.open_transformed(&review.stage, false);
                false
            }
            Act::OpenProgram => {
                self.open_transformed(&review.stage, true);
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
        Stage::Wish { wish, focus } => wish_ui(ui, &wording(&review.question.kind), wish, focus),
        Stage::Consent => consent_ui(ui, &review.question, &mut review.remember),
        Stage::Explained(explanation) => explain_view::explained_ui(ui, &review.question, explanation),
        Stage::Proposed(proposed) => query_view::proposed_ui(ui, proposed),
        Stage::Transformed(proposed) => transform_view::transformed_ui(ui, proposed),
        Stage::Filled(filled, grammar) => values_view::filled_ui(ui, &review.question, filled, *grammar),
        // (Taken out of the dialog before it is drawn.)
        Stage::Opined(_) => Act::Close,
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
                    Kind::Transform { .. } => tl!("The program is run here before you see it. It can read nothing but this document."),
                    Kind::Values { .. } => tl!("The values are checked before you see them. Nothing is changed until you say so."),
                    Kind::Opinion { .. } => tl!("Each quote of the answer is looked for on the pages before you see it."),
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
        Kind::Query(_) | Kind::Transform { .. } => tl!("Your words and the outline of the document are sent ({size})."),
        Kind::Values { .. } => tl!("The values of the document with their paths are sent ({size})."),
        Kind::Opinion { .. } => tl!("The values of the XML and the text of the pages are sent ({size})."),
    };
    kit::help(ui, &fmt(what, &[("size", &crate::preferences::human_size(sent.len() as u64))]));
    if let Kind::Opinion { about, .. } = &question.kind {
        let pictured: Vec<String> = opinion::picture_pages(&about.pages).iter().map(|p| (p + 1).to_string()).collect();
        if !pictured.is_empty() {
            kit::help(ui, &fmt(tl!("Pictures of the pages without text are sent too: page {pages}."), &[("pages", &pictured.join(", "))]));
        }
    }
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

/// The words are asked for.
fn wish_ui(ui: &mut egui::Ui, wording: &Wording, wish: &mut String, focus: &mut bool) -> Act {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(wording.question).font(theme::regular(13.0)).color(t.text));
    ui.add_space(4.0);
    let field = ui.add(egui::TextEdit::multiline(wish).desired_rows(3).desired_width(f32::INFINITY).hint_text(wording.hint));
    widgets::name_for_assistive_technology(ui, &field, wording.question);
    if std::mem::take(focus) {
        field.request_focus();
    }
    let entered = field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
    kit::help(ui, wording.help);
    let typed = wording.optional || !wish.trim().is_empty();
    match kit::footer(ui, tl!("Cancel"), tl!("Ask"), Some("wand-sparkles"), typed, wording.missing) {
        Footer::Primary => Act::Submit,
        Footer::Cancel => Act::Close,
        Footer::Nothing if entered && typed => Act::Submit,
        Footer::Nothing => Act::Nothing,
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
