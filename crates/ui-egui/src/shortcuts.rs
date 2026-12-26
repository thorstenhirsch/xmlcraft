//! Keyboard shortcuts: each command's own (from the registry) and those the person chose instead, kept with the preferences. A key
//! press is recorded on the Keyboard page of Preferences; what typing and the editor need for themselves cannot be taken.

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::{Key, Modifiers};
use xmlcraft_engine::commands::{self, COMMANDS, CommandSpec, MENUS, Shortcut};

use crate::XmlCraftApp;
use crate::commands::{command_shortcut_label, egui_shortcut, mac_shortcuts};
use crate::i18n::{fmt, tl};
use crate::kit::{self, PillKind};
use crate::theme::{self, Tokens};

/// The shortcuts the person chose: by command id, `None` for a command that is to have none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shortcuts {
    chosen: BTreeMap<&'static str, Option<Shortcut>>,
}

/// Why a key press cannot be a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The key alone, or with Shift, is how one types.
    Typing,
    /// The editor moves, selects, undoes or uses the clipboard with it.
    Editor,
}

fn published_id() -> egui::Id {
    egui::Id::unique("xmlcraft-shortcuts")
}

/// Make the shortcuts of this frame known to whatever writes a command's keys (menus, tooltips, the home view).
pub(crate) fn publish(ctx: &egui::Context, shortcuts: &Arc<Shortcuts>) {
    ctx.data_mut(|d| d.insert_temp(published_id(), shortcuts.clone()));
}

/// The shortcuts published last; each command's own before that.
pub(crate) fn published(ctx: &egui::Context) -> Arc<Shortcuts> {
    ctx.data(|d| d.get_temp(published_id())).unwrap_or_default()
}

/// Whether the command's key is the editor's own (it cannot be changed): the focused text field handles it itself.
pub(crate) fn fixed(spec: &CommandSpec) -> bool {
    !spec.in_text
}

/// The shortcut that a press of `key` with `modifiers` would be (`mac`: on macOS), if it may be one.
pub(crate) fn recorded(key: Key, modifiers: Modifiers, mac: bool) -> Result<Shortcut, Refused> {
    let shortcut = Shortcut {
        command: modifiers.command,
        shift: modifiers.shift,
        // Elsewhere than on macOS, Ctrl is what `command` says.
        mac_ctrl: mac && modifiers.ctrl,
        alt: modifiers.alt,
        ctrl_on_mac: false,
        key: key.name(),
    };
    allowed(key, &shortcut, mac)?;
    Ok(shortcut)
}

/// Whether these keys (`key` with the modifiers of `shortcut`) may be a shortcut (`mac`: on macOS).
fn allowed(key: Key, shortcut: &Shortcut, mac: bool) -> Result<(), Refused> {
    let moves_or_edits = matches!(
        key,
        Key::ArrowUp
            | Key::ArrowDown
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Tab
            | Key::Enter
            | Key::Escape
            | Key::Backspace
            | Key::Delete
            | Key::Copy
            | Key::Cut
            | Key::Paste
    );
    let clipboard_or_undo = shortcut.command && !shortcut.alt && matches!(key, Key::A | Key::C | Key::V | Key::X | Key::Y | Key::Z);
    if moves_or_edits || clipboard_or_undo {
        return Err(Refused::Editor);
    }
    // A function key does nothing by itself; any other key needs ⌘ or Ctrl (or, where Alt types nothing, Alt).
    let held = shortcut.command || shortcut.mac_ctrl;
    let function_key = key.name().strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
    if held || function_key || (shortcut.alt && !mac) { Ok(()) } else { Err(Refused::Typing) }
}

impl Shortcuts {
    /// The shortcut the command has now.
    pub(crate) fn of(&self, spec: &CommandSpec) -> Option<Shortcut> {
        match self.chosen.get(spec.id) {
            Some(chosen) => *chosen,
            None => spec.shortcut,
        }
    }

    /// Whether the command's shortcut is not its own.
    pub(crate) fn is_chosen(&self, id: &str) -> bool {
        self.chosen.contains_key(id)
    }

    pub(crate) fn any_chosen(&self) -> bool {
        !self.chosen.is_empty()
    }

    /// Give `spec` the shortcut `new`, or none. The commands that had it (`mac`: as macOS reads it) lose it, and are returned.
    pub(crate) fn choose(&mut self, spec: &'static CommandSpec, new: Option<Shortcut>, mac: bool) -> Vec<&'static CommandSpec> {
        let mut lost = Vec::new();
        if let Some(keys) = new.and_then(|s| egui_shortcut(s, mac)) {
            for other in COMMANDS {
                if other.id != spec.id && self.of(other).and_then(|s| egui_shortcut(s, mac)) == Some(keys) {
                    self.set(other, None);
                    lost.push(other);
                }
            }
        }
        self.set(spec, new);
        lost
    }

    /// Give `spec` its own shortcut again; a command that took it meanwhile loses it.
    pub(crate) fn reset(&mut self, spec: &'static CommandSpec, mac: bool) -> Vec<&'static CommandSpec> {
        self.choose(spec, spec.shortcut, mac)
    }

    pub(crate) fn reset_all(&mut self) {
        self.chosen.clear();
    }

    fn set(&mut self, spec: &'static CommandSpec, new: Option<Shortcut>) {
        if new == spec.shortcut {
            self.chosen.remove(spec.id);
        } else {
            self.chosen.insert(spec.id, new);
        }
    }

    /// As kept with the preferences: the keys as `Cmd+Shift+O`, empty for none.
    pub(crate) fn save(&self) -> BTreeMap<String, String> {
        self.chosen.iter().map(|(id, s)| ((*id).to_owned(), s.map(write).unwrap_or_default())).collect()
    }

    /// From what was kept. An entry for a command that is gone, for a key of the editor's own, or keys that make no sense, is left out.
    pub(crate) fn load(saved: &BTreeMap<String, String>) -> Self {
        let mut shortcuts = Self::default();
        for (id, keys) in saved {
            let Some(spec) = commands::command(id).filter(|spec| !fixed(spec)) else { continue };
            if keys.is_empty() {
                shortcuts.set(spec, None);
            } else if let Some(shortcut) = read(keys) {
                shortcuts.set(spec, Some(shortcut));
            }
        }
        shortcuts
    }
}

impl XmlCraftApp {
    /// The key press meant for the shortcut being recorded, taken before anything else reacts to it (Esc would close the window).
    pub(crate) fn record_shortcut(&mut self, ctx: &egui::Context, id: &'static str) {
        let shown = matches!(self.dialog, Some(crate::dialog::Dialog::Preferences)) && self.preferences_page == crate::preferences::Page::Keyboard;
        let Some(spec) = commands::command(id).filter(|_| shown) else {
            self.recording = None;
            return;
        };
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some(Some((*key, *modifiers))),
                // The window system makes these of the clipboard keys.
                egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => Some(None),
                _ => None,
            })
        });
        let Some(pressed) = pressed else { return };
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_))
            });
        });
        let mac = mac_shortcuts(ctx);
        let bare = |m: Modifiers| !(m.command || m.ctrl || m.alt || m.shift);
        let new = match pressed {
            Some((Key::Escape, m)) if bare(m) => {
                self.recording = None;
                self.shortcut_note.clear();
                return;
            }
            Some((Key::Backspace | Key::Delete, m)) if bare(m) => Ok(None),
            Some((key, m)) => recorded(key, m, mac).map(Some),
            None => Err(Refused::Editor),
        };
        match new {
            Ok(new) => {
                let lost = Arc::make_mut(&mut self.shortcuts).choose(spec, new, mac);
                self.recording = None;
                self.shortcut_note = moved_note(new.map(|s| s.label(mac)).unwrap_or_default(), &lost);
            }
            Err(Refused::Typing) => self.shortcut_note = tl!("Hold Ctrl/⌘ as well: the key alone types.").to_owned(),
            Err(Refused::Editor) => self.shortcut_note = tl!("The editor uses that key itself. Try another.").to_owned(),
        }
    }

    /// What stays above the list of the Keyboard page: the filter, Reset All, and what to do (or what the last keys did).
    pub(crate) fn keyboard_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let filter = egui::TextEdit::singleline(&mut self.shortcut_filter).hint_text(tl!("Filter commands…")).desired_width(280.0);
            ui.add(filter).widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Filter commands")));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = self.shortcuts.any_chosen();
                if ui.add_enabled_ui(any, |ui| kit::pill(ui, PillKind::Ghost, None, tl!("Reset All"))).inner.clicked() {
                    Arc::make_mut(&mut self.shortcuts).reset_all();
                    self.recording = None;
                    self.shortcut_note.clear();
                }
            });
        });
        let help = tl!("Click a command's keys, then press the new ones. Esc keeps the old keys, Backspace removes them.");
        kit::help(ui, if self.shortcut_note.is_empty() { help } else { &self.shortcut_note });
        ui.add_space(4.0);
    }

    /// The Keyboard page of Preferences: every command with its keys, to be changed.
    pub(crate) fn keyboard_page(&mut self, ui: &mut egui::Ui) {
        let needle = self.shortcut_filter.trim().to_lowercase();
        let mac = mac_shortcuts(ui.ctx());
        let mut none = true;
        for menu in MENUS.iter().map(|m| Some(*m)).chain([None]) {
            let rows: Vec<&'static CommandSpec> = COMMANDS
                .iter()
                .filter(|c| c.menu == menu)
                .filter(|c| {
                    let keys = self.shortcuts.of(c).map(|s| s.label(mac)).unwrap_or_default();
                    needle.is_empty() || crate::i18n::t(c.label).to_lowercase().contains(&needle) || keys.to_lowercase().contains(&needle)
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            none = false;
            ui.add_space(8.0);
            let t = Tokens::get(ui.ctx());
            ui.label(egui::RichText::new(crate::i18n::t(menu.unwrap_or("Other"))).font(theme::medium(11.5)).color(t.text_muted));
            for spec in rows {
                self.shortcut_row(ui, spec);
            }
        }
        if none {
            kit::help(ui, tl!("No command matches."));
        }
    }

    fn shortcut_row(&mut self, ui: &mut egui::Ui, spec: &'static CommandSpec) {
        let name = crate::i18n::t(spec.label);
        ui.horizontal(|ui| {
            ui.label(name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let recording = self.recording == Some(spec.id);
                let keys = command_shortcut_label(ui.ctx(), spec.id);
                let text = match (recording, keys.is_empty()) {
                    (true, _) => tl!("Press the new keys…").to_owned(),
                    (false, true) => "—".to_owned(),
                    (false, false) => keys.clone(),
                };
                let button = egui::Button::new(text).min_size(egui::vec2(132.0, 22.0)).selected(recording);
                let response = ui.add_enabled(!fixed(spec), button).on_disabled_hover_text(tl!("The editor's own key: it cannot be changed."));
                let said = if keys.is_empty() { tl!("none").to_owned() } else { keys };
                let label = fmt(tl!("Shortcut of {command}: {keys}"), &[("command", name), ("keys", &said)]);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !fixed(spec), &label));
                if response.clicked() {
                    self.recording = if recording { None } else { Some(spec.id) };
                    self.shortcut_note.clear();
                }
                if self.shortcuts.is_chosen(spec.id) {
                    let reset = fmt(tl!("Restore the shortcut of {command}"), &[("command", name)]);
                    if crate::icons::button(ui, "undo-2", 24.0, false, &reset).clicked() {
                        let mac = mac_shortcuts(ui.ctx());
                        let lost = Arc::make_mut(&mut self.shortcuts).reset(spec, mac);
                        self.recording = None;
                        self.shortcut_note = moved_note(spec.shortcut.map(|s| s.label(mac)).unwrap_or_default(), &lost);
                    }
                }
            });
        });
    }
}

/// What to say when `keys` were taken from other commands.
fn moved_note(keys: String, lost: &[&CommandSpec]) -> String {
    if lost.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = lost.iter().map(|c| crate::i18n::t(c.label)).collect();
    fmt(tl!("{keys} no longer runs {commands}."), &[("keys", &keys), ("commands", &names.join(", "))])
}

fn write(s: Shortcut) -> String {
    let mut out = String::new();
    for (held, name) in [(s.command, "Cmd"), (s.mac_ctrl, "Ctrl"), (s.ctrl_on_mac, "MacCtrl"), (s.alt, "Alt"), (s.shift, "Shift")] {
        if held {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(s.key);
    out
}

fn read(text: &str) -> Option<Shortcut> {
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = Key::from_name(parts.pop()?)?;
    let mut s = Shortcut { command: false, shift: false, mac_ctrl: false, alt: false, ctrl_on_mac: false, key: key.name() };
    for part in parts {
        match part {
            "Cmd" => s.command = true,
            "Ctrl" => s.mac_ctrl = true,
            "MacCtrl" => s.ctrl_on_mac = true,
            "Alt" => s.alt = true,
            "Shift" => s.shift = true,
            _ => return None,
        }
    }
    // A settings file does not get to make a letter a command, or to take a key of the editor's.
    allowed(key, &s, false).ok()?;
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str) -> &'static CommandSpec {
        commands::command(id).expect("a command")
    }

    #[test]
    fn a_chosen_shortcut_is_taken_from_the_command_that_had_it() {
        let mut s = Shortcuts::default();
        let (open, validate) = (spec("file.open"), spec("xml.validate"));
        let lost = s.choose(validate, open.shortcut, false);
        assert_eq!(lost.iter().map(|c| c.id).collect::<Vec<_>>(), ["file.open"]);
        assert_eq!((s.of(validate), s.of(open)), (open.shortcut, None));
        // Giving Open its own again takes it back.
        let lost = s.reset(open, false);
        assert_eq!(lost.iter().map(|c| c.id).collect::<Vec<_>>(), ["xml.validate"]);
        assert_eq!(s.of(open), open.shortcut);
        assert!(!s.is_chosen("file.open") && s.is_chosen("xml.validate") == validate.shortcut.is_some());
        s.reset_all();
        assert!(!s.any_chosen());
    }

    #[test]
    fn keys_that_type_or_that_the_editor_uses_are_refused() {
        let none = Modifiers::NONE;
        let cmd = Modifiers { command: true, ctrl: true, ..Modifiers::NONE };
        let shift = Modifiers::SHIFT;
        assert_eq!(recorded(Key::K, none, false), Err(Refused::Typing));
        assert_eq!(recorded(Key::K, shift, false), Err(Refused::Typing));
        assert_eq!(recorded(Key::K, Modifiers::ALT, true), Err(Refused::Typing), "Alt types characters on macOS");
        assert!(recorded(Key::K, Modifiers::ALT, false).is_ok());
        assert!(recorded(Key::F7, none, false).is_ok());
        assert_eq!(recorded(Key::Z, cmd, false), Err(Refused::Editor));
        assert_eq!(recorded(Key::ArrowUp, cmd, false), Err(Refused::Editor));
        assert_eq!(recorded(Key::Tab, none, false), Err(Refused::Editor));
        assert!(recorded(Key::K, cmd, false).is_ok_and(|s| s.command && !s.mac_ctrl && s.key == "K"));
    }

    #[test]
    fn what_was_kept_is_read_back_and_nonsense_is_left_out() {
        let mut s = Shortcuts::default();
        s.choose(spec("xml.validate"), Some(Shortcut::cmd_alt("Plus")), false);
        s.choose(spec("file.open"), None, false);
        assert_eq!(Shortcuts::load(&s.save()), s);
        let nonsense = [("no.such.command", "Cmd+K"), ("file.save", "Cmd+Nonsense"), ("file.close", "Hyper+K"), ("file.new", "")];
        let saved = nonsense.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
        let loaded = Shortcuts::load(&saved);
        assert!(!loaded.is_chosen("file.save") && !loaded.is_chosen("file.close"));
        assert_eq!(loaded.of(spec("file.new")), None);
        // Undo belongs to the editor: what a settings file says for it is not followed.
        let undo = [("edit.undo".to_owned(), "Cmd+K".to_owned())].into_iter().collect();
        assert!(!Shortcuts::load(&undo).any_chosen());
    }
}
