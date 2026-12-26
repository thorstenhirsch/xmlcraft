//! Files and folders made, renamed, moved and deleted from the Project panel (`xmlcraft_platform::project_ops`), and the questions
//! asked on the way. An open document follows its file: the text, what is not saved and the undo history stay.

use std::path::{Path, PathBuf};

use xmlcraft_platform::project::relative;
use xmlcraft_platform::project_ops::{self, New, OpError, Trash, Under};

use super::{View, badges};
use crate::dialog::Dialog;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, PillKind, Tone};
use crate::{XmlCraftApp, widgets};

/// What a typed name is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NameFor {
    /// A new file in this folder.
    NewFile(PathBuf),
    /// A new folder in this folder.
    NewFolder(PathBuf),
    Rename(PathBuf),
}

/// The name being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NameForm {
    what: NameFor,
    name: String,
    /// Why the last name was not taken.
    error: Option<String>,
    focus: bool,
}

/// The question before a file or folder is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeleteForm {
    path: PathBuf,
    folder: bool,
    /// Into the Trash, not for good.
    pub(crate) to_trash: bool,
    /// Open documents under it with changes that are not saved.
    unsaved: usize,
}

/// The question before a file or folder that was dragged is moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MoveForm {
    pub(crate) from: PathBuf,
    pub(crate) into: PathBuf,
}

/// A row being dragged.
#[derive(Debug)]
pub(super) struct Dragged(pub(super) PathBuf);

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Why something was not done, in the interface language.
fn said(why: &OpError) -> String {
    match why {
        OpError::Outside => tl!("That is not inside the project folder.").to_owned(),
        OpError::Name => tl!("That is not a name a file can have: it is one name, without / or \\.").to_owned(),
        OpError::Exists(name) => fmt(tl!("“{name}” is there already."), &[("name", name)]),
        OpError::IntoItself => tl!("A folder cannot be moved into itself.").to_owned(),
        OpError::Link => tl!("Links are not followed or changed.").to_owned(),
        OpError::NoTrash => tl!("The Trash cannot take it.").to_owned(),
        OpError::Io(e) => e.to_string(),
    }
}

/// The title and the text of the question before a delete.
pub(crate) fn delete_question(form: &DeleteForm) -> (String, String) {
    let name = name_of(&form.path);
    let title = if form.to_trash {
        fmt(tl!("Move “{name}” to the Trash?"), &[("name", &name)])
    } else {
        fmt(tl!("Delete “{name}” for good?"), &[("name", &name)])
    };
    let mut text = match (form.to_trash, form.folder) {
        (true, true) => tl!("The folder and everything in it go to the Trash.").to_owned(),
        (true, false) => tl!("You can get it back from the Trash.").to_owned(),
        (false, true) => tl!("The folder and everything in it are deleted. No Trash can take them, so this cannot be undone.").to_owned(),
        (false, false) => tl!("No Trash can take it, so this cannot be undone.").to_owned(),
    };
    if form.unsaved > 0 {
        text.push_str("\n\n");
        text.push_str(&plural(
            form.unsaved,
            tl!("{count} open document under it has unsaved changes. It stays open, and saving writes it again."),
            tl!("{count} open documents under it have unsaved changes. They stay open, and saving writes them again."),
        ));
    }
    (title, text)
}

/// The title and the text of the question before a move.
pub(crate) fn move_question(app: &XmlCraftApp, form: &MoveForm) -> (String, String) {
    let root = app.project.root().map(Path::to_path_buf).unwrap_or_default();
    let folder = if form.into == root { name_of(&root) } else { relative(&root, &form.into) };
    let title = fmt(tl!("Move “{name}” into “{folder}”?"), &[("name", &name_of(&form.from)), ("folder", &folder)]);
    (title, fmt(tl!("From {path}"), &[("path", &relative(&root, &form.from))]))
}

impl super::ProjectTool {
    /// What was at `from` is at `to` now, or is gone: what is known by path follows, and the folder is read again.
    fn follow(&mut self, from: &Path, to: Option<&Path>) {
        let followed = |path: &Path| -> Option<PathBuf> {
            match path.strip_prefix(from) {
                Ok(rest) if rest.as_os_str().is_empty() => to.map(Path::to_path_buf),
                Ok(rest) => to.map(|to| to.join(rest)),
                Err(_) => Some(path.to_path_buf()),
            }
        };
        self.open = self.open.iter().filter_map(|p| followed(p)).collect();
        self.folded = self.folded.iter().filter_map(|p| followed(p)).collect();
        self.cursor = self.cursor.as_deref().and_then(followed);
        if let (Some(checked), Some(root)) = (&mut self.checked, &self.root) {
            checked.report.files.retain_mut(|file| {
                let Some(now) = followed(&file.path) else { return false };
                if now != file.path {
                    file.relative = relative(root, &now);
                    file.path = now;
                }
                true
            });
            checked.badges = badges(root, &checked.report);
        }
        self.listed = None;
        self.refresh();
    }

    /// Show `path` in the tree: its folders open, the cursor on it.
    fn reveal(&mut self, path: &Path) {
        let Some(root) = &self.root else { return };
        let mut at = path.parent();
        while let Some(folder) = at.filter(|f| f.starts_with(root)) {
            self.open.insert(folder.to_path_buf());
            at = folder.parent();
        }
        self.view = View::Files;
        self.filter.clear();
        self.cursor = Some(path.to_path_buf());
        self.focus_cursor = true;
        self.rows = None;
    }
}

impl XmlCraftApp {
    /// Where deleted files go: the person's Trash, unless a test has put another in its place.
    pub fn set_trash(&mut self, trash: Option<Trash>) {
        self.trash = trash;
    }

    pub(super) fn ask_name(&mut self, what: NameFor) {
        let name = match &what {
            NameFor::Rename(path) => name_of(path),
            _ => String::new(),
        };
        self.dialog = Some(Dialog::ProjectName(Box::new(NameForm { what, name, error: None, focus: true })));
    }

    pub(super) fn ask_delete(&mut self, path: PathBuf) {
        let to_trash = self.trash.as_ref().is_some_and(|t| t.reaches(&path));
        let unsaved = self.documents_under(&path).iter().filter(|u| self.session.document_by_id(u.id).is_some_and(|d| d.is_dirty())).count();
        self.dialog = Some(Dialog::ProjectDelete(Box::new(DeleteForm { folder: path.is_dir(), path, to_trash, unsaved })));
    }

    /// Ask whether to move `from` into the folder `into`, unless that changes nothing or cannot be done.
    pub(super) fn ask_move(&mut self, from: PathBuf, into: PathBuf) {
        if from.parent() == Some(into.as_path()) || into.starts_with(&from) {
            return;
        }
        self.dialog = Some(Dialog::ProjectMove(Box::new(MoveForm { from, into })));
    }

    fn documents_under(&self, path: &Path) -> Vec<Under> {
        project_ops::files_under(path, self.session.documents().iter().filter_map(|d| d.path().map(|p| (d.id(), p))))
    }

    /// Move `from` into `folder` (under `name` when given), and have the open documents and the panel follow. Says what happened; an
    /// error is returned for whoever asked to show.
    fn move_in_project_as(&mut self, from: &Path, folder: &Path, name: Option<&str>) -> Result<PathBuf, String> {
        let Some(root) = self.project.root().map(Path::to_path_buf) else { return Err(tl!("No folder open").to_owned()) };
        let open = self.documents_under(from);
        // A file that is written by its name keeps its extension while it is open.
        if let Some(name) = name
            && from.extension() != Path::new(name).extension()
            && let Some(doc) = open.iter().filter_map(|u| self.session.document_by_id(u.id)).find(|d| d.is_binary_backed())
        {
            return Err(fmt(tl!("{name} is open as a binary file: close it before giving it another extension."), &[("name", doc.name())]));
        }
        let to = project_ops::move_into(&root, from, folder, name).map_err(|e| said(&e))?;
        for under in &open {
            let Some(index) = self.session.position_of(under.id) else { continue };
            if let Some(doc) = self.session.document_mut(index) {
                doc.relocate(under.now_at(&to));
            }
            self.recovery_retake(under.id);
        }
        self.project.follow(from, Some(&to));
        self.project.reveal(&to);
        Ok(to)
    }

    pub(crate) fn move_in_project(&mut self, form: &MoveForm) {
        match self.move_in_project_as(&form.from, &form.into, None) {
            Ok(to) => {
                let root = self.project.root().map(Path::to_path_buf).unwrap_or_default();
                self.status = fmt(tl!("Moved to {path}"), &[("path", &relative(&root, &to))]);
            }
            Err(why) => self.message(tl!("Couldn't move it"), why),
        }
    }

    pub(crate) fn delete_in_project(&mut self, form: &DeleteForm) {
        let Some(root) = self.project.root().map(Path::to_path_buf) else { return };
        // The documents that hold nothing but what is in the files go with them.
        let saved: Vec<u64> = self
            .documents_under(&form.path)
            .into_iter()
            .filter(|u| self.session.document_by_id(u.id).is_some_and(|d| !d.is_dirty()))
            .map(|u| u.id)
            .collect();
        let trash = self.trash.clone().filter(|_| form.to_trash);
        if form.to_trash && trash.is_none() {
            return;
        }
        match project_ops::delete(&root, &form.path, trash.as_ref()) {
            Ok(()) => {
                for id in saved {
                    self.close_document(id);
                }
                self.project.follow(&form.path, None);
                // The keyboard goes to the folder it was in, where there is a row for that.
                self.project.cursor = form.path.parent().filter(|p| *p != root).map(Path::to_path_buf);
                self.project.focus_cursor = self.project.cursor.is_some();
                let name = name_of(&form.path);
                self.status = if form.to_trash {
                    fmt(tl!("Moved {name} to the Trash"), &[("name", &name)])
                } else {
                    fmt(tl!("Deleted {name}"), &[("name", &name)])
                };
            }
            // The Trash did not take it after all: ask about deleting it for good.
            Err(OpError::NoTrash) => {
                let mut again = form.clone();
                again.to_trash = false;
                self.dialog = Some(Dialog::ProjectDelete(Box::new(again)));
            }
            Err(e) => self.message(tl!("Couldn't delete it"), said(&e)),
        }
    }

    /// Do what the typed name is for.
    fn use_name(&mut self, form: &NameForm) -> Result<(), String> {
        let name = form.name.trim();
        match &form.what {
            NameFor::Rename(path) => {
                if name == name_of(path) {
                    return Ok(());
                }
                let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
                self.move_in_project_as(path, &folder, Some(name))?;
                self.status = fmt(tl!("Renamed to {name}"), &[("name", name)]);
            }
            NameFor::NewFile(folder) | NameFor::NewFolder(folder) => {
                let what = if matches!(form.what, NameFor::NewFile(_)) { New::File } else { New::Folder };
                let Some(root) = self.project.root().map(Path::to_path_buf) else { return Err(tl!("No folder open").to_owned()) };
                let made = project_ops::create(&root, folder, name, what).map_err(|e| said(&e))?;
                self.project.refresh();
                self.project.reveal(&made);
                self.status = fmt(tl!("Created {name}"), &[("name", name)]);
                if what == New::File {
                    // Opened, with the keyboard in the editor to write it.
                    self.project.focus_cursor = false;
                    self.open_path(&made);
                }
            }
        }
        Ok(())
    }

    /// The window that asks for the name of a new file or folder, or for a new name.
    pub(crate) fn show_project_name(&mut self, ctx: &egui::Context) {
        let Some(Dialog::ProjectName(mut form)) = self.dialog.take() else { return };
        let root = self.project.root().map(Path::to_path_buf).unwrap_or_default();
        let place = |folder: &Path| if folder == root { name_of(&root) } else { relative(&root, folder) };
        let (title, text, label, button) = match &form.what {
            NameFor::NewFile(folder) => {
                (tl!("New File"), fmt(tl!("In {folder}"), &[("folder", &place(folder))]), tl!("Name of the new file"), tl!("Create"))
            }
            NameFor::NewFolder(folder) => {
                (tl!("New Folder"), fmt(tl!("In {folder}"), &[("folder", &place(folder))]), tl!("Name of the new folder"), tl!("Create"))
            }
            NameFor::Rename(path) => (tl!("Rename"), relative(&root, path), tl!("The new name"), tl!("Rename")),
        };
        let icon = match &form.what {
            NameFor::NewFile(_) => "file-plus",
            NameFor::NewFolder(_) => "folder",
            NameFor::Rename(_) => "text-cursor-input",
        };
        let hint = match &form.what {
            NameFor::NewFile(_) => tl!("name.xml"),
            NameFor::NewFolder(_) => tl!("folder name"),
            NameFor::Rename(_) => "",
        };
        let mut answer = None;
        let (_, escaped) = kit::question(ctx, "xmlcraft-project-name", 440.0, icon, Tone::Accent, title, &text, |ui| {
            ui.add_space(kit::GAP_GROUP);
            let field = ui.add(widgets::line(&mut form.name).hint_text(hint).desired_width(f32::INFINITY));
            widgets::name_for_assistive_technology(ui, &field, label);
            if std::mem::take(&mut form.focus) {
                field.request_focus();
                // The name without its extension is selected, so that typing replaces that and keeps the kind of file.
                let stem = form.name.rfind('.').filter(|at| *at > 0).and_then(|at| form.name.get(..at)).unwrap_or(&form.name);
                let end = stem.chars().count();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field.id) {
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
                    state.store(ui.ctx(), field.id);
                }
            }
            if field.changed() {
                form.error = None;
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                answer = Some(true);
            }
            if let Some(message) = &form.error {
                ui.add_space(kit::GAP);
                kit::banner(ui, Tone::Bad, message);
            }
            match kit::actions(ui, &[(button, PillKind::Primary), (tl!("Cancel"), PillKind::Secondary)]) {
                Some(0) => answer = Some(true),
                Some(_) => answer = Some(false),
                None => {}
            }
        });
        match answer.or(escaped.then_some(false)) {
            Some(true) => {
                if let Err(why) = self.use_name(&form) {
                    form.error = Some(why);
                    form.focus = true;
                    self.dialog = Some(Dialog::ProjectName(form));
                }
            }
            Some(false) => {}
            None => self.dialog = Some(Dialog::ProjectName(form)),
        }
        // A quit that was waiting for this question to be out of the way goes on.
        if self.dialog.is_none() {
            self.continue_quit(ctx);
        }
    }
}
