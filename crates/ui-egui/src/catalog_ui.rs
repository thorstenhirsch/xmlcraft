//! Catalogs in the window: Map to a File… (send a namespace or an identifier to a file, by an entry written into a catalog), and what
//! each catalog the person named maps, or why it cannot be used.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use xmlcraft_engine::catalog_edit::{self, Listed, MappingKind, NEW_CATALOG, add_mapping, reference_to};
use xmlcraft_engine::schema_link::SchemaLink;

use crate::XmlCraftApp;
use crate::dialog::Dialog;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Footer, Tone};
use crate::widgets;

/// The largest catalog looked into.
const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;

/// The fields of Map to a File….
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MapForm {
    kind: MappingKind,
    key: String,
    /// The file it is to lead to, as typed (a relative path is from the folder of the document shown) or chosen.
    file: String,
    /// The catalog the entry is written into: one of the person's, or a new file.
    catalog: Option<PathBuf>,
    error: Option<String>,
    /// The keyboard goes to the identifier once, when the dialog opens.
    focus: bool,
}

/// What a catalog maps, or why it cannot be used, as it was when its file looked like this.
#[derive(Debug)]
pub(crate) struct CatalogView {
    looked: (Option<SystemTime>, u64),
    pub(crate) state: Result<(Vec<Listed>, Vec<String>), String>,
}

/// The catalog at `path` as the resolver reads it.
fn read_catalog(path: &Path) -> Result<(Vec<Listed>, Vec<String>), String> {
    let loaded = xmlcraft_platform::files::read_file(path).map_err(|e| e.to_string())?;
    if loaded.bytes.len() as u64 > MAX_CATALOG_BYTES {
        return Err(tl!("It is too large to be shown.").to_owned());
    }
    let text = String::from_utf8(loaded.bytes).map_err(|_| tl!("It is not UTF-8.").to_owned())?;
    let location = xmlcraft_platform::file_uri::uri_of(&path.to_string_lossy());
    catalog_edit::read(&text, &location)
}

/// The same file, however its path is written.
fn same_file(a: &Path, b: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.to_path_buf());
    real(a) == real(b)
}

impl XmlCraftApp {
    /// What the catalog at `path` maps (read again when the file changes).
    pub(crate) fn catalog_view(&mut self, path: &str) -> Rc<CatalogView> {
        let looked = std::fs::metadata(path).map_or((None, 0), |m| (m.modified().ok(), m.len()));
        if let Some(view) = self.catalog_views.get(path)
            && view.looked == looked
        {
            return view.clone();
        }
        let view = Rc::new(CatalogView { looked, state: read_catalog(Path::new(path)) });
        self.catalog_views.insert(path.to_owned(), view.clone());
        view
    }

    /// Ask where an identifier or a namespace is to lead, with what the document being shown names filled in.
    pub(crate) fn open_map_schema(&mut self) {
        let data = self.session.active_document().filter(|d| d.language().is_data()).map(|d| (d.id(), d.editor().version()));
        let named = match data {
            Some((id, version)) => self.views.get(&id).and_then(|v| v.data_schema.reference_if_current(version)).map(|r| (MappingKind::Uri, r)),
            None => self.active_schema_link().and_then(|link| match link {
                SchemaLink::ExternalId { public: Some(public), .. } => Some((MappingKind::Public, public)),
                SchemaLink::ExternalId { system, .. } => system.map(|s| (MappingKind::System, s)),
                // A catalog knows a schema by its namespace wherever the document says it is.
                SchemaLink::Uri { location, namespace } => Some((MappingKind::Uri, namespace.unwrap_or(location))),
            }),
        };
        let (kind, key) = named.unwrap_or((MappingKind::Uri, String::new()));
        let catalog = self.first_catalog();
        self.dialog = Some(Dialog::MapSchema(Box::new(MapForm { kind, key, file: String::new(), catalog, error: None, focus: true })));
    }

    /// The catalog the form starts with: the first of the person's, else `catalog.xml` beside the document shown, when that is not
    /// there yet or is a catalog.
    fn first_catalog(&self) -> Option<PathBuf> {
        if let Some(first) = self.user_catalogs.first() {
            return Some(PathBuf::from(first));
        }
        let beside = self.session.active_document()?.path()?.parent()?.join("catalog.xml");
        match std::fs::metadata(&beside) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(beside),
            Ok(found) if found.len() <= MAX_CATALOG_BYTES && read_catalog(&beside).is_ok() => Some(beside),
            _ => None,
        }
    }

    /// The file the picker returned, for the form to lead to.
    pub(crate) fn picked_map_target(&mut self, path: &Path) {
        if let Some(Dialog::MapSchema(form)) = &mut self.dialog {
            form.file = path.to_string_lossy().into_owned();
            form.error = None;
        }
    }

    /// The new catalog the save panel returned.
    pub(crate) fn picked_new_catalog(&mut self, path: &Path) {
        if let Some(Dialog::MapSchema(form)) = &mut self.dialog {
            form.catalog = Some(path.to_path_buf());
            form.error = None;
        }
    }

    /// Draw the form and act on what was done in it.
    pub(crate) fn show_map_schema(&mut self, ctx: &egui::Context) {
        let Some(Dialog::MapSchema(mut form)) = self.dialog.take() else { return };
        let catalogs: Vec<PathBuf> = self.user_catalogs.iter().map(PathBuf::from).collect();
        let subtitle = tl!("Say where a namespace or an identifier leads. The answer is written into a catalog.");
        let (action, closed) =
            kit::dialog(ctx, "xmlcraft-map", 520.0, "book-open", tl!("Map to a File"), subtitle, |ui| form_ui(ui, &mut form, &catalogs));
        match action {
            Some(Action::Cancel) => return,
            None if closed => return,
            Some(Action::Target) => {
                self.dialog = Some(Dialog::MapSchema(form));
                self.pick_map_target(ctx);
                return;
            }
            Some(Action::NewCatalog) => {
                self.dialog = Some(Dialog::MapSchema(form));
                self.pick_new_catalog(ctx);
                return;
            }
            Some(Action::Add) => match self.map_now(ctx, &form) {
                Ok(message) => {
                    self.status = message;
                    return;
                }
                Err(why) => form.error = Some(why),
            },
            None => {}
        }
        // (Saving an open catalog may have asked a question of its own.)
        if self.dialog.is_none() {
            self.dialog = Some(Dialog::MapSchema(form));
        }
    }

    /// Write the entry, into the catalog's tab when it is open and into the file otherwise, and use the catalog.
    fn map_now(&mut self, ctx: &egui::Context, form: &MapForm) -> Result<String, String> {
        let key = form.key.trim();
        if key.is_empty() {
            return Err(tl!("Type the namespace or the identifier.").to_owned());
        }
        let file = Some(form.file.trim()).filter(|f| !f.is_empty()).ok_or_else(|| tl!("Choose the file it leads to.").to_owned())?;
        let catalog = form.catalog.as_deref().ok_or_else(|| tl!("Choose the catalog, or make a new one.").to_owned())?;
        let catalog = std::path::absolute(catalog).map_err(|e| e.to_string())?;
        let folder = self.session.active_document().and_then(|d| d.path()).and_then(Path::parent);
        let file = folder.map_or_else(|| PathBuf::from(file), |folder| folder.join(file));
        let target =
            std::fs::canonicalize(&file).map_err(|e| fmt(tl!("{file}: {why}"), &[("file", &file.to_string_lossy()), ("why", &e.to_string())]))?;
        let open = self.session.documents().iter().find(|d| d.path().is_some_and(|p| same_file(p, &catalog))).map(|d| (d.id(), d.is_dirty()));
        let mut unsaved = false;
        match open {
            Some((id, dirty)) => {
                let index = self.session.position_of(id).ok_or_else(|| tl!("The document is gone.").to_owned())?;
                let doc = self.session.document_mut(index).ok_or_else(|| tl!("The document is gone.").to_owned())?;
                let text = doc.editor().text();
                let real = doc.path().map_or_else(|| catalog.clone(), Path::to_path_buf);
                let edits = add_mapping(&text, form.kind, key, &reference_to(&text, &real, &target))?;
                if !edits.is_empty() && !doc.editor_mut().apply_edits(&edits) {
                    return Err(tl!("The text could not be changed.").to_owned());
                }
                // A tab that had nothing unsaved is saved, so that the entry is in use; one that had is left to the person.
                if dirty {
                    unsaved = true;
                } else if !edits.is_empty() {
                    self.save_document(ctx, id, None);
                }
            }
            None => {
                let (text, folder) = match xmlcraft_platform::files::read_file(&catalog) {
                    Ok(loaded) => (String::from_utf8(loaded.bytes).map_err(|_| tl!("The catalog is not UTF-8.").to_owned())?, None),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (NEW_CATALOG.to_owned(), catalog.parent()),
                    Err(e) => return Err(e.to_string()),
                };
                // (A file that is not there yet has its folder's real name.)
                let real = match folder.and_then(|f| std::fs::canonicalize(f).ok()).zip(catalog.file_name()) {
                    Some((folder, name)) => folder.join(name),
                    None => std::fs::canonicalize(&catalog).unwrap_or_else(|_| catalog.clone()),
                };
                let edits = add_mapping(&text, form.kind, key, &reference_to(&text, &real, &target))?;
                let new = xmlcraft_text::apply_edits(&text, &edits);
                xmlcraft_platform::files::write_file(&catalog, new.as_bytes()).map_err(|e| e.to_string())?;
            }
        }
        // Used from now on; what was asked for before is asked for again.
        match self.user_catalogs.iter().position(|c| same_file(Path::new(c), &catalog)) {
            Some(_) => self.catalogs_changed(),
            None => self.add_user_catalog(&catalog.to_string_lossy()),
        }
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(if unsaved {
            tl!("Added to the open catalog. Save it to use it.").to_owned()
        } else {
            fmt(tl!("{key} now leads to {name}"), &[("key", key), ("name", &name)])
        })
    }
}

enum Action {
    Target,
    NewCatalog,
    Add,
    Cancel,
}

fn form_ui(ui: &mut egui::Ui, form: &mut MapForm, catalogs: &[PathBuf]) -> Option<Action> {
    let mut action = None;
    kit::section(ui, tl!("What"), |ui| {
        let kinds = [
            (MappingKind::Uri, tl!("Namespace or address")),
            (MappingKind::System, tl!("System identifier")),
            (MappingKind::Public, tl!("Public identifier")),
        ];
        kit::segmented(ui, &mut form.kind, &kinds);
        let field = ui.add(widgets::line(&mut form.key).hint_text("urn:example:orders").desired_width(f32::INFINITY));
        widgets::name_for_assistive_technology(ui, &field, tl!("The namespace or the identifier"));
        if std::mem::take(&mut form.focus) {
            field.request_focus();
        }
        if field.changed() {
            form.error = None;
        }
    });
    kit::section(ui, tl!("Leads to"), |ui| {
        // Browse at the right edge, the field in what is left.
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), kit::PILL_HEIGHT), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = kit::GAP;
            if kit::pill(ui, kit::PillKind::Secondary, Some("folder-open"), tl!("Browse…")).clicked() {
                action = Some(Action::Target);
            }
            let field = ui.add(widgets::line(&mut form.file).hint_text(tl!("A schema or DTD file")).desired_width(ui.available_width()));
            widgets::name_for_assistive_technology(ui, &field, tl!("The file it leads to"));
            if field.changed() {
                form.error = None;
            }
        });
    });
    kit::section(ui, tl!("Written into"), |ui| {
        for catalog in catalogs {
            let chosen = form.catalog.as_deref() == Some(catalog.as_path());
            if ui.add(widgets::radio(chosen, catalog.to_string_lossy().into_owned())).clicked() {
                form.catalog = Some(catalog.clone());
                form.error = None;
            }
        }
        if let Some(new) = form.catalog.as_ref().filter(|c| !catalogs.contains(c)) {
            let _ = ui.add(widgets::radio(true, new.to_string_lossy().into_owned()));
        }
        if kit::pill(ui, kit::PillKind::Secondary, Some("plus"), tl!("New Catalog…")).clicked() {
            action = Some(Action::NewCatalog);
        }
        kit::help(ui, tl!("The catalog is added to the ones in Preferences, which are asked before the schemas that ship with the app."));
    });
    if let Some(message) = &form.error {
        ui.add_space(kit::GAP_GROUP);
        kit::banner(ui, Tone::Bad, message);
    }
    match kit::footer(ui, tl!("Cancel"), tl!("Add"), Some("check"), true, "") {
        Footer::Primary => action = Some(Action::Add),
        Footer::Cancel => action = Some(Action::Cancel),
        Footer::Nothing => {}
    }
    action
}
