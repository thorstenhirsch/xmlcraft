//! What each registered command does in this frontend (`xmlcraft_engine::commands` says what it is called, where it appears,
//! which key runs it and when it is enabled).
//!
//! Menus, keyboard shortcuts, the palette and automation (the control channel) all call [`XmlCraftApp::execute`].

use egui::{Key, Modifiers};
use xmlcraft_engine::commands::{self, COMMANDS, CommandSpec, Kind, Shortcut};
use xmlcraft_engine::folding::FoldAction;
use xmlcraft_format::sort::KeyOrder;

use crate::after_analysis::Then;
use crate::i18n::tl;
use crate::split::Orientation;
use crate::theme::ThemePreference;
use crate::{Panel, XmlCraftApp};

/// Whether shortcuts are written the macOS way (`⇧⌘S`) rather than `Ctrl+Shift+S`. egui knows the platform from the build target,
/// and on the web from the browser's user agent.
pub(crate) fn mac_shortcuts(ctx: &egui::Context) -> bool {
    ctx.os() == egui::os::OperatingSystem::Mac
}

/// How `s` is written on this platform.
pub(crate) fn shortcut_label(ctx: &egui::Context, s: Shortcut) -> String {
    s.label(mac_shortcuts(ctx))
}

/// How a registered command's shortcut (the person's, or its own) is written on this platform ("" without one).
pub(crate) fn command_shortcut_label(ctx: &egui::Context, id: &str) -> String {
    let chosen = crate::shortcuts::published(ctx);
    commands::command(id).and_then(|c| chosen.of(c)).map(|s| shortcut_label(ctx, s)).unwrap_or_default()
}

/// The egui key and modifiers for a registry shortcut on this platform (`mac`: macOS); `None` for a key name egui does not know.
pub(crate) fn egui_shortcut(s: Shortcut, mac: bool) -> Option<egui::KeyboardShortcut> {
    let key = Key::from_name(s.key)?;
    let mut modifiers = Modifiers::NONE;
    if s.command {
        modifiers |= Modifiers::COMMAND;
    }
    if s.shift {
        modifiers |= Modifiers::SHIFT;
    }
    // ⌃ on macOS (Ctrl elsewhere); `ctrl_on_mac` only on macOS.
    if s.mac_ctrl || (mac && s.ctrl_on_mac) {
        modifiers |= Modifiers::CTRL;
    }
    if s.alt {
        modifiers |= Modifiers::ALT;
    }
    Some(egui::KeyboardShortcut::new(modifiers, key))
}

impl XmlCraftApp {
    /// Whether a registered command can run now. The engine judges the documents; state it cannot see is checked here.
    pub fn command_enabled(&self, spec: &CommandSpec) -> bool {
        let enabled = commands::is_enabled(spec, &self.session);
        match spec.id {
            // Only an XML document can name a schema, and only one that does.
            "xml.load_schema" | "xml.schema_resolution" => {
                enabled && self.active_doc_kind() == Some(xmlcraft_engine::doc_kind::DocKind::Xml) && self.active_schema_link().is_some()
            }
            // Nothing to close without a folder. (Validate Project and Find in Schemas then show the panel that offers to open one.)
            "file.close_folder" => enabled && self.project_folder().is_some(),
            "file.clear_recent" => enabled && !self.recent_files().is_empty(),
            // Only while the validation of a large document runs.
            "xml.stop_validation" => enabled && self.validation_progress().is_some(),
            "view.close_split" | "view.focus_pane_1" | "view.focus_pane_2" => enabled && self.split.is_some(),
            "view.next_document" => enabled && self.session.documents().len() > 1,
            _ => enabled,
        }
    }

    /// The checked state of a toggle or choice command, `None` for a plain action.
    pub fn command_checked(&self, id: &str) -> Option<bool> {
        match id {
            "view.outline" => Some(self.panel_visible(Panel::Outline)),
            "view.grid" => Some(self.grid_shown()),
            "view.entry_helpers" => Some(self.panel_visible(Panel::EntryHelpers)),
            "view.messages" => Some(self.panel_visible(Panel::Problems)),
            "view.search" => Some(self.panel_visible(Panel::Search)),
            "view.rail_labels" => Some(self.rail_labels),
            "view.soft_wrap" => Some(self.soft_wrap),
            "view.show_whitespace" => Some(self.show_whitespace),
            "view.indent_guides" => Some(self.indent_guides),
            "view.split_side_by_side" => Some(self.split.as_ref().is_some_and(|s| s.orientation == Orientation::SideBySide)),
            "view.split_stacked" => Some(self.split.as_ref().is_some_and(|s| s.orientation == Orientation::Stacked)),
            _ if Panel::of_command(id).is_some() => Panel::of_command(id).map(|panel| self.panel_visible(panel)),
            "xml.validate_typing" => Some(self.validate_typing),
            "view.theme.system" => Some(self.theme_preference == ThemePreference::System),
            "view.theme.light" => Some(self.theme_preference == ThemePreference::Light),
            "view.theme.dark" => Some(self.theme_preference == ThemePreference::Dark),
            _ => None,
        }
    }

    /// Run a registered command by id. Returns `false` when the id is unknown or the command is disabled right now.
    ///
    /// Last-resort guard (AGENTS.md §5): a command that panics is reported and the app, with its open documents, keeps running.
    pub fn execute(&mut self, id: &str) -> bool {
        let Some(spec) = commands::command(id) else {
            log::warn!("unknown command {id}");
            return false;
        };
        if !self.command_enabled(spec) {
            return false;
        }
        self.sync_split();
        // Cleared first, so what the command says ("Saved a.xml") is what the status bar shows afterwards.
        self.status.clear();
        match xmlcraft_engine::guard(|| self.execute_unguarded(id)) {
            Ok(done) => done,
            Err(message) => {
                log::error!("command {id} failed: {message}");
                self.status = crate::i18n::fmt(
                    tl!("That didn't work: an internal error stopped it ({message}). Your documents are unchanged."),
                    &[("message", &message)],
                );
                false
            }
        }
    }

    /// Move the shown tab one place along the strip. At either end it stays where it is.
    fn move_active_tab(&mut self, by: isize) -> bool {
        let Some(from) = self.session.active() else { return false };
        let Some(to) = from.checked_add_signed(by) else { return false };
        if to >= self.session.documents().len() {
            return false;
        }
        self.session.move_document(from, to)
    }

    fn execute_unguarded(&mut self, id: &str) -> bool {
        // Commands that show a panel or a dialog need the egui context; it is set when the app is created.
        let Some(ctx) = self.ctx.clone() else {
            log::warn!("command {id} ran before the first frame");
            return false;
        };
        let ctx = &ctx;
        match id {
            "file.new" => self.new_document(),
            "file.new_from_template" => self.open_new_from_template(),
            "edit.insert_snippet" => self.open_insert_snippet(),
            "edit.my_snippets" => self.edit_my_snippets(),
            "file.open" => return self.pick_open(ctx),
            "file.clear_recent" => {
                self.session.clear_recent();
                self.status = tl!("The list of recent files is empty").to_owned();
            }
            "file.save" => self.save_active(ctx),
            "file.save_as" => self.save_as_active(ctx),
            "file.revert" => self.revert_active(),
            "file.close" => {
                if let Some(index) = self.session.active() {
                    self.request_close(index);
                }
            }
            "file.quit" => self.request_quit(ctx),
            "edit.undo" => {
                if let Some(doc) = self.session.active_document_mut() {
                    doc.editor_mut().undo();
                }
            }
            "edit.redo" => {
                if let Some(doc) = self.session.active_document_mut() {
                    doc.editor_mut().redo();
                }
            }
            "edit.go_to_line" => {
                // Not over a question that is being asked: its answer would be lost.
                if self.dialog.is_none() {
                    self.goto_input.clear();
                    self.goto_focus = true;
                    self.dialog = Some(crate::dialog::Dialog::GoToLine);
                }
            }
            "edit.go_to_matching_tag" => self.when_analysed(Then::GoToMatchingTag),
            "edit.toggle_bookmark" => self.toggle_bookmark(),
            "edit.next_bookmark" => self.step_bookmark(true),
            "edit.previous_bookmark" => self.step_bookmark(false),
            "edit.bookmarks" => self.open_bookmarks(),
            "edit.clear_bookmarks" => self.clear_bookmarks(),
            "xml.go_to_definition" => self.go_to_definition(),
            "xml.go_to_declaration" => self.go_to_declaration(),
            "edit.toggle_comment" => self.toggle_comment(),
            "edit.expand_selection" => {
                if let Some(doc) = self.session.active_document_mut()
                    && !doc.editor_mut().expand_selection()
                {
                    self.status = tl!("Nothing bigger to select here").to_owned();
                }
            }
            "edit.shrink_selection" => {
                if let Some(doc) = self.session.active_document_mut() {
                    doc.editor_mut().shrink_selection();
                }
            }
            "edit.fold" => self.when_analysed(Then::Fold(FoldAction::Fold)),
            "edit.unfold" => self.when_analysed(Then::Fold(FoldAction::Unfold)),
            "edit.fold_all" => self.when_analysed(Then::Fold(FoldAction::FoldAll)),
            "edit.unfold_all" => self.when_analysed(Then::Fold(FoldAction::UnfoldAll)),
            "edit.fold_level_1" => self.when_analysed(Then::Fold(FoldAction::Level(1))),
            "edit.fold_level_2" => self.when_analysed(Then::Fold(FoldAction::Level(2))),
            "edit.fold_level_3" => self.when_analysed(Then::Fold(FoldAction::Level(3))),
            "edit.find" => self.open_find(false),
            "edit.replace" => self.open_find(true),
            "edit.find_next" => self.find_step(xmlcraft_editor::find::Direction::NEXT),
            "edit.find_previous" => self.find_step(xmlcraft_editor::find::Direction::PREVIOUS),
            "edit.select_next_occurrence" => {
                if let Some(doc) = self.session.active_document_mut() {
                    doc.editor_mut().select_next_occurrence();
                }
            }
            "edit.select_all_occurrences" => self.select_all_occurrences(),
            "xml.check" => self.check_now(),
            "xml.validate" => {
                // Asked for by the person: what a server refused a moment ago is asked again.
                self.network.forget_refusals();
                self.validate_now();
            }
            "xml.stop_validation" => self.stop_validation(),
            "xml.pretty_print" => self.reformat(false),
            "xml.minify" => self.reformat(true),
            "file.sort_keys" => self.sort_keys(false, KeyOrder::CodePoint),
            "file.sort_keys_recursive" => self.sort_keys(true, KeyOrder::CodePoint),
            "file.sort_keys_natural" => self.sort_keys(false, KeyOrder::Natural),
            "file.sort_keys_natural_recursive" => self.sort_keys(true, KeyOrder::Natural),
            "file.sort_keys_ignoring_case" => self.sort_keys(false, KeyOrder::IgnoreCase),
            "file.sort_keys_ignoring_case_recursive" => self.sort_keys(true, KeyOrder::IgnoreCase),
            "xml.xinclude" => self.expand_xincludes(),
            "xml.assign_schema" => self.open_assign_schema(),
            "xml.rename_element" => {
                // Not over a question that is being asked: its answer would be lost.
                // In the grid it renames the chosen row in place.
                if self.dialog.is_none() && !self.grid_begin_edit(crate::grid_view::Cell::Name) {
                    self.open_rename_element();
                }
            }
            "xml.wrap_in_tag" => self.wrap_in_tag(),
            "xml.unwrap_element" => self.unwrap_element(),
            "xml.select_element" => self.select_element(),
            "xml.copy_xpath" => self.copy_xpath(),
            "xml.next_problem" => self.step_problem(1),
            "xml.previous_problem" => self.step_problem(-1),
            "xml.validate_typing" => self.validate_typing = !self.validate_typing,
            "app.about" => self.open_about(),
            "help.check_updates" => self.check_for_updates(),
            "file.convert" => self.open_convert(),
            "file.compare" => self.open_compare(),
            "file.merge" => self.open_merge(),
            "file.compare_folders" => self.open_compare_folders(),
            "file.open_folder" => return self.pick_project_folder(ctx),
            "file.close_folder" => self.close_project_folder(),
            "project.validate" => return self.validate_project(),
            "project.find_in_schemas" => return self.find_in_schemas(),
            "xml.xpath" => self.open_xpath(),
            "xml.xpath_with_ai" if self.dialog.is_none() => self.query_with_ai(),
            "xml.transform_with_ai" if self.dialog.is_none() => self.transform_with_ai(),
            "edit.fill_values_with_ai" if self.dialog.is_none() => self.fill_values_with_ai(),
            "xml.transform" => self.open_transform(),
            "xml.xquery" => self.open_xquery(),
            "xml.soap" => self.open_soap(),
            "xml.openapi" => self.open_openapi(),
            "xml.soap_debugger" => self.open_proxy(),
            "xml.einvoice" => self.open_einvoice(),
            "xml.einvoice_folder" => self.open_invoice_folder(ctx),
            "xml.einvoice_new" => self.new_invoice(),
            "xml.einvoice_from_pdf" => {
                self.pick_invoice_read(ctx);
            }
            "xml.preview" => self.open_preview(),
            "xml.xbrl" => self.open_xbrl(),
            "xml.schema_diagram" => self.open_schema_diagram(),
            "xml.schema_documentation" => self.export_schema(ctx, crate::tools::schema::Export::Documentation),
            "xml.schema_export_svg" => self.export_schema(ctx, crate::tools::schema::Export::Svg),
            "xml.validate_invoice" => self.validate_invoice(),
            "file.generate_schema" => self.generate_json_schema(),
            "file.generate_sample" => self.generate_json_sample(),
            "xml.generate_schema" => self.open_generate_schema(),
            "xml.generate_sample" => self.open_generate_sample(),
            "xml.load_schema" => self.load_schema(),
            "xml.schema_resolution" => self.show_schema_resolution(),
            "xml.map_schema" => self.open_map_schema(),
            "edit.quick_fix" => self.quick_fix_at_caret(),
            "edit.fix_with_ai" => {
                // Not over a question that is being asked: its answer would be lost.
                if self.dialog.is_none() {
                    self.fix_with_ai(None);
                }
            }
            "edit.explain_with_ai" => {
                if self.dialog.is_none() {
                    self.explain_with_ai(None);
                }
            }
            "app.ai_settings" => {
                if self.dialog.is_none() || matches!(self.dialog, Some(crate::dialog::Dialog::Preferences)) {
                    self.open_ai_settings();
                }
            }
            "edit.complete" => self.complete_at_caret(),
            // Both say whether the panel could be shown (not in the browser build, not when the layout refuses it).
            "edit.find_in_files" => return self.open_search(),
            "edit.replace_in_files" => return self.open_replace_in_files(),
            "app.preferences" => {
                // Not over a question that is being asked: its answer would be lost.
                if self.dialog.is_none() {
                    self.dialog = Some(crate::dialog::Dialog::Preferences);
                }
            }
            "app.keyboard_shortcuts" => {
                // Not over a question that is being asked: its answer would be lost.
                if self.dialog.is_none() || matches!(self.dialog, Some(crate::dialog::Dialog::Preferences)) {
                    self.preferences_page = crate::preferences::Page::Keyboard;
                    self.dialog = Some(crate::dialog::Dialog::Preferences);
                }
            }
            "view.zoom_in" => self.zoom_editor(Some(1)),
            "view.zoom_out" => self.zoom_editor(Some(-1)),
            "view.zoom_reset" => self.zoom_editor(None),
            // The window system is asked for the clipboard, and what it sends is handled as the keys are: the document has the keyboard for it.
            "edit.cut" | "edit.copy" | "edit.paste" => {
                self.focus_editor = true;
                ctx.send_viewport_cmd(match id {
                    "edit.cut" => egui::ViewportCommand::RequestCut,
                    "edit.copy" => egui::ViewportCommand::RequestCopy,
                    _ => egui::ViewportCommand::RequestPaste,
                });
            }
            "edit.select_all" => {
                if let Some(doc) = self.session.active_document_mut() {
                    doc.editor_mut().select_all();
                }
            }
            "view.palette" => {
                self.palette_open = !self.palette_open;
                self.palette_query.clear();
            }
            "view.move_tab_left" => {
                self.move_active_tab(-1);
            }
            "view.move_tab_right" => {
                self.move_active_tab(1);
            }
            "view.outline" => self.set_panel_visible(Panel::Outline, !self.panel_visible(Panel::Outline)),
            "view.grid" => self.toggle_grid(),
            "view.focus_entry_helpers" => {
                // Open the pane when it is closed, and give the keyboard to its filter: type, arrows to choose, Enter to insert.
                self.set_panel_visible(Panel::EntryHelpers, true);
                self.entry_focus = true;
            }
            "view.entry_helpers" => self.set_panel_visible(Panel::EntryHelpers, !self.panel_visible(Panel::EntryHelpers)),
            "view.messages" => self.set_panel_visible(Panel::Problems, !self.panel_visible(Panel::Problems)),
            "view.search" => self.set_panel_visible(Panel::Search, !self.panel_visible(Panel::Search)),
            "view.rail_labels" => self.rail_labels = !self.rail_labels,
            "view.soft_wrap" => self.soft_wrap = !self.soft_wrap,
            "view.show_whitespace" => self.show_whitespace = !self.show_whitespace,
            "view.indent_guides" => self.indent_guides = !self.indent_guides,
            "view.split_side_by_side" => self.split_editor(Orientation::SideBySide),
            "view.split_stacked" => self.split_editor(Orientation::Stacked),
            "view.close_split" => return self.close_split(),
            "view.next_pane" => self.cycle_pane(false),
            "view.previous_pane" => self.cycle_pane(true),
            "view.focus_pane_1" => return self.focus_pane(0),
            "view.focus_pane_2" => return self.focus_pane(1),
            "view.next_document" => return self.show_next_document(),
            "view.reset_layout" => {
                self.workbench.reset();
                self.status = tl!("The panels are back in their default places").to_owned();
            }
            "view.theme.system" => self.theme_preference = ThemePreference::System,
            "view.theme.light" => self.theme_preference = ThemePreference::Light,
            "view.theme.dark" => self.theme_preference = ThemePreference::Dark,
            _ => {
                // The toggle of a tool window (View ▸ Query…).
                let Some(panel) = Panel::of_command(id) else {
                    log::warn!("command {id} is registered but not implemented in this frontend");
                    return false;
                };
                self.set_panel_visible(panel, !self.panel_visible(panel));
            }
        }
        true
    }

    /// Run the command whose shortcut was pressed this frame, if any. More specific shortcuts (more modifiers) win.
    pub(crate) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // While keys are being recorded, a key press is for that and nothing else.
        if let Some(id) = self.recording {
            self.record_shortcut(ctx, id);
            return;
        }
        let mac = mac_shortcuts(ctx);
        let mut bound: Vec<(&CommandSpec, Shortcut)> = COMMANDS.iter().filter_map(|c| Some((c, self.shortcuts.of(c)?))).collect();
        bound.sort_by_key(|(_, s)| std::cmp::Reverse(s.modifier_count(mac)));
        let bound: Vec<(&CommandSpec, egui::KeyboardShortcut)> = bound.into_iter().filter_map(|(c, s)| Some((c, egui_shortcut(s, mac)?))).collect();
        // While a text field has focus, only the commands that say so keep their shortcut (Quit does; ⌘Z, ⌘A would not).
        let typing = ctx.egui_wants_keyboard_input();
        // A row of the project's tree with the keyboard has its own F2 and Delete: the file's, not the element's.
        let tree = self.project.has_keyboard(ctx);
        // While a query is being debugged in its panel, F6 is the debugger's Step Over (Shift+F6 and Escape still leave).
        let stepping = self.query.debugging() && self.focused_pane() == Some(crate::Panel::Query);
        for (spec, shortcut) in bound {
            if tree && matches!(shortcut.logical_key, egui::Key::F2 | egui::Key::Delete | egui::Key::Backspace) {
                continue;
            }
            if stepping && spec.id == "view.next_pane" {
                continue;
            }
            if (typing && !spec.in_text) || !ctx.input_mut(|i| i.consume_shortcut(&shortcut)) {
                continue;
            }
            self.execute(spec.id);
            return;
        }
    }

    /// The label to show for a command: its registry label with the interface language applied.
    pub fn command_label(spec: &CommandSpec) -> &'static str {
        crate::i18n::t(spec.label)
    }
}

/// The items of one menu, straight from the registry: actions, check boxes for toggles, radio buttons for choices, and the submenus.
pub(crate) fn registry_menu(app: &mut XmlCraftApp, ui: &mut egui::Ui, menu: &str) {
    let mut run: Option<&'static str> = None;
    let mut reopen: Option<std::path::PathBuf> = None;
    let mut items = commands::in_menu(menu).peekable();
    while let Some(spec) = items.next() {
        if spec.separator_before {
            ui.separator();
        }
        let Some(submenu) = spec.submenu else {
            menu_item(app, ui, spec, &mut run);
            continue;
        };
        // The commands of one submenu follow each other.
        let mut group = vec![spec];
        group.extend(std::iter::from_fn(|| items.next_if(|next| next.submenu == Some(submenu))));
        ui.menu_button(crate::i18n::t(submenu), |ui| {
            // The files themselves come before the command of this submenu.
            if submenu == commands::OPEN_RECENT && recent_entries(app, ui, &mut reopen) {
                ui.separator();
            }
            for (index, spec) in group.into_iter().enumerate() {
                if index > 0 && spec.separator_before {
                    ui.separator();
                }
                menu_item(app, ui, spec, &mut run);
            }
        });
    }
    if let Some(id) = run {
        ui.close();
        app.execute(id);
    }
    if let Some(path) = reopen {
        ui.close();
        app.open_path(&path);
    }
}

/// The most characters of a file's name a menu shows.
const MENU_NAME: usize = 48;

/// The files opened lately, newest first: each by its name, with the folder it is in. The one clicked is left in `reopen`. Returns
/// whether there were any.
fn recent_entries(app: &XmlCraftApp, ui: &mut egui::Ui, reopen: &mut Option<std::path::PathBuf>) -> bool {
    let recent = app.recent_files();
    for path in recent {
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let cut = name.chars().count() > MENU_NAME;
        let shown = if cut { format!("{}…", name.chars().take(MENU_NAME - 1).collect::<String>()) } else { name.clone() };
        let response = ui.add(egui::Button::new(shown).shortcut_text(crate::home::short_folder(path)));
        // (The whole path, so that two files of one name can be told apart.)
        let label = format!("{name}, {}", path.display());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        if response.on_hover_text(path.display().to_string()).clicked() {
            *reopen = Some(path.clone());
        }
    }
    !recent.is_empty()
}

/// One command in a menu; its id is left in `run` when it is clicked.
fn menu_item(app: &XmlCraftApp, ui: &mut egui::Ui, spec: &CommandSpec, run: &mut Option<&'static str>) {
    let enabled = app.command_enabled(spec);
    let label = XmlCraftApp::command_label(spec);
    let clicked = ui
        .add_enabled_ui(enabled, |ui| match (spec.kind, app.command_checked(spec.id)) {
            (Kind::Toggle, Some(mut checked)) => ui.add(crate::widgets::checkbox(&mut checked, label)).clicked(),
            (Kind::Choice, Some(selected)) => ui.add(crate::widgets::radio(selected, label)).clicked(),
            _ => {
                let shortcut = command_shortcut_label(ui.ctx(), spec.id);
                ui.add(egui::Button::new(label).shortcut_text(shortcut)).clicked()
            }
        })
        .inner;
    if clicked {
        *run = Some(spec.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_shortcut_names_a_key_egui_knows() {
        for c in COMMANDS {
            if let Some(s) = c.shortcut {
                assert!(egui_shortcut(s, true).is_some() && egui_shortcut(s, false).is_some(), "{}: egui has no key named {}", c.id, s.key);
            }
        }
    }

    #[test]
    fn registry_shortcuts_become_egui_shortcuts() {
        let k = egui_shortcut(Shortcut::cmd("K"), false).expect("K is a key");
        assert_eq!(k.logical_key, Key::K);
        assert!(k.modifiers.command && !k.modifiers.shift);
        let s = egui_shortcut(Shortcut::cmd_shift("S"), false).expect("S is a key");
        assert!(s.modifiers.command && s.modifiers.shift);
        assert!(egui_shortcut(Shortcut::key("NoSuchKey"), false).is_none());
        assert_eq!(egui_shortcut(Shortcut::key("F8"), false).map(|s| s.logical_key), Some(Key::F8));
        // Soft Wrap: ⌃⌥Z on macOS, Alt+Z elsewhere.
        let wrap = Shortcut::alt_or_mac_ctrl_alt("Z");
        assert_eq!(egui_shortcut(wrap, true).map(|s| s.modifiers), Some(Modifiers::CTRL | Modifiers::ALT));
        assert_eq!(egui_shortcut(wrap, false).map(|s| s.modifiers), Some(Modifiers::ALT));
    }
}
