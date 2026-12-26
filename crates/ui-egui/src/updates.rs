//! Help ▸ Check for Updates. Choosing it is what starts the request (AGENTS.md §4): nothing is asked at startup or in the background, and
//! nothing is downloaded or installed. A newer release is got from its page in the browser.

use xmlcraft_engine::update::{RELEASES_PAGE, Update, check};

use crate::dialog::Dialog;
use crate::http_pane::Outcome;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::{VERSION, XmlCraftApp};

/// The state of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateForm {
    /// The question that is awaited.
    serial: u64,
    /// The answer, once it is there.
    answer: Option<Result<Update, String>>,
}

impl XmlCraftApp {
    /// Ask what the newest release is and show the window that says it.
    pub(crate) fn check_for_updates(&mut self) {
        let serial = self.next_http_serial();
        let answer = match self.network.client() {
            None => Some(Err(tl!("This program has no network client, so GitHub is not asked.").to_owned())),
            Some(client) => self
                .spawn_http(move || {
                    let result = xmlcraft_engine::guard(|| check(client.as_ref(), VERSION))
                        .unwrap_or_else(|_| Err("asking for the newest release failed (a bug); nothing was changed".to_owned()));
                    Outcome::Update { serial, result }
                })
                .err()
                .map(Err),
        };
        self.dialog = Some(Dialog::Updates(Box::new(UpdateForm { serial, answer })));
    }

    /// The answer to question `serial`: the window that asked it shows it; one that was closed or has asked again does not.
    pub(crate) fn update_answered(&mut self, serial: u64, result: Result<Update, String>) {
        if let Some(Dialog::Updates(form)) = &mut self.dialog
            && form.serial == serial
        {
            form.answer = Some(result);
        }
    }

    /// Draw the window; it closes with its button, Escape or a click outside.
    pub(crate) fn show_updates(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Updates(form)) = &self.dialog else { return };
        let answer = form.answer.clone();
        let subtitle = tl!("GitHub is asked for the newest release; nothing else is sent.");
        let (close, closed) = kit::dialog(ctx, "xmlcraft-updates", 420.0, "external-link", tl!("Check for Updates"), subtitle, |ui| {
            let t = Tokens::get(ui.ctx());
            let say = |ui: &mut egui::Ui, text: &str| ui.label(egui::RichText::new(text).font(theme::regular(13.0)).color(t.text));
            match &answer {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        say(ui, tl!("Asking GitHub…"));
                    });
                    kit::close_footer(ui, tl!("Cancel"))
                }
                Some(Ok(update)) if update.newer => {
                    say(ui, &fmt(tl!("XmlCraft {latest} is available. This is {current}."), &[("latest", &update.latest), ("current", VERSION)]));
                    match kit::footer(ui, tl!("Close"), tl!("Open Release Page"), Some("external-link"), true, "") {
                        kit::Footer::Nothing => false,
                        kit::Footer::Cancel => true,
                        kit::Footer::Primary => {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(RELEASES_PAGE));
                            true
                        }
                    }
                }
                Some(Ok(_)) => {
                    say(ui, &fmt(tl!("XmlCraft {current} is the newest version."), &[("current", VERSION)]));
                    kit::close_footer(ui, tl!("OK"))
                }
                Some(Err(why)) => {
                    kit::banner(ui, Tone::Warn, why);
                    kit::close_footer(ui, tl!("OK"))
                }
            }
        });
        if close || closed {
            self.dialog = None;
        }
    }
}
