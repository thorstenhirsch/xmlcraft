//! Preferences ▸ AI: who is asked, with which key and model, a button that tries it, and the warning before the free gateway.

use std::time::Instant;

use xmlcraft_ai::config::KeySource;
use xmlcraft_ai::{AiError, Prompt, Provider, Secret};

use super::{AiBackend, AiPrefs, Job};
use crate::XmlCraftApp;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, PillKind, Tone};
use crate::theme;
use crate::widgets;

/// The most model names listed to choose from.
const SHOWN_MODELS: usize = 500;

/// The models of a provider, when they have come.
type Listing = Job<Result<Vec<String>, AiError>>;
/// The model that answered a test question and the milliseconds it took.
type Testing = Job<Result<(String, u64), AiError>>;

/// What the page holds while it is open: none of it is saved.
#[derive(Default)]
pub(crate) struct AiPage {
    /// A key being typed, not saved yet.
    key: String,
    /// The provider the typed key, the models and the test are about.
    about: String,
    models: Option<Result<Vec<String>, String>>,
    listing: Option<Listing>,
    testing: Option<Testing>,
    tested: Option<Result<String, String>>,
    key_note: Option<(Tone, String)>,
}

impl AiPage {
    /// What was learnt about one provider says nothing about another.
    fn forget(&mut self) {
        let about = std::mem::take(&mut self.about);
        *self = Self { about, ..Self::default() };
    }

    /// Take what the threads have brought.
    fn collect(&mut self) {
        if let Some(result) = self.listing.as_ref().and_then(Job::poll) {
            self.listing = None;
            self.models = Some(match result {
                Ok(listed) => listed.map_err(|e| e.to_string()),
                Err(()) => Err(tl!("Listing the models failed. This is a bug.").to_owned()),
            });
        }
        if let Some(result) = self.testing.as_ref().and_then(Job::poll) {
            self.testing = None;
            self.tested = Some(match result {
                Ok(Ok((model, millis))) => {
                    Ok(fmt(tl!("{model} answered in {seconds} s."), &[("model", &model), ("seconds", &format!("{:.1}", millis as f64 / 1000.0))]))
                }
                Ok(Err(e)) => Err(e.to_string()),
                Err(()) => Err(tl!("The test failed. This is a bug.").to_owned()),
            });
        }
    }
}

/// Ask the provider the preferences name for its models.
fn list(backend: &AiBackend, prefs: &AiPrefs, ctx: Option<egui::Context>) -> Result<Listing, AiError> {
    let config = backend.config(prefs)?;
    let transport = backend.transport.clone();
    Ok(Job::start(ctx, move |_| xmlcraft_ai::list_models(&*transport, &config)))
}

/// Send one small question, to see that an answer comes.
fn test(backend: &AiBackend, prefs: &AiPrefs, ctx: Option<egui::Context>) -> Result<Testing, AiError> {
    let config = backend.config(prefs)?;
    let transport = backend.transport.clone();
    Ok(Job::start(ctx, move |watch| {
        let started = Instant::now();
        let prompt = Prompt::new("You are a connection test.", "Reply with the word OK and nothing else.");
        let reply = xmlcraft_ai::complete(&*transport, &config, &prompt, &watch.stop, &mut |_| {})?;
        let model = if reply.model.is_empty() { config.model.clone() } else { reply.model };
        Ok((model, u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)))
    }))
}

impl XmlCraftApp {
    /// Open Preferences on the AI page.
    pub fn open_ai_settings(&mut self) {
        self.preferences_page = crate::preferences::Page::Ai;
        self.dialog = Some(crate::dialog::Dialog::Preferences);
    }

    pub(crate) fn ai_page(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.ai.page.about != self.ai.prefs.provider {
            self.ai.page.about.clone_from(&self.ai.prefs.provider);
            self.ai.page.forget();
        }
        self.ai.page.collect();
        kit::help(ui, tl!("Text is sent to an AI provider only when you press a button that says so, and you can see what is sent."));
        ui.add_space(6.0);
        self.provider_row(ui);
        let chosen = Provider::from_id(&self.ai.prefs.provider);
        // (With a key of one's own already found, there is nothing left to set up.)
        if chosen.is_none() && !self.ai.shown_config().is_ok_and(|c| c.key.is_some()) {
            kit::help(ui, tl!("To use an account of your own, choose its provider and paste the key."));
        }
        if chosen == Some(Provider::Custom) {
            kit::row(ui, tl!("Address"), tl!("Where your server answers, for example http://localhost:11434 for Ollama."), |ui| {
                let field = egui::TextEdit::singleline(&mut self.ai.prefs.address).desired_width(320.0).font(theme::mono(12.0));
                ui.add(field.hint_text("http://localhost:11434"));
            });
        }
        if let Some(provider) = chosen {
            self.key_row(ui, provider);
        }
        self.model_row(ui, &ctx);
        kit::row(ui, tl!("Try it"), tl!("Sends one short test question, nothing of your documents."), |ui| {
            ui.horizontal(|ui| {
                let busy = self.ai.page.testing.is_some();
                ui.add_enabled_ui(!busy, |ui| {
                    if kit::pill(ui, PillKind::Secondary, Some("send"), tl!("Send a test question")).clicked() {
                        self.ai.page.tested = None;
                        match test(&self.ai.backend, &self.ai.prefs, Some(ctx.clone())) {
                            Ok(job) => self.ai.page.testing = Some(job),
                            Err(e) => self.ai.page.tested = Some(Err(e.to_string())),
                        }
                    }
                });
                if busy {
                    ui.spinner();
                }
            });
            match &self.ai.page.tested {
                Some(Ok(said)) => kit::banner(ui, Tone::Good, said),
                Some(Err(why)) => kit::banner(ui, Tone::Bad, why),
                None => {}
            }
        });
        kit::row(ui, tl!("Free gateway"), tl!("Without a key of your own, requests go to Kilo's free gateway."), |ui| {
            let mut ask = !self.ai.prefs.free_gateway_allowed;
            ui.add(widgets::checkbox(&mut ask, tl!("Warn me before anything is sent to it")));
            self.ai.prefs.free_gateway_allowed = !ask;
        });
    }

    fn provider_row(&mut self, ui: &mut egui::Ui) {
        let now = match self.ai.shown_config() {
            // A key set for another tool is used too: say whose account is asked and where its key was found.
            Ok(config) if config.key_source == KeySource::Environment => fmt(
                tl!("Now: {provider}, {model}, with the key in {variable}"),
                &[("provider", config.provider.label()), ("model", &config.model), ("variable", config.provider.key_variable())],
            ),
            Ok(config) => fmt(tl!("Now: {provider}, {model}"), &[("provider", config.provider.label()), ("model", &config.model)]),
            // "Enter one in Preferences → AI" is no help on that very page.
            Err(e) => match Provider::from_id(&self.ai.prefs.provider).filter(|p| !p.keyless() && !self.has_ai_key(*p)) {
                Some(_) => tl!("No key yet: paste one below.").to_owned(),
                None => e.to_string(),
            },
        };
        kit::row(ui, tl!("Provider"), &now, |ui| {
            let automatic = tl!("Automatic: your key, else the free gateway");
            let shown = Provider::from_id(&self.ai.prefs.provider).map_or(automatic, Provider::label);
            let before = self.ai.prefs.provider.clone();
            egui::ComboBox::from_id_salt("xmlcraft-ai-provider").selected_text(shown).width(360.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.ai.prefs.provider, String::new(), automatic);
                for provider in Provider::ALL {
                    ui.selectable_value(&mut self.ai.prefs.provider, provider.id().to_owned(), provider.label());
                }
            });
            if before != self.ai.prefs.provider {
                // Another provider has other models.
                self.ai.prefs.model.clear();
            }
        });
    }

    /// Whether there is a key for `provider`, saved or in the environment.
    fn has_ai_key(&self, provider: Provider) -> bool {
        self.ai.prefs.saved_keys.iter().any(|id| id == provider.id())
            || (self.ai.backend.environment)(provider.key_variable()).is_some_and(|v| !v.trim().is_empty())
    }

    fn key_row(&mut self, ui: &mut egui::Ui, provider: Provider) {
        let variable = provider.key_variable();
        let from_environment = (self.ai.backend.environment)(variable).is_some_and(|v| !v.trim().is_empty());
        let saved = self.ai.prefs.saved_keys.iter().any(|id| id == provider.id());
        let help = fmt(
            tl!("Kept in the system keychain, never in the settings file. {variable} is read too, and comes after a saved key."),
            &[("variable", variable)],
        );
        kit::row(ui, tl!("API key"), &help, |ui| {
            if saved {
                ui.horizontal(|ui| {
                    ui.label(tl!("A key is saved."));
                    if kit::pill(ui, PillKind::Ghost, Some("trash-2"), tl!("Remove")).clicked() {
                        self.ai.keys_changed();
                        match self.ai.backend.keys.delete(provider) {
                            Ok(()) => {
                                self.ai.prefs.saved_keys.retain(|id| id != provider.id());
                                self.ai.page.key_note = None;
                            }
                            Err(why) => self.ai.page.key_note = Some((Tone::Bad, why)),
                        }
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    let field = egui::TextEdit::singleline(&mut self.ai.page.key).password(true).desired_width(280.0);
                    let field = ui.add(field.hint_text(if from_environment { tl!("read from the environment") } else { tl!("paste your key") }));
                    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let can_save = !self.ai.page.key.trim().is_empty();
                    let pressed = ui.add_enabled_ui(can_save, |ui| kit::pill(ui, PillKind::Secondary, None, tl!("Save key"))).inner.clicked();
                    if can_save && (pressed || entered) {
                        self.save_ai_key(provider);
                    }
                });
            }
            if let Some((tone, note)) = &self.ai.page.key_note {
                kit::banner(ui, *tone, note);
            }
        });
    }

    fn save_ai_key(&mut self, provider: Provider) {
        // A pasted "Bearer …" or half a sentence is caught here, not by the provider's "unauthorized".
        let typed = self.ai.page.key.trim();
        let Some(key) = Secret::new(typed).filter(|_| typed.chars().all(|c| c.is_ascii_graphic())) else {
            self.ai.page.key_note = Some((Tone::Bad, tl!("That is not a key: a key has no spaces and only plain characters.").to_owned()));
            return;
        };
        self.ai.keys_changed();
        match self.ai.backend.keys.set(provider, &key) {
            Ok(()) => {
                self.ai.page.key.clear();
                self.ai.page.key_note = None;
                if !self.ai.prefs.saved_keys.iter().any(|id| id == provider.id()) {
                    self.ai.prefs.saved_keys.push(provider.id().to_owned());
                }
            }
            Err(why) => self.ai.page.key_note = Some((Tone::Bad, why)),
        }
    }

    fn model_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let usual = self
            .ai
            .shown_config()
            .map_or_else(|_| Provider::from_id(&self.ai.prefs.provider).map(|p| p.default_model().to_owned()).unwrap_or_default(), |c| c.model);
        kit::row(ui, tl!("Model"), tl!("Left empty, the provider's usual model is used."), |ui| {
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut self.ai.prefs.model).desired_width(280.0).font(theme::mono(12.0));
                ui.add(field.hint_text(usual));
                let busy = self.ai.page.listing.is_some();
                ui.add_enabled_ui(!busy, |ui| {
                    if kit::pill(ui, PillKind::Secondary, Some("list"), tl!("List models")).clicked() {
                        self.ai.page.models = None;
                        match list(&self.ai.backend, &self.ai.prefs, Some(ctx.clone())) {
                            Ok(job) => self.ai.page.listing = Some(job),
                            Err(e) => self.ai.page.models = Some(Err(e.to_string())),
                        }
                    }
                });
                if busy {
                    ui.spinner();
                }
            });
            match &self.ai.page.models {
                Some(Ok(models)) => {
                    let count = plural(models.len(), tl!("Choose from {count} model"), tl!("Choose from {count} models"));
                    egui::ComboBox::from_id_salt("xmlcraft-ai-models").selected_text(count).width(360.0).show_ui(ui, |ui| {
                        for name in models.iter().take(SHOWN_MODELS) {
                            ui.selectable_value(&mut self.ai.prefs.model, name.clone(), name);
                        }
                    });
                }
                Some(Err(why)) => kit::banner(ui, Tone::Bad, why),
                None => {}
            }
        });
    }
}
