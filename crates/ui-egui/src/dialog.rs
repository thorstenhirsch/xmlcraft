//! The questions the app asks: unsaved changes, a file that changed on disk, a character the encoding cannot hold, and plain messages.

use std::path::PathBuf;

use crate::XmlCraftApp;
use crate::documents::AfterClose;
use crate::i18n::{fmt, tl};
use crate::kit::{self, PillKind, Tone};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Dialog {
    /// A document with unsaved changes is being closed (or the app is quitting).
    Unsaved {
        id: u64,
        then: AfterClose,
    },
    /// The file changed on disk since it was read, and saving would replace it.
    OverwriteChanged {
        id: u64,
        path: PathBuf,
        then: Option<AfterClose>,
    },
    /// The encoding cannot hold a character of the text.
    Unmappable {
        id: u64,
        path: PathBuf,
        then: Option<AfterClose>,
        character: char,
    },
    /// The file had bytes that were not valid, and saving over it would make that permanent.
    Lossy {
        id: u64,
        then: Option<AfterClose>,
    },
    /// The file changed on disk while the document has edits.
    Reload {
        id: u64,
    },
    /// Reverting would throw edits away.
    ConfirmRevert {
        id: u64,
    },
    /// Documents with unsaved changes that an earlier session left (a crash, a power cut): recover them or throw them away.
    Recover {
        count: usize,
        names: String,
    },
    /// A grammar made from a document was saved: assign it to that document?
    OfferAssign {
        offer: crate::generate::AssignOffer,
        /// What would be written for the grammar.
        location: String,
    },
    /// Asks for a line (and column) to go to; the answer is typed into the app's `goto_input`.
    GoToLine,
    /// Which DTD or schema to assign to the document (drawn by `assign.rs`).
    AssignSchema(Box<crate::assign::AssignForm>),
    /// Map to a File…: the form of `catalog_ui.rs`.
    MapSchema(Box<crate::catalog_ui::MapForm>),
    /// What the resolver tried for the schema a document names.
    Resolution {
        text: String,
    },
    /// The About window (drawn by `about.rs`).
    About(Box<crate::about::AboutForm>),
    /// The Check for Updates window (drawn by `updates.rs`).
    Updates(Box<crate::updates::UpdateForm>),
    /// Preferences (drawn by `preferences.rs`; what it edits is the app's own state).
    Preferences,
    /// What a model proposes (drawn by `ai/review.rs`; what it holds is in the app's AI state).
    Review,
    /// Check a Folder of Invoices (drawn by `invoice_folder.rs`; what it holds is the app's own state).
    InvoiceFolder,
    /// New E-Invoice (drawn by `invoice_form.rs`; what it holds is the app's own state).
    InvoiceForm,
    /// A PDF without XML was opened: make an e-invoice from it?
    PlainPdf {
        path: PathBuf,
    },
    /// The kinds of document to start from (drawn by `new_from_template.rs`).
    NewFromTemplate(Box<crate::new_from_template::TemplateForm>),
    /// The snippets to choose from (drawn by `snippets.rs`).
    InsertSnippet(Box<crate::snippets::SnippetForm>),
    /// The options of Generate Schema (drawn by `generate.rs`).
    GenerateSchema(Box<crate::generate::SchemaForm>),
    /// The options of Generate Sample XML (drawn by `generate.rs`).
    GenerateSample(Box<crate::generate::SampleForm>),
    /// The new name of an element (drawn by `structure.rs`).
    RenameElement(Box<crate::structure::RenameForm>),
    /// Replace in Files asks before it changes files (drawn by `tools/search.rs`).
    /// The list of the bookmarks of the open documents (`bookmarks.rs`).
    Bookmarks(crate::bookmarks::BookmarkList),
    ReplaceInFiles(Box<crate::tools::search::ReplaceConfirm>),
    /// The name of a new file or folder of the project, or a new name (drawn by `tools/project/ops.rs`).
    ProjectName(Box<crate::tools::project::NameForm>),
    /// A file or folder of the project is about to be deleted.
    ProjectDelete(Box<crate::tools::project::DeleteForm>),
    /// A file or folder of the project was dragged onto another folder.
    ProjectMove(Box<crate::tools::project::MoveForm>),
    Message {
        title: String,
        text: String,
    },
    /// Something to read, not a failure: a resolution trail, for instance.
    Information {
        title: String,
        text: String,
    },
}

/// The icon of a question, and how serious it is.
fn icon_of(dialog: &Dialog) -> (&'static str, Tone) {
    match dialog {
        Dialog::Unsaved { .. } => ("save", Tone::Warn),
        Dialog::OverwriteChanged { .. } | Dialog::Unmappable { .. } | Dialog::Lossy { .. } => ("triangle-alert", Tone::Warn),
        Dialog::ConfirmRevert { .. } => ("undo-2", Tone::Warn),
        Dialog::ProjectDelete(_) => ("trash-2", Tone::Warn),
        Dialog::ProjectMove(_) => ("folder-open", Tone::Accent),
        Dialog::GoToLine => ("text-cursor-input", Tone::Accent),
        Dialog::Recover { .. } => ("file-check", Tone::Accent),
        Dialog::Reload { .. } => ("info", Tone::Accent),
        Dialog::PlainPdf { .. } => ("receipt-text", Tone::Accent),
        Dialog::OfferAssign { .. } => ("book-open", Tone::Accent),
        // Messages report a failure (a file that could not be saved or read).
        Dialog::Message { .. } => ("circle-x", Tone::Bad),
        Dialog::Information { .. } => ("info", Tone::Accent),
        Dialog::Resolution { .. } => ("search", Tone::Accent),
        _ => ("info", Tone::Neutral),
    }
}

impl Dialog {
    /// Whether this question was asked on the way to quitting, so that answering it with anything but a yes ends the quit. (The others
    /// are about something else: the quit goes on once they are answered.)
    fn belongs_to_quit(&self) -> bool {
        match self {
            Dialog::Unsaved { then, .. } => *then == AfterClose::Quit,
            Dialog::OverwriteChanged { then, .. } | Dialog::Unmappable { then, .. } | Dialog::Lossy { then, .. } => *then == Some(AfterClose::Quit),
            Dialog::Reload { .. }
            | Dialog::Recover { .. }
            | Dialog::ConfirmRevert { .. }
            | Dialog::Message { .. }
            | Dialog::Information { .. }
            | Dialog::GoToLine
            | Dialog::OfferAssign { .. }
            | Dialog::ProjectName(_)
            | Dialog::ProjectDelete(_)
            | Dialog::ProjectMove(_)
            | Dialog::AssignSchema(_)
            | Dialog::MapSchema(_)
            | Dialog::Resolution { .. }
            | Dialog::About(_)
            | Dialog::Updates(_)
            | Dialog::Preferences
            | Dialog::Review
            | Dialog::InvoiceFolder
            | Dialog::InvoiceForm
            | Dialog::PlainPdf { .. }
            | Dialog::NewFromTemplate(_)
            | Dialog::InsertSnippet(_)
            | Dialog::GenerateSchema(_)
            | Dialog::GenerateSample(_)
            | Dialog::RenameElement(_)
            | Dialog::ReplaceInFiles(_)
            | Dialog::Bookmarks(_) => false,
        }
    }
}

/// What a button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Map,
    Save,
    Discard,
    Cancel,
    Overwrite,
    WriteReferences,
    SaveAsUtf8,
    SaveAs,
    Reload,
    Keep,
    Recover,
    Revert,
    Go,
    Assign,
    Delete,
    Move,
    Invoice,
    Ok,
}

struct Describe {
    title: String,
    text: String,
    /// The buttons, the first being the default.
    buttons: Vec<(&'static str, Choice)>,
    /// A line of text to type into.
    input: bool,
}

impl XmlCraftApp {
    fn document_name(&self, id: u64) -> String {
        self.session.position_of(id).and_then(|i| self.session.document(i)).map(|d| d.name().to_owned()).unwrap_or_default()
    }

    fn describe(&self, dialog: &Dialog) -> Describe {
        match dialog {
            Dialog::Unsaved { id, .. } => Describe {
                title: fmt(tl!("Save changes to {name}?"), &[("name", &self.document_name(*id))]),
                text: tl!("Your changes will be lost if you don't save them.").to_owned(),
                buttons: vec![(tl!("Save"), Choice::Save), (tl!("Don't Save"), Choice::Discard), (tl!("Cancel"), Choice::Cancel)],
                input: false,
            },
            Dialog::OverwriteChanged { id, .. } => Describe {
                title: fmt(tl!("{name} changed on disk"), &[("name", &self.document_name(*id))]),
                text: tl!("Another program changed the file after it was opened here. Saving now replaces its changes with yours.").to_owned(),
                buttons: vec![(tl!("Cancel"), Choice::Cancel), (tl!("Overwrite"), Choice::Overwrite)],
                input: false,
            },
            Dialog::Unmappable { id, character, .. } => Describe {
                title: fmt(tl!("{name} has a character its encoding cannot hold"), &[("name", &self.document_name(*id))]),
                text: fmt(
                    tl!("The character '{character}' (U+{code}) cannot be written in this file's encoding. Write it as a character reference (possible in text and attribute values), or save the file as UTF-8."),
                    &[("character", &character.to_string()), ("code", &format!("{:04X}", u32::from(*character)))],
                ),
                buttons: vec![
                    (tl!("Save as UTF-8"), Choice::SaveAsUtf8),
                    (tl!("Write character references"), Choice::WriteReferences),
                    (tl!("Cancel"), Choice::Cancel),
                ],
                input: false,
            },
            Dialog::Lossy { id, .. } => Describe {
                title: fmt(tl!("{name} cannot be saved over"), &[("name", &self.document_name(*id))]),
                text: tl!("The file has bytes that are not valid in its encoding. They are shown as �, and saving over the file would replace them for good. Save a copy under another name instead.").to_owned(),
                buttons: vec![(tl!("Save As…"), Choice::SaveAs), (tl!("Cancel"), Choice::Cancel)],
                input: false,
            },
            Dialog::Reload { id } => Describe {
                title: fmt(tl!("{name} changed on disk"), &[("name", &self.document_name(*id))]),
                text: tl!("Another program changed the file, and you have unsaved changes here. Reloading discards your changes.").to_owned(),
                buttons: vec![(tl!("Keep my version"), Choice::Keep), (tl!("Reload"), Choice::Reload), (tl!("Cancel"), Choice::Cancel)],
                input: false,
            },
            Dialog::Recover { count, names } => Describe {
                title: tl!("Recover unsaved work?").to_owned(),
                text: fmt(
                    tl!("XmlCraft did not end normally last time, and {count} documents had unsaved changes: {names}. Recover opens them with those changes (nothing is saved until you save); Discard deletes what was kept."),
                    &[("count", &count.to_string()), ("names", names)],
                ),
                buttons: vec![(tl!("Recover"), Choice::Recover), (tl!("Later"), Choice::Cancel), (tl!("Discard"), Choice::Discard)],
                input: false,
            },
            Dialog::ConfirmRevert { id } => Describe {
                title: fmt(tl!("Revert {name}?"), &[("name", &self.document_name(*id))]),
                text: tl!("This discards your unsaved changes and reads the file again.").to_owned(),
                buttons: vec![(tl!("Cancel"), Choice::Cancel), (tl!("Revert"), Choice::Revert)],
                input: false,
            },
            Dialog::PlainPdf { path } => Describe {
                title: fmt(tl!("{name} has no XML inside"), &[("name", &path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())]),
                text: tl!("XmlCraft can make an e-invoice from its pages: type the values beside them, or have AI read them first and check each one.").to_owned(),
                buttons: vec![(tl!("Make an E-Invoice…"), Choice::Invoice), (tl!("Cancel"), Choice::Cancel)],
                input: false,
            },
            Dialog::OfferAssign { offer, location } => Describe {
                title: fmt(tl!("Assign {location} to {name}?"), &[("location", location), ("name", &self.document_name(offer.document()))]),
                text: fmt(
                    tl!("It was made from {name}. Assigning it adds a reference to that document, so that it is checked and completed with it. One Undo takes the reference away."),
                    &[("name", &self.document_name(offer.document()))],
                ),
                buttons: vec![(tl!("Assign"), Choice::Assign), (tl!("Not Now"), Choice::Cancel)],
                input: false,
            },
            Dialog::GoToLine => Describe {
                title: tl!("Go to Line").to_owned(),
                text: tl!("Type a line number, or line:column.").to_owned(),
                buttons: vec![(tl!("Go"), Choice::Go), (tl!("Cancel"), Choice::Cancel)],
                input: true,
            },
            Dialog::Message { title, text } | Dialog::Information { title, text } => {
                Describe { title: title.clone(), text: text.clone(), buttons: vec![(tl!("OK"), Choice::Ok)], input: false }
            }
            Dialog::Resolution { text } => Describe {
                title: tl!("Schema Resolution").to_owned(),
                text: text.clone(),
                buttons: vec![(tl!("OK"), Choice::Ok), (tl!("Map to a File…"), Choice::Map)],
                input: false,
            },
            Dialog::ProjectDelete(form) => {
                let (title, text) = crate::tools::project::delete_question(form);
                let buttons = if form.to_trash {
                    vec![(tl!("Move to Trash"), Choice::Delete), (tl!("Cancel"), Choice::Cancel)]
                } else {
                    // What cannot be undone is not what Enter does.
                    vec![(tl!("Cancel"), Choice::Cancel), (tl!("Delete"), Choice::Delete)]
                };
                Describe { title, text, buttons, input: false }
            }
            Dialog::ProjectMove(form) => {
                let (title, text) = crate::tools::project::move_question(self, form);
                Describe { title, text, buttons: vec![(tl!("Move"), Choice::Move), (tl!("Cancel"), Choice::Cancel)], input: false }
            }
            // These are forms, drawn by `assign.rs`, `catalog_ui.rs`, `about.rs` and `generate.rs`; this is only here to be total.
            Dialog::AssignSchema(_)
            | Dialog::MapSchema(_)
            | Dialog::About(_)
            | Dialog::Updates(_)
            | Dialog::Preferences
            | Dialog::Review
            | Dialog::InvoiceFolder
            | Dialog::InvoiceForm
            | Dialog::NewFromTemplate(_)
            | Dialog::InsertSnippet(_)
            | Dialog::GenerateSchema(_)
            | Dialog::GenerateSample(_)
            | Dialog::RenameElement(_)
            | Dialog::ReplaceInFiles(_)
            | Dialog::ProjectName(_)
            | Dialog::Bookmarks(_) => {
                Describe { title: String::new(), text: String::new(), buttons: vec![(tl!("Cancel"), Choice::Cancel)], input: false }
            }
        }
    }

    /// Draw the question being asked, if any, and act on the answer.
    pub(crate) fn show_dialog(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Some(Dialog::AssignSchema(_))) {
            self.show_assign(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::MapSchema(_))) {
            self.show_map_schema(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::About(_))) {
            self.show_about(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::Updates(_))) {
            self.show_updates(ctx);
            return;
        }
        // A proposal under review comes back when another question that interrupted it is answered.
        if self.dialog.is_none() && self.ai.review.is_some() {
            self.dialog = Some(Dialog::Review);
        }
        if matches!(self.dialog, Some(Dialog::Review)) {
            self.show_review(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::InvoiceFolder)) {
            self.show_invoice_folder(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::InvoiceForm)) {
            self.show_invoice_form(ctx);
            return;
        }
        // A form that another question interrupted comes back when that is answered.
        if self.dialog.is_none() && self.invoice_form.is_some() {
            self.dialog = Some(Dialog::InvoiceForm);
            self.show_invoice_form(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::Preferences)) {
            self.show_preferences(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::NewFromTemplate(_))) {
            self.show_new_from_template(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::InsertSnippet(_))) {
            self.show_insert_snippet(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::GenerateSchema(_) | Dialog::GenerateSample(_))) {
            self.show_generate(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::RenameElement(_))) {
            self.show_rename_element(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::ProjectName(_))) {
            self.show_project_name(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::Bookmarks(_))) {
            self.show_bookmarks(ctx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::ReplaceInFiles(_))) {
            self.show_replace_confirm(ctx);
            return;
        }
        let Some(dialog) = self.dialog.clone() else { return };
        let described = self.describe(&dialog);
        let (icon, tone) = icon_of(&dialog);
        let mut chosen = None;
        // Trails are lines of addresses: they get more room.
        let width = if matches!(dialog, Dialog::Resolution { .. }) { 620.0 } else { 440.0 };
        let (_, escaped) = kit::question(ctx, "xmlcraft-dialog", width, icon, tone, &described.title, &described.text, |ui| {
            if described.input {
                ui.add_space(kit::GAP_GROUP);
                let id = egui::Id::unique("xmlcraft-dialog-input");
                let edit =
                    ui.add(crate::widgets::line(&mut self.goto_input).id(id).hint_text(tl!("Line or line:column")).desired_width(f32::INFINITY));
                crate::widgets::name_for_assistive_technology(ui, &edit, tl!("Line or line:column"));
                // Given the keyboard once, when the dialog opens: asking every frame would take it back from Go and Cancel after a Tab.
                if std::mem::take(&mut self.goto_focus) {
                    edit.request_focus();
                }
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    chosen = Some(Choice::Go);
                }
            }
            let answers: Vec<(&str, PillKind)> = described
                .buttons
                .iter()
                .enumerate()
                .map(|(index, (label, choice))| {
                    let kind = match choice {
                        _ if index == 0 => PillKind::Primary,
                        Choice::Discard | Choice::Overwrite | Choice::Revert | Choice::Reload | Choice::Delete => PillKind::Danger,
                        _ => PillKind::Secondary,
                    };
                    (*label, kind)
                })
                .collect();
            if let Some(index) = kit::actions(ui, &answers) {
                chosen = described.buttons.get(index).map(|(_, choice)| *choice);
            }
        });
        // Escape or a click outside is the safe answer: never one that decides something (not "Keep my version", which would let the next
        // save replace what another program wrote without asking again).
        if chosen.is_none() && escaped {
            chosen = described.buttons.iter().map(|(_, c)| *c).find(|c| matches!(c, Choice::Cancel | Choice::Ok));
        }
        if let Some(choice) = chosen {
            self.dialog = None;
            self.answer(ctx, dialog, choice);
        }
    }

    fn answer(&mut self, ctx: &egui::Context, dialog: Dialog, choice: Choice) {
        match (dialog, choice) {
            (Dialog::Unsaved { id, then }, Choice::Save) => self.save_document(ctx, id, Some(then)),
            (Dialog::Resolution { .. }, Choice::Map) => self.open_map_schema(),
            (Dialog::Unsaved { id, then }, Choice::Discard) => {
                self.close_document(id);
                if then == AfterClose::Quit {
                    self.continue_quit(ctx);
                }
            }
            (Dialog::OverwriteChanged { id, path, then }, Choice::Overwrite) => self.write_document(ctx, id, path, true, then),
            (Dialog::Unmappable { id, path, then, .. }, Choice::WriteReferences) => self.write_with_references(ctx, id, path, then),
            (Dialog::Unmappable { id, path, then, .. }, Choice::SaveAsUtf8) => self.change_encoding_and_write(ctx, id, path, then),
            (Dialog::Lossy { id, then }, Choice::SaveAs) => {
                self.pick_save_as(ctx, id, then);
            }
            (Dialog::Reload { id }, Choice::Reload) | (Dialog::ConfirmRevert { id }, Choice::Revert) => self.reload_document(id),
            (Dialog::Reload { id }, Choice::Keep) => self.keep_version(id),
            (Dialog::Recover { .. }, Choice::Recover) => self.recover_found(),
            (Dialog::OfferAssign { offer, .. }, Choice::Assign) => self.accept_assignment(offer),
            (Dialog::PlainPdf { path }, Choice::Invoice) => self.invoice_from_pdf(&path),
            (Dialog::Recover { .. }, Choice::Discard) => self.discard_found(),
            (Dialog::ProjectDelete(form), Choice::Delete) => {
                self.delete_in_project(&form);
                self.continue_quit(ctx);
            }
            (Dialog::ProjectMove(form), Choice::Move) => {
                self.move_in_project(&form);
                self.continue_quit(ctx);
            }
            (Dialog::GoToLine, Choice::Go) => {
                let input = std::mem::take(&mut self.goto_input);
                if !self.go_to_line(&input) {
                    self.status = fmt(tl!("'{text}' is not a line number"), &[("text", input.trim())]);
                }
                // A quit that was waiting for this question to be out of the way goes on.
                self.continue_quit(ctx);
            }
            // Anything else is a way out. A quit that was waiting for this answer is off; one that was only waiting for another question
            // to be out of the way goes on.
            (dialog, _) => {
                if dialog.belongs_to_quit() {
                    self.quitting = false;
                } else {
                    self.continue_quit(ctx);
                }
            }
        }
    }
}
