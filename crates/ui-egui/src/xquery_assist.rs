//! Completion and hover in an XQuery document: [`xmlcraft_engine::xquery_assist`] with the modules the query imports and the names of
//! the document it runs on (its Context in the Query tool). Both are kept between keystrokes: the modules are read again only when
//! the query's imports, its location or another open document change (through a resolver that never downloads: typing must not
//! wait for the web), the names when the context document (or file) changes, and a hover while the pointer rests on one place.

use std::sync::Arc;

use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_engine::xquery::ResolverModules;
use xmlcraft_engine::xquery_assist::{Imported, MAX_TEXT, PathIndex, XQueryItem, complete, hover, imports_key, read_imports};

use crate::XmlCraftApp;
use crate::completion::{Completion, Item};
use crate::tools::xquery_tab::{ContextChoice, FileStamp, file_stamp};

/// Larger query documents are not completed while typing.
const MAX_QUERY: usize = 2 * 1024 * 1024;

/// What is kept between keystrokes.
#[derive(Default)]
pub(crate) struct Cache {
    /// What the modules were read for, and the modules.
    modules: Option<(ModulesOf, Arc<Vec<Imported>>)>,
    /// Which context document (an open one and its version, or a file and its stamp) and its element tree (none for a document
    /// too large to read: it is not read again while it is the same).
    names: Option<(NamesOf, Option<Arc<PathIndex>>)>,
    /// The last hover: the document, its version, the offset, and what was said.
    hover: Option<(u64, u64, usize, Option<String>)>,
}

/// What the modules of a query depend on: the query document, where it is (its imports are relative to that), the text of its
/// imports, and the versions of the other open documents (a module may be one of them, as it is being edited).
#[derive(Clone, PartialEq, Eq)]
struct ModulesOf {
    doc: u64,
    location: String,
    imports: String,
    open: Vec<(u64, u64)>,
}

#[derive(Clone, PartialEq, Eq)]
enum NamesOf {
    Open(u64, u64),
    File(FileStamp),
}

/// One row of the popup for an item: its kind at the right, its signature and what it does under the list.
pub(crate) fn popup_item(i: XQueryItem) -> Item {
    let info = match (i.detail.is_empty(), i.info.is_empty()) {
        (true, true) => String::new(),
        (false, true) => i.detail,
        (true, false) => i.info,
        (false, false) => format!("{}\n{}", i.detail, i.info),
    };
    Item { also: None, label: i.label, detail: i.kind.as_str().to_owned(), text: i.insert, caret: i.cursor, info }
}

impl XmlCraftApp {
    /// The modules the shown XQuery document imports (read again only when its imports changed).
    fn xquery_modules(&mut self) -> Arc<Vec<Imported>> {
        let Some(doc) = self.session.active_document().filter(|d| d.language().is_xquery()) else { return Arc::default() };
        let text = doc.editor().text();
        let id = doc.id();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let open = self.session.documents().iter().filter(|d| d.id() != id).map(|d| (d.id(), d.editor().version())).collect();
        let key = ModulesOf { doc: id, location, imports: imports_key(&text), open };
        if let Some((cached, modules)) = &self.xquery_assist.modules
            && *cached == key
        {
            return modules.clone();
        }
        let modules = if key.imports.is_empty() {
            Arc::default()
        } else {
            let resolver = self.network.local_resolver(Arc::new(OpenDocuments::new(self.open_documents())));
            Arc::new(read_imports(&text, &key.location, &ResolverModules::new(resolver)))
        };
        self.xquery_assist.modules = Some((key, modules.clone()));
        modules
    }

    /// The document the shown XQuery document runs on (its Context), as completion reads it, when one is chosen.
    fn xquery_context_index(&mut self) -> Option<Arc<PathIndex>> {
        let doc = self.session.active_document().filter(|d| d.language().is_xquery())?;
        let of = match self.query.xquery.context_of(doc.id()) {
            ContextChoice::None => return None,
            ContextChoice::Open(id) => {
                let context = self.session.position_of(id).and_then(|i| self.session.document(i))?;
                NamesOf::Open(id, context.editor().version())
            }
            ContextChoice::File(path) => NamesOf::File(file_stamp(&path)),
        };
        if let Some((cached, names)) = &self.xquery_assist.names
            && *cached == of
        {
            return names.clone();
        }
        let text = match &of {
            NamesOf::Open(id, _) => self.session.position_of(*id).and_then(|i| self.session.document(i)).map(|d| d.editor().text())?,
            // (A file too large is not read whole to learn so: its size says.)
            NamesOf::File((path, _)) if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_TEXT as u64) => String::new(),
            NamesOf::File((path, _)) => crate::tools::query::read_decoded(path).map(|(_, t)| t).unwrap_or_default(),
        };
        let names = (!text.is_empty() && text.len() <= MAX_TEXT).then(|| Arc::new(PathIndex::new(&text)));
        self.xquery_assist.names = Some((of, names.clone()));
        names
    }

    /// After typing in an XQuery document: open the popup with what may be written at the caret. Returns true when the document is
    /// an XQuery document (no other kind of completion applies to it).
    pub(crate) fn update_xquery_completion(&mut self) -> bool {
        let Some(doc) = self.session.active_document() else { return false };
        if !doc.language().is_xquery() {
            return false;
        }
        let editor = doc.editor();
        let caret = editor.primary();
        if editor.carets().len() != 1 || !caret.is_empty() || editor.buffer().len() > MAX_QUERY {
            self.completion = None;
            return true;
        }
        let (id, version, head) = (doc.id(), editor.version(), caret.head());
        let text = editor.text();
        let modules = self.xquery_modules();
        let names = self.xquery_context_index().map(|i| i.names_at(&text, head));
        let Some(found) = complete(&text, head, self.completion_explicit, &modules, names.as_ref()) else {
            self.completion = None;
            return true;
        };
        let items: Vec<Item> = found.items.into_iter().map(popup_item).collect();
        self.completion = Some(Completion {
            doc: id,
            version,
            start: found.replace.start,
            caret: head,
            end: found.replace.end.max(head),
            items,
            selected: 0,
            fixes: Vec::new(),
        });
        true
    }

    /// What is said of the function or variable under the pointer in an XQuery document: its signature or declaration, and what it
    /// does or where it is declared.
    pub(crate) fn xquery_hover(&mut self, offset: usize) -> Option<String> {
        let doc = self.session.active_document().filter(|d| d.language().is_xquery())?;
        if doc.editor().buffer().len() > MAX_QUERY {
            return None;
        }
        // (Asked every frame the pointer rests: worked out once for each place and version.)
        let (id, version) = (doc.id(), doc.editor().version());
        if let Some((d, v, o, said)) = &self.xquery_assist.hover
            && (*d, *v, *o) == (id, version, offset)
        {
            return said.clone();
        }
        let text = doc.editor().text();
        let modules = self.xquery_modules();
        let said = hover(&text, offset, &modules).map(|h| if h.text.is_empty() { h.title } else { format!("{}\n{}", h.title, h.text) });
        self.xquery_assist.hover = Some((id, version, offset, said.clone()));
        said
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn functions(app: &mut XmlCraftApp) -> String {
        app.xquery_modules().iter().map(|m| m.text.clone()).collect()
    }

    #[test]
    fn a_module_being_edited_is_read_again_and_a_hover_is_kept_for_its_place() {
        let mut app = XmlCraftApp::with_prefs(crate::Prefs::default());
        let lib = app.session.open(Some("/q/m.xqm".into()), b"module namespace m = 'urn:m'; declare function m:f() { 1 };", None).expect("opens");
        let main = app.session.open(Some("/q/main.xq".into()), b"import module namespace m = 'urn:m' at 'm.xqm'; m:f()", None).expect("opens");
        app.session.set_active(Some(main));
        assert!(functions(&mut app).contains("m:f"));
        // The module is edited (the query is not): what it declares now is read.
        app.session.set_active(Some(lib));
        let editor = app.session.active_document_mut().expect("the module").editor_mut();
        editor.set_selection(editor.text().len(), editor.text().len());
        assert!(editor.type_text(" declare function m:g() { 2 };"));
        app.session.set_active(Some(main));
        assert!(functions(&mut app).contains("m:g"), "the edit of the open module is seen");
        // A hover is worked out once for a place of a version.
        let at = app.session.active_document().expect("main").editor().text().rfind("m:f").expect("there") + 1;
        let said = app.xquery_hover(at);
        assert!(said.as_deref().is_some_and(|s| s.contains("m:f")), "{said:?}");
        assert!(app.xquery_assist.hover.as_ref().is_some_and(|h| h.2 == at && h.3 == said));
        assert_eq!(app.xquery_hover(at), said);
    }

    #[test]
    fn a_context_file_is_read_again_when_it_changes() {
        let dir = tempfile::tempdir().expect("dir");
        let data = dir.path().join("d.xml");
        std::fs::write(&data, "<first/>").expect("writes");
        let mut app = XmlCraftApp::with_prefs(crate::Prefs::default());
        let main = app.session.open(Some(dir.path().join("q.xq")), b"//x", None).expect("opens");
        app.session.set_active(Some(main));
        let id = app.session.active_document().expect("main").id();
        app.query.xquery.set_context(id, ContextChoice::File(data.clone()));
        let names = app.xquery_context_index().expect("names").names_at("/", 1);
        assert_eq!(names.elements, ["first"]);
        std::fs::write(&data, "<second/>").expect("writes");
        // (A later stamp, whatever the clock's grain.)
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(&data).and_then(|f| f.set_modified(later)).expect("stamps");
        let names = app.xquery_context_index().expect("names").names_at("/", 1);
        assert_eq!(names.elements, ["second"]);
    }
}
