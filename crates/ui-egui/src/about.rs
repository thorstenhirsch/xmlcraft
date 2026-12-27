//! The About window: what XmlCraft is, who made it and what it carries. The facts are compiled into the binary
//! (`xmlcraft_engine::about`): nothing is read at run time, and the links open only when clicked.

use egui::vec2;
use xmlcraft_engine::about::{
    CONTRIBUTORS_JSON, Credits, NOTICE, REPOSITORY, SchemaSet, credits_from, licence_text, schema_sets, set_licences, shown_name,
};

use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit;
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, widgets};

/// The state of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AboutForm {
    credits: Credits,
    real_names: bool,
    tab: Tab,
}

/// What the window shows under the description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Credits,
    Schemas,
    ThirdParty,
}

impl XmlCraftApp {
    /// Show the About window.
    pub(crate) fn open_about(&mut self) {
        self.open_about_with_credits(CONTRIBUTORS_JSON);
    }

    /// Show the About window with the credits in `json` (what `cargo xtask contributors` writes) instead of the ones compiled in. For
    /// tests: the credits of a build are the history of the repository.
    pub fn open_about_with_credits(&mut self, json: &str) {
        self.dialog = Some(Dialog::About(Box::new(AboutForm { credits: credits_from(json), real_names: false, tab: Tab::Credits })));
    }

    /// Draw the window; it closes with the button, Escape or a click outside.
    pub(crate) fn show_about(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let version = fmt(tl!("Version {version}"), &[("version", crate::VERSION)]);
        let (close, closed) = kit::dialog(ctx, "xmlcraft-about", 560.0, "info", tl!("About XmlCraft"), &version, |ui| match &mut dialog {
            Dialog::About(form) => form_ui(ui, form),
            _ => false,
        });
        if !close && !closed {
            self.dialog = Some(dialog);
        }
    }
}

fn form_ui(ui: &mut egui::Ui, form: &mut AboutForm) -> bool {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = kit::GAP_GROUP;
        ui.add(egui::Image::new(egui::include_image!("../../../assets/app-icon/xmlcraft.svg")).fit_to_exact_size(vec2(56.0, 56.0)));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(egui::RichText::new(tl!("An open-source, clean-room XML editor")).font(theme::medium(13.5)).color(t.text));
            ui.label(egui::RichText::new(tl!("MIT or Apache-2.0, at your option")).font(theme::regular(12.0)).color(t.text_muted));
            ui.label(egui::RichText::new("© 2026 Thorsten Hirsch and the XmlCraft contributors").font(theme::regular(12.0)).color(t.text_muted));
        });
    });
    ui.add_space(kit::GAP);
    ui.add(
        egui::Label::new(
            egui::RichText::new(tl!(
                "Independent. XmlCraft is not affiliated with any commercial XML editor vendor. It is built from public specifications and black-box behaviour."
            ))
            .font(theme::regular(11.5))
            .color(t.text_faint),
        )
        .wrap(),
    );
    ui.add_space(kit::GAP);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = kit::GAP_GROUP;
        ui.hyperlink_to(tl!("Source code"), REPOSITORY);
        ui.hyperlink_to(tl!("MIT licence"), format!("{REPOSITORY}/blob/main/LICENSE-MIT"));
        ui.hyperlink_to(tl!("Apache licence"), format!("{REPOSITORY}/blob/main/LICENSE-APACHE"));
    });
    ui.add_space(kit::GAP_GROUP);
    let tabs = [(Tab::Credits, tl!("Credits")), (Tab::Schemas, tl!("Bundled schemas")), (Tab::ThirdParty, tl!("Third-party material"))];
    kit::segmented(ui, &mut form.tab, &tabs);
    ui.add_space(8.0);
    // A fixed height: the window does not change size while its text is laid out, so what is under the pointer stays there.
    egui::ScrollArea::vertical().min_scrolled_height(280.0).max_height(280.0).auto_shrink([false, false]).show(ui, |ui| match form.tab {
        Tab::Credits => credits(ui, &t, form),
        Tab::Schemas => bundled(ui, &t),
        Tab::ThirdParty => {
            widgets::section_title(ui, tl!("Third-party material"));
            ui.label(egui::RichText::new(NOTICE).font(theme::mono(10.5)).color(t.text_muted));
        }
    });
    kit::close_footer(ui, tl!("OK"))
}

fn credits(ui: &mut egui::Ui, t: &Tokens, form: &mut AboutForm) {
    widgets::section_title(ui, tl!("Contributors"));
    if form.credits.contributors.is_empty() {
        ui.label(egui::RichText::new(tl!("No contributors are listed in this build.")).font(theme::regular(12.5)).color(t.text_muted));
    }
    if form.credits.contributors.iter().any(|c| c.real_name.is_some()) {
        ui.add(widgets::checkbox(&mut form.real_names, tl!("Show the real names people gave")));
    }
    for c in &form.credits.contributors {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(shown_name(c, form.real_names)).font(theme::medium(12.5)).color(t.text));
            let detail = fmt(
                tl!("{prs} pull requests, {commits} commits, +{added} −{deleted} lines"),
                &[
                    ("prs", &c.prs.to_string()),
                    ("commits", &c.commits.to_string()),
                    ("added", &c.lines_added.to_string()),
                    ("deleted", &c.lines_deleted.to_string()),
                ],
            );
            ui.label(egui::RichText::new(detail).font(theme::regular(11.5)).color(t.text_faint));
        });
    }
    if !form.credits.models.is_empty() {
        ui.add_space(8.0);
        widgets::section_title(ui, tl!("AI models"));
        ui.label(egui::RichText::new(tl!("Named as co-authors of commits.")).font(theme::regular(11.5)).color(t.text_muted));
        for m in &form.credits.models {
            ui.label(
                egui::RichText::new(fmt(tl!("{name}: {commits} commits"), &[("name", &m.name), ("commits", &m.commits.to_string())]))
                    .font(theme::regular(12.5))
                    .color(t.text),
            );
        }
    }
}

/// The bundled schemas: each publisher's set with its licence, its files and the text of the licence.
fn bundled(ui: &mut egui::Ui, t: &Tokens) {
    widgets::section_title(ui, tl!("Bundled schemas"));
    let note = tl!("Unmodified files of their publishers, each set under its publisher's licence.");
    ui.label(egui::RichText::new(note).font(theme::regular(11.5)).color(t.text_muted));
    for set in schema_sets() {
        egui::CollapsingHeader::new(egui::RichText::new(set_heading(set)).font(theme::medium(12.5)).color(t.text))
            .id_salt(("xmlcraft-about-set", set.name))
            .show(ui, |ui| set_ui(ui, t, set));
    }
}

fn set_heading(set: &SchemaSet) -> String {
    let count = set.files.len().to_string();
    let licences: Vec<&str> = set_licences(set).iter().map(|l| licence_name(l.licence)).collect();
    let licence = licences.join(", ");
    fmt(tl!("{title}: {licence}, {count} files"), &[("title", set.title), ("licence", &licence), ("count", &count)])
}

/// A licence as a reader is shown it. A `LicenseRef-` name says nothing to a reader: the licence is the publisher's own notice, whose
/// text is below.
fn licence_name(licence: &'static str) -> &'static str {
    if licence.starts_with("LicenseRef-") { tl!("publisher's own notice") } else { licence }
}

fn set_ui(ui: &mut egui::Ui, t: &Tokens, set: &SchemaSet) {
    ui.add(egui::Label::new(egui::RichText::new(set.author).font(theme::regular(11.5)).color(t.text_muted)).wrap());
    let licences = set_licences(set);
    for licence in &licences {
        // With more than one licence in a set, each text says which it is.
        let heading = if licences.len() > 1 {
            fmt(tl!("Licence text: {licence}"), &[("licence", licence_name(licence.licence))])
        } else {
            tl!("Licence text").to_owned()
        };
        egui::CollapsingHeader::new(heading).id_salt(("xmlcraft-about-licence", set.name, licence.licence_file)).show(ui, |ui| {
            // Read when it is asked for: the bundle is inflated one file at a time.
            let id = egui::Id::unique("xmlcraft-about-licence-text").with(licence.licence_file);
            let text = ui.data_mut(|d| d.get_temp::<std::sync::Arc<String>>(id)).unwrap_or_else(|| {
                let text = std::sync::Arc::new(licence_text(licence.licence_file).unwrap_or_default());
                ui.data_mut(|d| d.insert_temp(id, std::sync::Arc::clone(&text)));
                text
            });
            ui.add(egui::Label::new(egui::RichText::new(text.as_str()).font(theme::mono(10.5)).color(t.text_muted)).wrap());
        });
    }
    for file in set.files {
        let row = ui.label(egui::RichText::new(file.path).font(theme::mono(10.5)).color(t.text_muted));
        let licence = file.own_licence.map_or(set.licence, |own| own.licence);
        row.on_hover_text(format!("{}\n{}\n{}", file.title, file.url, licence_name(licence)));
    }
}
