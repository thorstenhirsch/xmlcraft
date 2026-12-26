//! Rename, on an XML Schema: the component whose name the caret is on is renamed in its declaration and in every reference to it,
//! in every file of the schema (`xmlcraft_engine::xsd_rename`). Files that are not open are opened, so the change is there to see,
//! to undo and to save; nothing is written.

use std::path::PathBuf;
use std::sync::Arc;

use xmlcraft_engine::Document;
use xmlcraft_engine::doc_kind::DocKind;
use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_engine::xsd_rename::{Plan, Refusal, component_at, could_be_a_schema, places, plan};
use xmlcraft_platform::files;
use xmlcraft_text::Edit;

use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, plural, tl};
use crate::structure::RenameForm;
use crate::tools::schema::same_location;

fn words(why: Refusal) -> &'static str {
    match why {
        Refusal::NotOnAName => tl!("The caret is not on the name of a schema component."),
        Refusal::BuiltIn => tl!("The name is built into XML Schema and cannot be changed."),
        Refusal::NotDeclared => tl!("No file of the schema that could be read declares the name."),
        Refusal::NotAName => tl!("That is not a name. Start with a letter or an underscore; go on with letters, digits, . - and _."),
        Refusal::Unchanged => tl!("That is the name it has."),
        Refusal::Taken => tl!("There is a component of this kind with that name already."),
        Refusal::TooLarge => tl!("The file is too large for this."),
    }
}

impl XmlCraftApp {
    /// Ask for the new name of the component the caret is on, if the document is a schema and the caret is on one. False: there is
    /// nothing of a schema here, and the command is about the element.
    pub(crate) fn open_rename_component(&mut self) -> bool {
        if self.active_doc_kind() != Some(DocKind::Xsd) {
            return false;
        }
        let Some(doc) = self.session.active_document() else { return false };
        let (shown, text, at) = (doc.id(), doc.editor().text(), doc.editor().primary().start());
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        if xmlcraft_engine::guard(|| component_at(&text, &location, at)).ok().flatten().is_none() {
            return false;
        }
        // The other schemas that are open: one that includes this one is changed with it.
        let others: Vec<(String, String)> = self
            .session
            .documents()
            .iter()
            .filter(|d| d.id() != shown)
            .filter_map(|d| Some((d.path()?.to_string_lossy().into_owned(), d.editor().text())))
            .filter(|(_, text)| could_be_a_schema(text))
            .collect();
        // (Nothing is downloaded to rename: a file that is only on the web could not be changed anyway.)
        let resolver = self.network.local_resolver(Arc::new(OpenDocuments::new(self.open_documents())));
        match xmlcraft_engine::guard(|| plan(&text, &location, at, &others, &resolver)) {
            Ok(Ok(found)) => self.dialog = Some(Dialog::RenameElement(Box::new(RenameForm::component(at, found)))),
            Ok(Err(why)) => self.status = words(why).to_owned(),
            Err(_) => self.status = tl!("The schema could not be read.").to_owned(),
        }
        true
    }

    /// Rename as `found` says to `new`; the message to show, or why not.
    pub(crate) fn rename_component_now(&mut self, found: &Plan, new: &str) -> Result<String, String> {
        found.check(new).map_err(|why| words(why).to_owned())?;
        let shown = self.session.active_document().map(Document::id).ok_or_else(|| tl!("The document is gone.").to_owned())?;
        let made = self.change_schema_files(found, new, shown);
        // The document the command was given on stays in front, whatever was opened for it.
        let front = self.session.position_of(shown);
        self.session.set_active(front);
        made?;
        self.focus_editor = true;
        let (old, places) = (found.component.name.as_str(), found.places().to_string());
        Ok(if found.files.len() > 1 {
            let files = found.files.len().to_string();
            fmt(
                tl!("Renamed {old} to {new}, places: {n}, files: {files}. Save the changed files to keep it."),
                &[("old", old), ("new", new), ("n", &places), ("files", &files)],
            )
        } else {
            fmt(tl!("Renamed {old} to {new}, places: {n}"), &[("old", old), ("new", new), ("n", &places)])
        })
    }

    /// Open every file of the plan, work out every change, and only then make them: all of the files or none.
    fn change_schema_files(&mut self, found: &Plan, new: &str, shown: u64) -> Result<(), String> {
        let here = self
            .session
            .position_of(shown)
            .and_then(|i| self.session.document(i))
            .and_then(|d| d.path().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let mut changes: Vec<(u64, Vec<Edit>)> = Vec::new();
        for file in &found.files {
            let id = if xmlcraft_resolve::normalized(&file.location) == xmlcraft_resolve::normalized(&here) {
                shown
            } else {
                self.schema_file_document(&file.location)?
            };
            let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document(i)) else {
                return Err(tl!("The document is gone.").to_owned());
            };
            let ranges = places(&doc.editor().text(), &file.location, &found.component, &file.readings);
            if ranges.len() != file.places {
                return Err(fmt(tl!("{file} changed while this was open. Nothing was changed."), &[("file", doc.name())]));
            }
            changes.push((id, ranges.into_iter().map(|range| Edit { range, text: new.to_owned() }).collect()));
        }
        for (id, edits) in changes {
            let index = self.session.position_of(id);
            let Some(doc) = index.and_then(|i| self.session.document_mut(i)) else { continue };
            if !doc.editor_mut().apply_edits(&edits) {
                return Err(fmt(tl!("{file} could not be changed."), &[("file", doc.name())]));
            }
        }
        Ok(())
    }

    /// The document that is the file `location`, opened now if it is not yet.
    fn schema_file_document(&mut self, location: &str) -> Result<u64, String> {
        if let Some(doc) = self.session.documents().iter().find(|d| d.path().is_some_and(|p| same_location(location, p))) {
            return Ok(doc.id());
        }
        let cannot = || fmt(tl!("The name is also written in {file}, which cannot be changed. Nothing was changed."), &[("file", location)]);
        let path = xmlcraft_resolve::file_path(location).map(PathBuf::from).filter(|p| p.is_file()).ok_or_else(cannot)?;
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let loaded = files::read_file(&path).map_err(|_| cannot())?;
        let index = self.session.open(Some(path), &loaded.bytes, Some(loaded.stamp)).map_err(|_| cannot())?;
        self.session.document(index).map(Document::id).ok_or_else(cannot)
    }
}

/// What the question about renaming `found` says.
pub(crate) fn question(found: &Plan) -> (&'static str, String) {
    use xmlcraft_engine::xsd_rename::ComponentKind;
    let title = match found.component.kind {
        ComponentKind::Type => tl!("Rename Type"),
        ComponentKind::Element => tl!("Rename Element"),
        ComponentKind::Attribute => tl!("Rename Attribute"),
        ComponentKind::Group => tl!("Rename Group"),
        ComponentKind::AttributeGroup => tl!("Rename Attribute Group"),
        ComponentKind::Constraint => tl!("Rename Key"),
    };
    let places = found.places();
    let mut text = if found.files.len() > 1 {
        let files = found.files.len().to_string();
        fmt(
            tl!("{n} places in {files} files are changed. They are left unsaved, and each can be undone on its own."),
            &[("n", &places.to_string()), ("files", &files)],
        )
    } else {
        plural(places, tl!("{count} place is changed, as one step you can undo."), tl!("{count} places are changed, as one step you can undo."))
    };
    text.push(' ');
    text.push_str(tl!("Documents that use the schema are not changed."));
    (title, text)
}

/// The names of the files that are changed, when there are several.
pub(crate) fn files_line(found: &Plan) -> Option<String> {
    const SHOWN: usize = 6;
    if found.files.len() < 2 {
        return None;
    }
    let names: Vec<&str> = found.files.iter().take(SHOWN).map(|f| f.location.rsplit(['/', '\\']).next().unwrap_or(&f.location)).collect();
    let mut line = fmt(tl!("Files: {names}"), &[("names", &names.join(", "))]);
    if found.files.len() > SHOWN {
        let more = (found.files.len().saturating_sub(SHOWN)).to_string();
        line.push(' ');
        line.push_str(&fmt(tl!("and {n} more"), &[("n", &more)]));
    }
    Some(line)
}
