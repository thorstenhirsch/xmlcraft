//! Working with the structure of the document: the element the caret is in can be renamed, wrapped, unwrapped, selected and copied as a
//! path. What is found comes from the analysis of the text as it is; when that is not there yet, the commands say to wait. Rename also
//! serves the names of a DTD file and the components of an XML Schema (`schema_rename`).

use xmlcraft_engine::analysis::OutlineItem;
use xmlcraft_engine::dtd_refs::{Refusal, occurrences, rename};
use xmlcraft_engine::elements::{self, RenameError};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::node_path::node_path;
use xmlcraft_engine::xsd_rename::Plan;

use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit::{self, PillKind, Tone};
use crate::{schema_rename, widgets};

/// What a new element is called when it is made by wrapping: a name to type over.
const WRAP_NAME: &str = "element";

/// The new name of an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameForm {
    /// Where the name of the element's start tag begins: which element it is (the text cannot change while the dialog is up).
    target: usize,
    /// In a DTD file: what kind of name it is (an element, a parameter entity, …), renamed everywhere the file writes it.
    declared: Option<&'static str>,
    old: String,
    new: String,
    error: Option<String>,
    /// The keyboard goes to the field once, when the dialog opens.
    focus: bool,
    /// On an XML Schema: what a rename of the component at `target` changes.
    component: Option<Box<Plan>>,
}

impl RenameForm {
    /// The question about the component `found` whose name is at `at`.
    pub(crate) fn component(at: usize, found: Plan) -> Self {
        let name = found.component.name.clone();
        Self { target: at, declared: None, old: name.clone(), new: name, error: None, focus: true, component: Some(Box::new(found)) }
    }
}

impl XmlCraftApp {
    /// The element the caret is in (where a selection starts, so that a selected element is the element), from the analysis of the text as
    /// it is. The index and the item.
    fn element_at_caret(&mut self) -> Option<(usize, OutlineItem)> {
        let doc = self.session.active_document()?;
        let (caret, version) = (doc.editor().primary().start(), doc.editor().version());
        let analysis = self.active_analysis().filter(|a| a.version == version && a.skipped.is_none());
        let Some(analysis) = analysis else {
            self.status = tl!("The document is still being read. Try again in a moment.").to_owned();
            return None;
        };
        if analysis.outline_truncated {
            // An element that is not listed would be taken for the one around it.
            self.status = tl!("The document has too many elements for this command.").to_owned();
            return None;
        }
        let found = elements::innermost(&analysis.outline, caret).and_then(|i| analysis.outline.get(i).cloned().map(|item| (i, item)));
        match found {
            Some(found) => Some(found),
            None => {
                self.status = tl!("The caret is not in an element.").to_owned();
                None
            }
        }
    }

    /// Ask for the new name of the element the caret is in (Rename Element…).
    pub(crate) fn open_rename_element(&mut self) {
        if self.session.active_document().is_some_and(|d| d.language() == Language::Dtd) {
            self.open_rename_declared();
            return;
        }
        if self.open_rename_component() {
            return;
        }
        let Some((_, item)) = self.element_at_caret() else { return };
        self.dialog = Some(Dialog::RenameElement(Box::new(RenameForm {
            target: item.name_range.start,
            declared: None,
            old: item.name.clone(),
            new: item.name,
            error: None,
            focus: true,
            component: None,
        })));
    }

    /// Ask for the new name of the element, entity or notation of a DTD file that the caret is on.
    fn open_rename_declared(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (at, text) = (doc.editor().primary().start(), doc.editor().text());
        let Some(found) = xmlcraft_engine::guard(|| occurrences(&text, at)).ok().flatten() else {
            self.status = tl!("The caret is not on the name of an element, an entity or a notation.").to_owned();
            return;
        };
        if found.declarations.is_empty() {
            self.status = fmt(tl!("This file only uses {name}: rename it where it is declared."), &[("name", &found.name)]);
            return;
        }
        self.dialog = Some(Dialog::RenameElement(Box::new(RenameForm {
            target: at,
            declared: Some(found.kind),
            old: found.name.clone(),
            new: found.name,
            error: None,
            focus: true,
            component: None,
        })));
    }

    pub(crate) fn show_rename_element(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let mut answer = None;
        let (old, declared) = match &dialog {
            Dialog::RenameElement(form) => (form.old.clone(), form.declared),
            _ => (String::new(), None),
        };
        // What a component of a schema is asked about: the title and the text, the files and what is left to do by hand.
        let component = match &dialog {
            Dialog::RenameElement(form) => form.component.as_ref().map(|found| {
                let (title, text) = schema_rename::question(found);
                (title, text, schema_rename::files_line(found), found.notes.clone())
            }),
            _ => None,
        };
        let title = match declared {
            Some("parameter entity") => tl!("Rename Parameter Entity"),
            Some("entity") => tl!("Rename Entity"),
            Some("notation") => tl!("Rename Notation"),
            _ => tl!("Rename Element"),
        }
        .to_owned();
        let text = match declared {
            None => tl!("Both its tags are renamed, as one step you can undo."),
            Some(_) => tl!("Every place this file writes it is renamed, as one step you can undo. Other files are not changed."),
        }
        .to_owned();
        let (title, text) = component.as_ref().map_or((title, text), |(title, text, ..)| ((*title).to_owned(), text.clone()));
        let (_, escaped) = kit::question(ctx, "xmlcraft-rename-element", 440.0, "text-cursor-input", Tone::Accent, &title, &text, |ui| {
            let Dialog::RenameElement(form) = &mut dialog else { return };
            ui.add_space(kit::GAP_GROUP);
            let field = ui.add(widgets::line(&mut form.new).hint_text(old.as_str()).desired_width(f32::INFINITY));
            let what = if declared.is_some() || component.is_some() { tl!("The new name") } else { tl!("The new name of the element") };
            widgets::name_for_assistive_technology(ui, &field, what);
            if std::mem::take(&mut form.focus) {
                field.request_focus();
                // The old name is selected, so that typing replaces it.
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field.id) {
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(form.new.chars().count()),
                    )));
                    state.store(ui.ctx(), field.id);
                }
            }
            if field.changed() {
                form.error = None;
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                answer = Some(true);
            }
            if let Some((_, _, files, notes)) = &component {
                if let Some(files) = files {
                    ui.add_space(kit::GAP);
                    kit::help(ui, files);
                }
                for note in notes {
                    ui.add_space(kit::GAP);
                    kit::banner(ui, Tone::Warn, note);
                }
            }
            if let Some(message) = &form.error {
                ui.add_space(kit::GAP);
                kit::banner(ui, Tone::Bad, message);
            }
            match kit::actions(ui, &[(tl!("Rename"), PillKind::Primary), (tl!("Cancel"), PillKind::Secondary)]) {
                Some(0) => answer = Some(true),
                Some(_) => answer = Some(false),
                None => {}
            }
        });
        match answer {
            Some(false) => {}
            _ if answer.is_none() && escaped => {}
            Some(true) => {
                if let Dialog::RenameElement(form) = &mut dialog {
                    match self.rename_now(form) {
                        Ok(message) => {
                            self.status = message;
                            return;
                        }
                        Err(why) => form.error = Some(why),
                    }
                }
                self.dialog = Some(dialog);
            }
            _ => self.dialog = Some(dialog),
        }
    }

    /// Rename the name at `at` of the DTD file being edited, everywhere it writes it.
    fn rename_declared_now(&mut self, at: usize, new: &str) -> Result<String, String> {
        let doc = self.session.active_document_mut().ok_or_else(|| tl!("The document is gone.").to_owned())?;
        let text = doc.editor().text();
        let answer = xmlcraft_engine::guard(|| rename(&text, at, new)).map_err(|_| tl!("The name could not be changed.").to_owned())?;
        let (found, edits) = answer.map_err(|why| {
            match why {
                Refusal::NotOnAName => tl!("The caret is not on the name of an element, an entity or a notation."),
                Refusal::NotAName => tl!("That is not a name."),
                Refusal::Unchanged => tl!("That is the name it has."),
                Refusal::DeclaredElsewhere => tl!("This file only uses the name: rename it where it is declared."),
                Refusal::Taken => tl!("That name is declared already."),
                Refusal::TooMany => tl!("The name is written too often to be renamed safely."),
            }
            .to_owned()
        })?;
        if !doc.editor_mut().apply_edits(&edits) {
            return Err(tl!("The name could not be changed.").to_owned());
        }
        self.focus_editor = true;
        Ok(fmt(tl!("Renamed {old} to {new}, places: {n}"), &[("old", &found.name), ("new", new), ("n", &found.ranges.len().to_string())]))
    }

    /// Rename the element `form` is about; the message to show, or why not.
    fn rename_now(&mut self, form: &RenameForm) -> Result<String, String> {
        let new = form.new.trim().to_owned();
        if form.declared.is_some() {
            return self.rename_declared_now(form.target, &new);
        }
        if let Some(found) = &form.component {
            return self.rename_component_now(found, &new);
        }
        let (item, text) = {
            let doc = self.session.active_document().ok_or_else(|| tl!("The document is gone.").to_owned())?;
            let text = doc.editor().text();
            let version = doc.editor().version();
            let analysis = self
                .active_analysis()
                .filter(|a| a.version == version)
                .ok_or_else(|| tl!("The document is still being read. Try again in a moment.").to_owned())?;
            if analysis.outline_truncated {
                return Err(tl!("The document has too many elements for this command.").to_owned());
            }
            let item = analysis
                .outline
                .iter()
                .find(|i| i.name_range.start == form.target && i.name == form.old)
                .cloned()
                .ok_or_else(|| tl!("The element changed while this was open. Try again.").to_owned())?;
            (item, text)
        };
        let edits = elements::rename_edits(&text, &item, &new).map_err(|e| match e {
            RenameError::NotAName => {
                tl!("That is not an element name. Start with a letter, an underscore or a colon; go on with letters, digits, . - _ and :.").to_owned()
            }
            RenameError::Unchanged => tl!("That is the name it has.").to_owned(),
        })?;
        let doc = self.session.active_document_mut().ok_or_else(|| tl!("The document is gone.").to_owned())?;
        if !doc.editor_mut().apply_edits(&edits) {
            return Err(tl!("The text could not be changed.").to_owned());
        }
        self.dialog = None;
        Ok(fmt(tl!("Renamed {old} to {new}"), &[("old", &form.old), ("new", &new)]))
    }

    /// Wrap what is selected in a new element, with its name selected and both tags linked: typing the name renames both.
    pub(crate) fn wrap_in_tag(&mut self) {
        let Some(doc) = self.session.active_document_mut() else { return };
        if doc.editor_mut().wrap_selection_in_tag(WRAP_NAME) {
            self.focus_editor = true;
        } else {
            self.status = tl!("Wrapping needs one caret or one selection.").to_owned();
        }
    }

    /// Take the tags of the element the caret is in away, keeping what is inside it.
    pub(crate) fn unwrap_element(&mut self) {
        let Some((_, item)) = self.element_at_caret() else { return };
        let edits = elements::unwrap_edits(&item);
        let Some(doc) = self.session.active_document_mut() else { return };
        if doc.editor_mut().apply_edits(&edits) {
            self.status = fmt(tl!("Removed the tags of {name}"), &[("name", &item.name)]);
            self.focus_editor = true;
        }
    }

    /// Select the element the caret is in; when it is selected already, the one around it.
    pub(crate) fn select_element(&mut self) {
        let Some((index, item)) = self.element_at_caret() else { return };
        let Some(doc) = self.session.active_document() else { return };
        let current = doc.editor().primary();
        let range = elements::element_range(&item);
        let target = if (current.start(), current.end()) == (range.start, range.end) {
            // Already selected: the element around it, when there is one.
            self.active_analysis()
                .and_then(|a| elements::parent(&a.outline, index).and_then(|p| a.outline.get(p)))
                .map_or(range, elements::element_range)
        } else {
            range
        };
        self.jump_to(target);
    }

    /// Copy the path of what the caret is in: an element, an attribute, a comment, a piece of mixed text.
    pub(crate) fn copy_xpath(&mut self) {
        // A data document has JSON Pointers where XML has XPaths.
        if let Some(doc) = self.session.active_document().filter(|d| d.language().is_data()) {
            let pointer = xmlcraft_engine::json_definition::json_pointer_at(&doc.editor().text(), doc.language(), doc.editor().primary().start());
            let Some(pointer) = pointer else {
                self.status = tl!("The caret is not in a value.").to_owned();
                return;
            };
            if let Some(ctx) = self.ctx.clone() {
                ctx.copy_text(pointer.clone());
            }
            self.status = if pointer.is_empty() {
                tl!("Copied the JSON Pointer of the whole document (empty)").to_owned()
            } else {
                fmt(tl!("Copied {path}"), &[("path", &pointer)])
            };
            return;
        }
        let Some(doc) = self.session.active_document() else { return };
        let path = if doc.language() == Language::Xml {
            let (at, text) = (doc.editor().primary().start(), doc.editor().text());
            let path = xmlcraft_engine::guard(|| node_path(&text, at)).ok().flatten();
            if path.is_none() {
                self.status = tl!("Nothing with a path is at the caret.").to_owned();
            }
            path
        } else {
            // (A page is read by its own rules: its path comes from the outline.)
            let Some((index, _)) = self.element_at_caret() else { return };
            self.active_analysis().and_then(|a| elements::xpath(&a.outline, index))
        };
        let (Some(path), Some(ctx)) = (path, self.ctx.clone()) else { return };
        ctx.copy_text(path.clone());
        self.status = fmt(tl!("Copied {path}"), &[("path", &path)]);
    }
}
