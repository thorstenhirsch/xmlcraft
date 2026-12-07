//! Completion and hover in an XQuery document: [`xmlcraft_engine::xquery_assist`] with the modules the query imports and the names of
//! the document it runs on (its Context in the Query tool). Both are kept between keystrokes: the modules are read again only when
//! the query's imports change (through a resolver that never downloads: typing must not wait for the web), the names when the
//! context document changes.

use std::path::PathBuf;
use std::sync::Arc;

use xmlcraft_engine::validation::OpenDocuments;
use xmlcraft_engine::xquery::ResolverModules;
use xmlcraft_engine::xquery_assist::{DocumentNames, Imported, MAX_TEXT, complete, document_names, hover, imports_key, read_imports};

use crate::XmlCraftApp;
use crate::completion::{Completion, Item};
use crate::tools::xquery_tab::ContextChoice;

/// Larger query documents are not completed while typing.
const MAX_QUERY: usize = 2 * 1024 * 1024;

/// What is kept between keystrokes.
#[derive(Default)]
pub(crate) struct Cache {
    /// The document, the text of its imports, and the modules read for them.
    modules: Option<(u64, String, Arc<Vec<Imported>>)>,
    /// Which context document (an open one and its version, or a file) and its names.
    names: Option<(NamesOf, Arc<DocumentNames>)>,
}

#[derive(Clone, PartialEq, Eq)]
enum NamesOf {
    Open(u64, u64),
    File(PathBuf),
}

impl XmlCraftApp {
    /// The modules the shown XQuery document imports (read again only when its imports changed).
    fn xquery_modules(&mut self) -> Arc<Vec<Imported>> {
        let Some(doc) = self.session.active_document().filter(|d| d.language().is_xquery()) else { return Arc::default() };
        let text = doc.editor().text();
        let key = imports_key(&text);
        let id = doc.id();
        if let Some((cached_id, cached_key, modules)) = &self.xquery_assist.modules
            && *cached_id == id
            && *cached_key == key
        {
            return modules.clone();
        }
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let modules = if key.is_empty() {
            Arc::default()
        } else {
            let resolver = self.network.local_resolver(Arc::new(OpenDocuments::new(self.open_documents())));
            Arc::new(read_imports(&text, &location, &ResolverModules::new(resolver)))
        };
        self.xquery_assist.modules = Some((id, key, modules.clone()));
        modules
    }

    /// The names of the document the shown XQuery document runs on (its Context), when one is chosen.
    fn xquery_context_names(&mut self) -> Option<Arc<DocumentNames>> {
        let doc = self.session.active_document().filter(|d| d.language().is_xquery())?;
        let of = match self.query.xquery.context_of(doc.id()) {
            ContextChoice::None => return None,
            ContextChoice::Open(id) => {
                let context = self.session.position_of(id).and_then(|i| self.session.document(i))?;
                NamesOf::Open(id, context.editor().version())
            }
            ContextChoice::File(path) => NamesOf::File(path),
        };
        if let Some((cached, names)) = &self.xquery_assist.names
            && *cached == of
        {
            return Some(names.clone());
        }
        let text = match &of {
            NamesOf::Open(id, _) => self.session.position_of(*id).and_then(|i| self.session.document(i)).map(|d| d.editor().text())?,
            NamesOf::File(path) => crate::tools::query::read_decoded(path).ok()?.1,
        };
        if text.len() > MAX_TEXT {
            return None;
        }
        let names = Arc::new(document_names(&text));
        self.xquery_assist.names = Some((of, names.clone()));
        Some(names)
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
        let names = self.xquery_context_names();
        let Some(found) = complete(&text, head, self.completion_explicit, &modules, names.as_deref()) else {
            self.completion = None;
            return true;
        };
        let items: Vec<Item> = found
            .items
            .into_iter()
            .map(|i| {
                let info = match (i.detail.is_empty(), i.info.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => i.detail,
                    (true, false) => i.info,
                    (false, false) => format!("{}\n{}", i.detail, i.info),
                };
                Item { label: i.label, detail: i.kind.as_str().to_owned(), text: i.insert, caret: i.cursor, info }
            })
            .collect();
        self.completion =
            Some(Completion { doc: id, version, start: found.replace.start, caret: head, end: found.replace.end.max(head), items, selected: 0 });
        true
    }

    /// What is said of the function or variable under the pointer in an XQuery document: its signature or declaration, and what it
    /// does or where it is declared.
    pub(crate) fn xquery_hover(&mut self, offset: usize) -> Option<String> {
        let doc = self.session.active_document().filter(|d| d.language().is_xquery())?;
        if doc.editor().buffer().len() > MAX_QUERY {
            return None;
        }
        let text = doc.editor().text();
        let modules = self.xquery_modules();
        let h = hover(&text, offset, &modules)?;
        Some(if h.text.is_empty() { h.title } else { format!("{}\n{}", h.title, h.text) })
    }
}
