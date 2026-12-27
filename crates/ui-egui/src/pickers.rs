//! Native file pickers that never block the frame.
//!
//! A blocking dialog on macOS runs a nested event loop inside winit's handler; an event that arrives while it spins re-enters the
//! handler and the app aborts. `rfd::AsyncFileDialog` returns at once instead: the panel is shown when the future is created (on the main
//! thread, here), a worker thread waits for the answer, and the app uses it on a later frame ([`XmlCraftApp::process_picks`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::XmlCraftApp;
use crate::documents::AfterClose;

/// What a chosen path is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // only the native panels ask
pub(crate) enum PickFor {
    Open,
    /// A schema or a DTD for the Assign Schema dialog.
    SchemaFile,
    /// An OASIS catalog for Preferences ▸ Schemas.
    Catalog,
    /// The file Map to a File… leads to.
    MapTarget,
    /// A new catalog for Map to a File….
    NewCatalog,
    /// The other document of a transformation, for the Query tool window.
    QueryFile,
    /// The context document of an XQuery document (the one shown when the panel was opened: the choice is its, whichever is shown
    /// when the panel answers), for the Query tool window.
    XQueryContext {
        doc: u64,
    },
    /// A template for the hybrid PDF of the E-Rechnung tool.
    InvoiceTemplate,
    /// The logo on the invoice PDF.
    InvoiceLogo,
    /// Where the E-Rechnung tool writes the hybrid PDF.
    InvoiceOut,
    /// Where the E-Rechnung tool saves the XML of a PDF document.
    InvoiceXml,
    /// The PDF an invoice is compared with.
    InvoiceCheckPdf,
    /// The folder whose invoices are checked, and the table saved of them.
    InvoiceFolder,
    InvoiceCsv,
    /// The PDF a new e-invoice is read from.
    InvoiceRead,
    /// The PDF whose pages the hybrid keeps.
    InvoiceOwn,
    /// Where the Schema tool writes the diagram (SVG) or the schema documentation.
    SchemaExport {
        what: crate::tools::schema::Export,
    },
    /// A file to compare the shown document with, for the Compare tool window.
    CompareFile,
    /// The folder of the Project panel.
    ProjectFolder,
    /// The folder a file of the project is moved into (`ProjectTool::moving`).
    ProjectMoveTarget,
    /// One of the two folders of the Compare tool window.
    CompareFolder {
        first: bool,
    },
    /// Save the document with this id under the chosen name; afterwards do `then`.
    SaveAs {
        id: u64,
        then: Option<AfterClose>,
    },
}

struct Done {
    what: PickFor,
    /// The chosen paths; empty when the picker was cancelled.
    paths: Vec<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Pickers {
    /// A picker is showing or its answer is waiting for a frame; a second request is refused until then.
    showing: Arc<AtomicBool>,
    done: Arc<Mutex<Vec<Done>>>,
}

impl std::fmt::Debug for Pickers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pickers").field("showing", &self.showing.load(Ordering::SeqCst)).finish_non_exhaustive()
    }
}

/// Clears the flag if the worker ends without queueing an answer (it panicked).
#[cfg(not(target_arch = "wasm32"))]
struct Claim {
    flag: Arc<AtomicBool>,
    ctx: egui::Context,
    handed_over: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Claim {
    /// The answer is queued: the frame that uses it clears the flag.
    fn hand_over(mut self) {
        self.handed_over = true;
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Claim {
    fn drop(&mut self) {
        if !self.handed_over {
            self.flag.store(false, Ordering::SeqCst);
            self.ctx.request_repaint();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl XmlCraftApp {
    /// Show the Open panel. Returns `false` when another panel is already showing.
    pub(crate) fn pick_open(&mut self, ctx: &egui::Context) -> bool {
        // No extension filter: opening by drag and drop or from the command line takes any file, and so should the panel (XML lives in
        // files with many other extensions, and a chooser that enforces a filter would hide them).
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Open"));
        self.ask(ctx, PickFor::Open, Ask::Open(dialog))
    }

    /// Show the panel that chooses the schema or the DTD to assign to a document.
    pub(crate) fn pick_schema_file(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new()
            .set_title(crate::i18n::tl!("Choose a schema or a DTD"))
            .add_filter(crate::i18n::tl!("Schemas and DTDs"), &["xsd", "dtd", "ent", "mod", "xml"]);
        self.ask(ctx, PickFor::SchemaFile, Ask::Open(dialog))
    }

    /// Show the panel that chooses the other document of a transformation (the source, or the stylesheet).
    pub(crate) fn pick_query_file(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose a file"));
        self.ask(ctx, PickFor::QueryFile, Ask::Open(dialog))
    }

    /// Show the panel that chooses an XML file as the context of the shown XQuery document.
    pub(crate) fn pick_xquery_context(&mut self, ctx: &egui::Context) -> bool {
        // (No filter: XML comes under many names, .xsl, .svg, .xhtml, .xsd, .dita among them.)
        let Some(doc) = self.session.active_document().filter(|d| d.language().is_xquery()) else { return false };
        let id = doc.id();
        let mut dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose the context document"));
        if let Some(dir) = doc.path().and_then(std::path::Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        self.ask(ctx, PickFor::XQueryContext { doc: id }, Ask::Open(dialog))
    }

    /// Show the panel that chooses a template for the hybrid PDF of an invoice.
    pub(crate) fn pick_invoice_template(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose an invoice template"));
        self.ask(ctx, PickFor::InvoiceTemplate, Ask::Open(dialog))
    }

    /// Choose the logo of the invoice PDF.
    pub(crate) fn pick_invoice_logo(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose a logo")).add_filter("PNG, JPEG", &["png", "jpg", "jpeg"]);
        self.ask(ctx, PickFor::InvoiceLogo, Ask::Open(dialog))
    }

    /// Choose the PDF whose pages the hybrid keeps.
    pub(crate) fn pick_invoice_own(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose your invoice PDF")).add_filter("PDF", &["pdf"]);
        self.ask(ctx, PickFor::InvoiceOwn, Ask::Open(dialog))
    }

    /// Choose the PDF a new e-invoice is read from.
    pub(crate) fn pick_invoice_read(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose an invoice PDF")).add_filter("PDF", &["pdf"]);
        self.ask(ctx, PickFor::InvoiceRead, Ask::Open(dialog))
    }

    /// Choose the folder whose invoices are checked.
    pub(crate) fn pick_invoice_folder(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose a folder of invoices"));
        self.ask(ctx, PickFor::InvoiceFolder, Ask::Folder(dialog))
    }

    /// Show the save panel for the table of a folder of invoices.
    pub(crate) fn pick_invoice_csv(&mut self, ctx: &egui::Context) -> bool {
        let dialog =
            rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Save the table")).add_filter("CSV", &["csv"]).set_file_name("invoices.csv");
        self.ask(ctx, PickFor::InvoiceCsv, Ask::Save(dialog))
    }

    /// Choose the PDF an invoice is compared with.
    pub(crate) fn pick_invoice_check_pdf(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose the PDF of this invoice")).add_filter("PDF", &["pdf"]);
        self.ask(ctx, PickFor::InvoiceCheckPdf, Ask::Open(dialog))
    }

    /// Show the save panel for the hybrid PDF, starting at `suggested`.
    pub(crate) fn pick_invoice_out(&mut self, ctx: &egui::Context, suggested: &std::path::Path) -> bool {
        let mut dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Save the PDF")).add_filter("PDF", &["pdf"]);
        if let Some(name) = suggested.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
        if let Some(dir) = suggested.parent().filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        self.ask(ctx, PickFor::InvoiceOut, Ask::Save(dialog))
    }

    /// Show the save panel for the XML of the document being shown (the invoice inside a PDF).
    pub(crate) fn pick_invoice_xml(&mut self, ctx: &egui::Context) -> bool {
        let doc = self.session.active_document();
        let name = doc.and_then(|d| d.pdf_embedded().map(|e| e.name.to_owned())).unwrap_or_else(|| "invoice.xml".to_owned());
        let mut dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Save the XML")).set_file_name(name);
        if let Some(dir) = doc.and_then(|d| d.path()).and_then(std::path::Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        self.ask(ctx, PickFor::InvoiceXml, Ask::Save(dialog))
    }

    /// Show the save panel for the schema diagram or documentation, starting at `name` in `directory`.
    pub(crate) fn pick_schema_out(
        &mut self,
        ctx: &egui::Context,
        what: crate::tools::schema::Export,
        name: &str,
        directory: Option<PathBuf>,
    ) -> bool {
        let (title, filter, extension) = match what {
            crate::tools::schema::Export::Svg => (crate::i18n::tl!("Export the diagram"), "SVG", "svg"),
            crate::tools::schema::Export::Documentation => (crate::i18n::tl!("Save the schema documentation"), "HTML", "html"),
        };
        let mut dialog = rfd::AsyncFileDialog::new().set_title(title).add_filter(filter, &[extension]).set_file_name(name);
        if let Some(dir) = directory.filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        self.ask(ctx, PickFor::SchemaExport { what }, Ask::Save(dialog))
    }

    /// Show the panel that chooses a file to compare with (Compare ▸ Choose file…).
    pub(crate) fn pick_compare_file(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose a file to compare with"));
        self.ask(ctx, PickFor::CompareFile, Ask::Open(dialog))
    }

    /// Show the panel that chooses the project folder.
    pub(crate) fn pick_project_folder(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Open Folder"));
        self.ask(ctx, PickFor::ProjectFolder, Ask::Folder(dialog))
    }

    /// Show the panel that chooses the folder to move a file of the project into.
    pub(crate) fn pick_move_target(&mut self, ctx: &egui::Context, inside: &std::path::Path) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Move to Folder")).set_directory(inside);
        self.ask(ctx, PickFor::ProjectMoveTarget, Ask::Folder(dialog))
    }

    /// Show the panel that chooses one of the two folders to compare.
    pub(crate) fn pick_compare_folder(&mut self, ctx: &egui::Context, first: bool) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(if first {
            crate::i18n::tl!("Choose the first folder")
        } else {
            crate::i18n::tl!("Choose the second folder")
        });
        self.ask(ctx, PickFor::CompareFolder { first }, Ask::Folder(dialog))
    }

    /// Show the panel that chooses a catalog for Preferences ▸ Schemas.
    pub(crate) fn pick_catalog(&mut self, ctx: &egui::Context) -> bool {
        // No extension filter: a catalog is often called just `catalog`.
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose a catalog"));
        self.ask(ctx, PickFor::Catalog, Ask::Open(dialog))
    }

    /// Show the panel that chooses the file a namespace or an identifier is to lead to.
    pub(crate) fn pick_map_target(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Choose the file it leads to"));
        self.ask(ctx, PickFor::MapTarget, Ask::Open(dialog))
    }

    /// Show the save panel for a new catalog.
    pub(crate) fn pick_new_catalog(&mut self, ctx: &egui::Context) -> bool {
        let dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("New catalog")).set_file_name("catalog.xml");
        self.ask(ctx, PickFor::NewCatalog, Ask::Save(dialog))
    }

    /// Show the Save As panel for the document with this id.
    pub(crate) fn pick_save_as(&mut self, ctx: &egui::Context, id: u64, then: Option<AfterClose>) -> bool {
        let name = self.session.position_of(id).and_then(|i| self.session.document(i)).map(|d| d.name().to_owned()).unwrap_or_default();
        let mut dialog = rfd::AsyncFileDialog::new().set_title(crate::i18n::tl!("Save As")).set_file_name(if name.contains('.') {
            name
        } else {
            format!("{name}.xml")
        });
        if let Some(dir) =
            self.session.position_of(id).and_then(|i| self.session.document(i)).and_then(|d| d.path()).and_then(std::path::Path::parent)
        {
            dialog = dialog.set_directory(dir);
        }
        self.ask(ctx, PickFor::SaveAs { id, then }, Ask::Save(dialog))
    }

    fn ask(&mut self, ctx: &egui::Context, what: PickFor, ask: Ask) -> bool {
        if self.pickers.showing.swap(true, Ordering::SeqCst) {
            return false;
        }
        // Tests and automation answer instead of a native panel; the answer still arrives on a later frame, like a real one.
        if let Some(paths) = self.pick_override.take() {
            self.pickers.done.lock().unwrap_or_else(PoisonError::into_inner).push(Done { what, paths });
            ctx.request_repaint();
            return true;
        }
        // On macOS creating the future shows the panel, so it must happen here, on the main thread.
        let one = |h: Option<rfd::FileHandle>| h.map(|h| h.path().to_path_buf()).into_iter().collect::<Vec<_>>();
        let started = match ask {
            Ask::Open(dialog) => {
                let pick = dialog.pick_files();
                self.spawn_waiter(ctx, what, async move { pick.await.unwrap_or_default().into_iter().map(|h| h.path().to_path_buf()).collect() })
            }
            Ask::Folder(dialog) => {
                let pick = dialog.pick_folder();
                self.spawn_waiter(ctx, what, async move { one(pick.await) })
            }
            Ask::Save(dialog) => {
                let pick = dialog.save_file();
                self.spawn_waiter(ctx, what, async move { one(pick.await) })
            }
        };
        if !started {
            self.pickers.showing.store(false, Ordering::SeqCst);
            self.status = crate::i18n::tl!("Couldn't show the file picker. Please try again.").to_owned();
        }
        started
    }

    fn spawn_waiter(&self, ctx: &egui::Context, what: PickFor, pick: impl std::future::Future<Output = Vec<PathBuf>> + Send + 'static) -> bool {
        let claim = Claim { flag: self.pickers.showing.clone(), ctx: ctx.clone(), handed_over: false };
        let done = self.pickers.done.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("file-picker".into())
            .spawn(move || {
                let paths = pollster::block_on(pick);
                done.lock().unwrap_or_else(PoisonError::into_inner).push(Done { what, paths });
                claim.hand_over();
                ctx.request_repaint();
            })
            .is_ok()
    }
}

#[cfg(target_arch = "wasm32")]
impl XmlCraftApp {
    /// The web build has no native file panels.
    pub(crate) fn pick_open(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_schema_file(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_query_file(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_compare_file(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_xquery_context(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_project_folder(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_move_target(&mut self, _ctx: &egui::Context, _inside: &std::path::Path) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_compare_folder(&mut self, _ctx: &egui::Context, _first: bool) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_catalog(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_map_target(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_new_catalog(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_template(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_logo(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_own(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_read(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_folder(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Folders are not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_csv(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Saving files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_check_pdf(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Opening files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_out(&mut self, _ctx: &egui::Context, _suggested: &std::path::Path) -> bool {
        self.status = crate::i18n::tl!("Saving files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_invoice_xml(&mut self, _ctx: &egui::Context) -> bool {
        self.status = crate::i18n::tl!("Saving files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_schema_out(
        &mut self,
        _ctx: &egui::Context,
        _what: crate::tools::schema::Export,
        _name: &str,
        _directory: Option<PathBuf>,
    ) -> bool {
        self.status = crate::i18n::tl!("Saving files is not available in the browser yet").to_owned();
        false
    }

    pub(crate) fn pick_save_as(&mut self, _ctx: &egui::Context, _id: u64, _then: Option<AfterClose>) -> bool {
        self.status = crate::i18n::tl!("Saving files is not available in the browser yet").to_owned();
        false
    }
}

impl XmlCraftApp {
    /// Use the answers that arrived since the last frame. Called every frame.
    pub(crate) fn process_picks(&mut self, ctx: &egui::Context) {
        let done = std::mem::take(&mut *self.pickers.done.lock().unwrap_or_else(PoisonError::into_inner));
        for Done { what, paths } in done {
            self.pickers.showing.store(false, Ordering::SeqCst);
            match (what, paths.is_empty()) {
                (PickFor::Open, false) => self.open_paths(paths.iter().map(PathBuf::as_path)),
                (PickFor::SchemaFile, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_schema_file(path);
                    }
                }
                (PickFor::QueryFile, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_query_file(path);
                    }
                }
                (PickFor::XQueryContext { doc }, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_xquery_context(doc, path);
                    }
                }
                (PickFor::InvoiceTemplate, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_template(path);
                    }
                }
                (PickFor::InvoiceLogo, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_logo(path);
                    }
                }
                (PickFor::InvoiceOut, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_out(path);
                    }
                }
                (PickFor::InvoiceFolder, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_folder(path);
                    }
                }
                (PickFor::InvoiceOwn, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_own(path);
                    }
                }
                (PickFor::InvoiceRead, false) => {
                    if let Some(path) = paths.first() {
                        self.invoice_from_pdf(path);
                    }
                }
                (PickFor::InvoiceCsv, false) => {
                    if let Some(path) = paths.first() {
                        self.save_invoice_csv(path);
                    }
                }
                (PickFor::InvoiceCheckPdf, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_invoice_check_pdf(path);
                    }
                }
                (PickFor::InvoiceXml, false) => {
                    if let Some(path) = paths.first() {
                        self.save_invoice_xml(path);
                    }
                }
                (PickFor::SchemaExport { what }, false) => {
                    if let Some(path) = paths.into_iter().next() {
                        self.write_schema_export(ctx, what, path);
                    }
                }
                (PickFor::CompareFile, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_compare_file(path);
                    }
                }
                (PickFor::ProjectFolder, false) => {
                    if let Some(path) = paths.first() {
                        self.open_project_folder(path);
                    }
                }
                (PickFor::ProjectMoveTarget, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_move_target(path);
                    }
                }
                (PickFor::CompareFolder { first }, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_compare_folder(first, path);
                    }
                }
                (PickFor::MapTarget, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_map_target(path);
                    }
                }
                (PickFor::NewCatalog, false) => {
                    if let Some(path) = paths.first() {
                        self.picked_new_catalog(path);
                    }
                }
                (PickFor::Catalog, false) => {
                    if let Some(path) = paths.first() {
                        match path.to_str() {
                            Some(text) => self.add_user_catalog(text),
                            None => {
                                self.status =
                                    crate::i18n::tl!("That file's name is not text this app can keep, so it cannot be used as a catalog.").to_owned()
                            }
                        }
                    }
                }
                (PickFor::SaveAs { id, then }, false) => {
                    if let Some(path) = paths.into_iter().next() {
                        self.save_document_as(ctx, id, path, then);
                    }
                }
                // Cancelled: a quit that was waiting for this answer is off.
                (PickFor::SaveAs { .. }, true) => self.quitting = false,
                (
                    PickFor::Open
                    | PickFor::SchemaFile
                    | PickFor::QueryFile
                    | PickFor::XQueryContext { .. }
                    | PickFor::Catalog
                    | PickFor::MapTarget
                    | PickFor::NewCatalog
                    | PickFor::InvoiceTemplate
                    | PickFor::InvoiceLogo
                    | PickFor::InvoiceOut
                    | PickFor::InvoiceXml
                    | PickFor::InvoiceCheckPdf
                    | PickFor::InvoiceFolder
                    | PickFor::InvoiceCsv
                    | PickFor::InvoiceRead
                    | PickFor::InvoiceOwn
                    | PickFor::SchemaExport { .. }
                    | PickFor::CompareFile
                    | PickFor::ProjectFolder
                    | PickFor::ProjectMoveTarget
                    | PickFor::CompareFolder { .. },
                    true,
                ) => {}
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum Ask {
    Open(rfd::AsyncFileDialog),
    Save(rfd::AsyncFileDialog),
    Folder(rfd::AsyncFileDialog),
}
