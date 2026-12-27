//! Preferences: the settings the app keeps between runs, in one window. Theme, the size of the editor's text, validating while typing,
//! installed fonts for other scripts, what Entry Helpers insert, the cache of downloaded schemas, and the catalogs the person named. Everything here takes
//! effect at once; there is nothing to apply or cancel.

use crate::XmlCraftApp;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, PillKind};
use crate::theme::ThemePreference;
use crate::widgets;
use xmlcraft_text::eol::Eol;

/// The page of the Preferences window that is shown (the one shown last, while the app runs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Page {
    #[default]
    Appearance,
    Editing,
    Schemas,
    Ai,
    Keyboard,
}

impl XmlCraftApp {
    /// Use the catalog at `path`, before the schemas that ship with the app (a path that is listed already is not added twice).
    pub fn add_user_catalog(&mut self, path: &str) {
        // The path is kept exactly as it was chosen (a file name may begin or end with a space); only nothing at all is refused.
        if path.trim().is_empty() || self.user_catalogs.iter().any(|p| p == path) {
            return;
        }
        self.user_catalogs.push(path.to_owned());
        self.catalogs_changed();
    }

    /// Stop using the catalog at `index` of [`XmlCraftApp::user_catalogs`].
    pub fn remove_user_catalog(&mut self, index: usize) {
        if index < self.user_catalogs.len() {
            self.user_catalogs.remove(index);
            self.catalogs_changed();
        }
    }

    /// Whether characters the app's fonts lack are drawn with a font installed on this computer (Preferences ▸ Appearance).
    pub fn system_fonts(&self) -> bool {
        self.system_fonts
    }

    /// Turn the installed-font fallback on or off; it takes effect at the next frame (and stays off with
    /// `XMLCRAFT_SYSTEM_FONTS=0`).
    pub fn set_system_fonts(&mut self, on: bool) {
        self.system_fonts = on;
        if let Some(ctx) = &self.ctx {
            crate::system_fonts::install(ctx, on);
        }
    }

    /// The catalogs the person named.
    pub fn user_catalogs(&self) -> &[String] {
        &self.user_catalogs
    }

    /// The resolvers made from now on use the catalogs as they are, and what was asked for before is asked for again: a schema that no
    /// catalog knew may be found now.
    pub(crate) fn catalogs_changed(&mut self) {
        self.network.set_user_catalogs(self.user_catalogs.clone());
        self.forget_schema_requests();
    }

    /// Delete the downloaded schemas; they are downloaded again when a document names one.
    pub fn clear_download_cache(&mut self) {
        let removed = self.network.clear_cache();
        self.status = plural(removed, tl!("Deleted {count} downloaded file"), tl!("Deleted {count} downloaded files"));
        self.forget_schema_requests();
    }

    pub(crate) fn show_preferences(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.take() else { return };
        let (done, closed) = kit::dialog(
            ctx,
            "xmlcraft-preferences",
            560.0,
            "settings",
            tl!("Preferences"),
            tl!("Every change takes effect at once and is kept for the next time."),
            |ui| self.preferences_ui(ctx, ui),
        );
        if !done && !closed {
            self.dialog = Some(dialog);
        }
    }

    fn preferences_ui(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let top = ui.cursor().top();
        kit::segmented(
            ui,
            &mut self.preferences_page,
            &[
                (Page::Appearance, tl!("Appearance")),
                (Page::Editing, tl!("Editing")),
                (Page::Schemas, tl!("Schemas")),
                (Page::Ai, tl!("AI")),
                (Page::Keyboard, tl!("Keyboard")),
            ],
        );
        ui.add_space(10.0);
        if self.preferences_page == Page::Keyboard {
            self.keyboard_header(ui);
        }
        // A page scrolls in a low window; Done stays in sight below it.
        let room = kit::dialog_room(ui) - kit::FOOTER_HEIGHT - (ui.cursor().top() - top);
        kit::show_overflow(ui);
        let scroll = egui::ScrollArea::vertical()
            .id_salt(("preferences", self.preferences_page))
            .max_height(room)
            .min_scrolled_height(room)
            .auto_shrink([false, true]);
        scroll.show(ui, |ui| match self.preferences_page {
            Page::Appearance => self.appearance_page(ui),
            Page::Editing => self.editing_page(ui),
            Page::Schemas => self.schemas_page(ctx, ui),
            Page::Ai => self.ai_page(ui),
            Page::Keyboard => self.keyboard_page(ui),
        });
        kit::close_footer(ui, tl!("Done"))
    }

    fn appearance_page(&mut self, ui: &mut egui::Ui) {
        kit::row(ui, tl!("Theme"), "", |ui| {
            kit::segmented(
                ui,
                &mut self.theme_preference,
                &[(ThemePreference::System, tl!("System")), (ThemePreference::Light, tl!("Light")), (ThemePreference::Dark, tl!("Dark"))],
            );
        });
        kit::row(ui, tl!("Editor text size"), tl!("Also in the View menu: Zoom In, Zoom Out and Actual Size."), |ui| {
            ui.horizontal(|ui| {
                if crate::icons::button(ui, "minus", 28.0, false, tl!("Zoom Out")).clicked() {
                    self.zoom_editor(Some(-1));
                }
                ui.label(format!("{}%", (self.editor_zoom() * 100.0).round() as i32));
                if crate::icons::button(ui, "plus", 28.0, false, tl!("Zoom In")).clicked() {
                    self.zoom_editor(Some(1));
                }
                if kit::pill(ui, PillKind::Ghost, None, tl!("Actual Size")).clicked() {
                    self.zoom_editor(None);
                }
            });
        });
        kit::row(
            ui,
            tl!("Other scripts"),
            tl!(
                "Chinese, Japanese, Korean, Arabic, Hebrew, Indic and other text the app's fonts lack is drawn with a font installed on this computer."
            ),
            |ui| {
                let mut on = self.system_fonts;
                ui.add_enabled_ui(crate::system_fonts::allowed(), |ui| {
                    ui.add(widgets::checkbox(&mut on, tl!("Use installed fonts")));
                });
                if on != self.system_fonts {
                    self.set_system_fonts(on);
                }
                if !crate::system_fonts::allowed() {
                    // The web build reads no installed fonts; elsewhere only the environment switch turns them off.
                    ui.label(if cfg!(target_arch = "wasm32") {
                        tl!("Not available in the browser: it has no installed fonts to read.")
                    } else {
                        tl!("Turned off by XMLCRAFT_SYSTEM_FONTS=0.")
                    });
                } else if self.system_fonts {
                    let mut names: Vec<String> =
                        crate::system_fonts::in_use().into_iter().filter_map(|(_, face)| face.map(|(family, _)| family)).collect();
                    names.sort();
                    names.dedup();
                    if !names.is_empty() {
                        ui.label(fmt(tl!("In use: {fonts}"), &[("fonts", &names.join(", "))]));
                    }
                }
            },
        );
        kit::row(ui, tl!("Display"), tl!("What the editor shows. Also in the View menu."), |ui| {
            ui.add(widgets::checkbox(&mut self.show_whitespace, tl!("Show whitespace and line endings")));
            ui.add(widgets::checkbox(&mut self.indent_guides, tl!("Indentation guides")));
            ui.add(widgets::checkbox(&mut self.soft_wrap, tl!("Soft wrap long lines")));
        });
    }

    fn editing_page(&mut self, ui: &mut egui::Ui) {
        let mut editor = self.session.editor_preferences().clone();
        kit::row(ui, tl!("Indentation"), tl!("For new documents and files that are not indented. An indented file keeps its own."), |ui| {
            let mut indent = (editor.use_tabs, editor.indent_size);
            let tabs = (true, editor.indent_size);
            let choices = [((false, 2), tl!("2 spaces")), ((false, 4), tl!("4 spaces")), ((false, 8), tl!("8 spaces")), (tabs, tl!("Tabs"))];
            if kit::segmented_fit(ui, &mut indent, &choices) {
                (editor.use_tabs, editor.indent_size) = indent;
            }
        });
        kit::row(ui, tl!("Tab width"), tl!("How wide a tab character is shown."), |ui| {
            kit::segmented_fit(ui, &mut editor.tab_width, &[(2, tl!("2 columns")), (4, tl!("4 columns")), (8, tl!("8 columns"))]);
        });
        kit::row(ui, tl!("New documents"), tl!("How their lines end. A file keeps its own."), |ui| {
            kit::segmented(ui, &mut editor.new_line_ending, &[(Eol::Lf, "LF"), (Eol::CrLf, "CRLF"), (Eol::Cr, "CR")]);
        });
        kit::row(ui, tl!("Typing"), tl!("What the editor writes for you as you type."), |ui| {
            ui.add(widgets::checkbox(&mut editor.auto_pair, tl!("Pair quotes and brackets")));
            ui.add(widgets::checkbox(&mut editor.auto_close, tl!("Write end tags")));
        });
        if editor != *self.session.editor_preferences() {
            self.session.set_editor_preferences(editor);
        }
        kit::row(ui, tl!("Validation"), tl!("A document that names a grammar is checked in the background after you stop typing."), |ui| {
            ui.add(widgets::checkbox(&mut self.validate_typing, tl!("Validate while typing")));
            ui.add_enabled_ui(self.validate_typing, |ui| {
                let mut delay = self.validate_delay.as_millis();
                let choices = [(300, tl!("After 0.3 s")), (700, tl!("After 0.7 s")), (2000, tl!("After 2 s"))];
                if kit::segmented_fit(ui, &mut delay, &choices) {
                    self.validate_delay = std::time::Duration::from_millis(u64::try_from(delay).unwrap_or(700));
                }
            });
        });
        kit::row(ui, tl!("Entry Helpers"), tl!("Inserting an element also writes what its declaration requires."), |ui| {
            ui.add(widgets::checkbox(&mut self.entry_mandatory, tl!("Insert required content")));
        });
    }

    fn schemas_page(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let stats = self.network.cache_stats();
        kit::row(ui, tl!("Downloaded files"), tl!("Schemas and DTDs kept so that they are not downloaded again."), |ui| {
            ui.horizontal(|ui| {
                let files = plural(stats.entries, tl!("{count} file"), tl!("{count} files"));
                ui.label(fmt(tl!("{files}, {size}"), &[("files", &files), ("size", &human_size(stats.bytes))]));
                ui.add_enabled_ui(stats.entries > 0, |ui| {
                    if kit::pill(ui, PillKind::Secondary, Some("trash-2"), tl!("Clear Cache")).clicked() {
                        self.clear_download_cache();
                    }
                });
            });
        });
        if let Some(limit) = self.network.cache_limit() {
            kit::row(ui, tl!("Size limit"), tl!("Past it, the files downloaded longest ago are deleted."), |ui| {
                const MB: u64 = 1024 * 1024;
                let mut chosen = limit;
                let choices = [(64 * MB, tl!("64 MB")), (256 * MB, tl!("256 MB")), (1024 * MB, tl!("1 GB"))];
                if kit::segmented_fit(ui, &mut chosen, &choices) && chosen != limit {
                    self.network.set_cache_limit(chosen);
                }
            });
        }
        kit::row(ui, tl!("Local network"), tl!("When off, a document cannot make the app ask a server on your own network for a file."), |ui| {
            let mut on = self.network.private_hosts();
            ui.add(widgets::checkbox(&mut on, tl!("Download schemas from this computer and the local network")));
            if on != self.network.private_hosts() {
                self.network.set_private_hosts(on);
                self.forget_schema_requests();
            }
        });
        kit::row(ui, tl!("Catalogs"), tl!("OASIS catalogs you add are consulted before the schemas that ship with the app."), |ui| {
            let mut remove = None;
            let mut open = None;
            for (i, path) in self.user_catalogs.clone().iter().enumerate() {
                let view = self.catalog_view(path);
                ui.horizontal(|ui| {
                    if crate::icons::button(ui, "x", 24.0, false, &fmt(tl!("Remove {path}"), &[("path", path)])).clicked() {
                        remove = Some(i);
                    }
                    if crate::icons::button(ui, "external-link", 24.0, false, &fmt(tl!("Open {path}"), &[("path", path)])).clicked() {
                        open = Some(path.clone());
                    }
                    ui.add(egui::Label::new(path.as_str()).truncate());
                });
                catalog_state(ui, &view.state);
            }
            if let Some(i) = remove {
                self.remove_user_catalog(i);
            }
            if let Some(path) = open {
                self.dialog = None;
                self.open_path(std::path::Path::new(&path));
            }
            ui.horizontal(|ui| {
                if kit::pill(ui, PillKind::Secondary, Some("plus"), tl!("Add Catalog…")).clicked() {
                    self.pick_catalog(ctx);
                }
                if kit::pill(ui, PillKind::Secondary, Some("book-open"), tl!("New Mapping…")).clicked() {
                    self.open_map_schema();
                }
            });
        });
    }
}

/// The most entries of a catalog listed on hover.
const SHOWN_ENTRIES: usize = 30;

/// Under a catalog's path: how much it maps (hover: what), or why it is not used.
fn catalog_state(ui: &mut egui::Ui, state: &Result<(Vec<xmlcraft_engine::catalog_edit::Listed>, Vec<String>), String>) {
    let warn = ui.visuals().warn_fg_color;
    match state {
        Err(why) => {
            ui.add(egui::Label::new(egui::RichText::new(fmt(tl!("Not used: {why}"), &[("why", why)])).small().color(warn)).wrap());
        }
        Ok((entries, warnings)) => {
            let count = plural(entries.len(), tl!("{count} entry"), tl!("{count} entries"));
            let mut lines: Vec<String> = entries.iter().take(SHOWN_ENTRIES).map(|e| format!("{} {} → {}", e.kind, e.key, e.target)).collect();
            if entries.len() > SHOWN_ENTRIES {
                lines.push("…".to_owned());
            }
            let response = ui.add(egui::Label::new(egui::RichText::new(count).small().weak()));
            if !lines.is_empty() {
                response.on_hover_text(lines.join("\n"));
            }
            for warning in warnings.iter().take(3) {
                ui.add(egui::Label::new(egui::RichText::new(warning).small().color(warn)).wrap());
            }
        }
    }
}

/// A size in bytes as a person reads it.
pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_written_with_the_unit_it_needs() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
        assert!(human_size(u64::MAX).ends_with("GB"));
    }
}
