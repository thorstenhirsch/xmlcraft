#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! The engine: what every frontend (the egui app, the CLI, the MCP server, the control channel) drives. It owns the open
//! documents and the command registry, and knows nothing about egui.

pub mod about;
pub mod ai;
pub mod analysis;
pub mod assign;
pub mod bundled;
pub mod business;
pub mod catalog_edit;
pub mod commands;
pub mod compare;
pub mod declarations;
pub mod doc_kind;
mod document;
mod dtd_analysis;
pub mod dtd_assist;
pub mod dtd_refs;
pub mod editor_preferences;
pub mod einvoice;
pub mod einvoice_draft;
pub mod elements;
pub mod entity_ref;
pub mod file_watch;
pub mod folding;
pub mod generate;
pub mod grid;
pub mod hover;
mod html_analysis;
pub mod html_choices;
pub mod html_complete;
pub mod http_auth;
pub mod invoice_check;
pub mod invoice_folder;
mod json_analysis;
pub mod json_assist;
pub mod json_definition;
pub mod json_infer;
mod json_quickfix;
pub mod json_sample;
pub mod json_schemas;
pub mod json_validation;
pub mod language;
mod large_analysis;
mod large_json;
pub mod node_path;
pub mod preview;
pub mod quickfix;
pub mod recent;
pub mod relaxng;
pub mod rest;
pub mod rng_schemas;
mod rule_places;
pub mod schema;
pub mod schema_convert;
pub mod schema_fetch;
pub mod schema_info;
pub mod schema_link;
pub mod schema_view;
pub mod schemastore;
pub mod schematron;
pub mod selfcheck;
pub mod snippets;
pub mod soap;
pub mod stream_validation;
mod tag_context;
pub mod templates;
pub mod update;
pub mod validation;
pub mod validity_fix;
mod worker;
pub mod xbrl;
pub mod xinclude;
pub mod xml_complete;
pub mod xpath;
pub mod xquery;
mod xquery_analysis;
pub mod xquery_assist;
mod xquery_functions;
pub mod xsd_complete;
pub mod xsd_definition;
pub mod xsd_edit;
pub mod xsd_rename;
pub mod xsd_schemas;
pub mod xslt;
pub mod xslt_complete;
pub mod xslt_definition;
mod yaml_analysis;
mod yaml_assist;
mod yaml_quickfix;

pub use document::{Document, FileStamp, MAX_OPEN_BYTES, OpenError, PdfEmbedded, SaveAsPrep, SaveError};
pub use editor_preferences::EditorPreferences;
pub use recent::Recent;

/// The open documents, and which one is shown.
#[derive(Default)]
pub struct Session {
    documents: Vec<Document>,
    active: Option<usize>,
    next_id: u64,
    untitled: usize,
    recent: Recent,
    preferences: EditorPreferences,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("documents", &self.documents.iter().map(Document::name).collect::<Vec<_>>())
            .field("active", &self.active)
            .finish()
    }
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    /// What new documents are written with and what the editor does as you type.
    pub fn editor_preferences(&self) -> &EditorPreferences {
        &self.preferences
    }

    /// Use these from now on: what typing does and how wide a tab is shown change in every open document; line endings and
    /// indentation are taken by the documents opened or made from now on.
    pub fn set_editor_preferences(&mut self, preferences: EditorPreferences) {
        self.preferences = preferences.sanitized();
        for document in &mut self.documents {
            document.apply_preferences(&self.preferences);
        }
    }

    /// A new document that is not a file yet, made by the app (a template, a generated schema), shown and named `name`: `text` is
    /// written with the line ending chosen for new documents. Returns its index.
    pub fn new_generated(&mut self, name: &str, text: &str) -> usize {
        let index = self.new_document();
        if let Some(document) = self.documents.get_mut(index) {
            document.name_untitled(name);
            document.load_generated(text, self.preferences.new_line_ending);
        }
        index
    }

    /// The files opened or saved lately, newest first.
    pub fn recent(&self) -> &Recent {
        &self.recent
    }

    /// Replace the list (the one saved with the preferences, at start-up).
    pub fn set_recent(&mut self, recent: Recent) {
        self.recent = recent;
    }

    /// `path` was written (saved, or saved as): it is the newest of the recent files.
    pub fn remember_recent(&mut self, path: std::path::PathBuf) {
        self.recent.push(path);
    }

    /// Drop `path` from the recent files (it could not be opened).
    pub fn forget_recent(&mut self, path: &std::path::Path) {
        self.recent.remove(path);
    }

    pub fn clear_recent(&mut self) {
        self.recent.clear();
    }

    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    pub fn document(&self, index: usize) -> Option<&Document> {
        self.documents.get(index)
    }

    pub fn document_mut(&mut self, index: usize) -> Option<&mut Document> {
        self.documents.get_mut(index)
    }

    /// The document with this id.
    pub fn document_by_id(&self, id: u64) -> Option<&Document> {
        self.documents.iter().find(|d| d.id() == id)
    }

    /// The index of the document with this id.
    pub fn position_of(&self, id: u64) -> Option<usize> {
        self.documents.iter().position(|d| d.id() == id)
    }

    /// The index of the document being shown, if any.
    pub fn active(&self) -> Option<usize> {
        self.active.filter(|i| *i < self.documents.len())
    }

    pub fn active_document(&self) -> Option<&Document> {
        self.active().and_then(|i| self.documents.get(i))
    }

    pub fn active_document_mut(&mut self) -> Option<&mut Document> {
        let index = self.active()?;
        self.documents.get_mut(index)
    }

    /// Show the document at `index`, or the home view for `None`. An index past the end is ignored.
    pub fn set_active(&mut self, index: Option<usize>) {
        if index.is_none_or(|i| i < self.documents.len()) {
            self.active = index;
        }
    }

    pub fn has_document(&self) -> bool {
        self.active().is_some()
    }

    pub fn can_undo(&self) -> bool {
        self.active_document().is_some_and(|d| d.editor().can_undo())
    }

    pub fn can_redo(&self) -> bool {
        self.active_document().is_some_and(|d| d.editor().can_redo())
    }

    /// Whether any document has changes that are not saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.documents.iter().any(Document::is_dirty)
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// A new empty document, shown. Returns its index.
    pub fn new_document(&mut self) -> usize {
        self.untitled += 1;
        let id = self.next_id();
        let mut document = Document::untitled(id, self.untitled);
        document.adopt_preferences(&self.preferences);
        self.documents.push(document);
        let index = self.documents.len() - 1;
        self.active = Some(index);
        index
    }

    /// The document that is the file at `path`, whose stamp is `stamp`: the same path, or (where the platform says which file a stamp is
    /// about) the same file reached by another path, such as through a link or by another spelling.
    fn position_of_file(&self, path: &std::path::Path, stamp: Option<&FileStamp>) -> Option<usize> {
        let file_id = stamp.and_then(|s| s.file_id);
        self.documents
            .iter()
            .position(|d| d.path() == Some(path) || file_id.is_some_and(|id| d.path().is_some() && d.stamp().and_then(|s| s.file_id) == Some(id)))
    }

    /// Open a file from its bytes and show it; a file that is already open (under this path, or another one to the same file) is just
    /// shown. Returns its index.
    pub fn open(&mut self, path: Option<std::path::PathBuf>, bytes: &[u8], stamp: Option<FileStamp>) -> Result<usize, OpenError> {
        if let Some(path) = &path
            && let Some(index) = self.position_of_file(path, stamp.as_ref())
        {
            self.active = Some(index);
            self.recent.push(path.clone());
            return Ok(index);
        }
        let id = self.next_id();
        let remembered = path.clone();
        let mut document = Document::from_bytes(id, path, bytes, stamp)?;
        document.adopt_preferences(&self.preferences);
        self.documents.push(document);
        if let Some(path) = remembered {
            self.recent.push(path);
        }
        let index = self.documents.len() - 1;
        self.active = Some(index);
        Ok(index)
    }

    /// Move the document at `from` to the place `to` (the tabs are dragged): the others close up and make room, and what is shown stays
    /// the same document. False when either place is not a document or they are the same.
    pub fn move_document(&mut self, from: usize, to: usize) -> bool {
        let count = self.documents.len();
        if from >= count || to >= count || from == to {
            return false;
        }
        let moved = self.documents.remove(from);
        self.documents.insert(to, moved);
        self.active = self.active.map(|a| {
            if a == from {
                to
            } else if from < to && a > from && a <= to {
                a - 1
            } else if from > to && a >= to && a < from {
                a + 1
            } else {
                a
            }
        });
        true
    }

    /// Close the document at `index` (the caller has dealt with unsaved changes). The one to its left, or the home view, is shown next.
    pub fn close(&mut self, index: usize) -> Option<Document> {
        if index >= self.documents.len() {
            return None;
        }
        let closed = self.documents.remove(index);
        self.active = if self.documents.is_empty() {
            None
        } else {
            match self.active {
                Some(a) if a == index => Some(index.saturating_sub(1)), // the left neighbour, or the new first document
                Some(a) if a > index => Some(a - 1),
                other => other,
            }
        };
        Some(closed)
    }
}

/// Run `f`, turning a panic into an error message instead of unwinding into the caller. This is the last-resort guard AGENTS.md
/// requires around command execution: the user's documents stay as they were, and the app keeps running. It is a safety net, not a
/// substitute for returning errors.
pub fn guard<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|payload| panic_message(payload.as_ref()))
}

/// The text of a panic payload (`panic!("…")` carries a `&str` or a `String`).
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown error".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_session_has_no_document_and_nothing_to_undo() {
        let s = Session::new();
        assert!(!s.has_document() && s.active().is_none() && s.documents().is_empty());
        assert!(!s.can_undo() && !s.can_redo() && !s.has_unsaved_changes());
    }

    #[test]
    fn a_document_moved_in_the_tabs_keeps_the_one_that_is_shown_shown() {
        let mut s = Session::new();
        for name in ["a", "b", "c", "d"] {
            s.open(Some(format!("/x/{name}.xml").into()), b"<a/>", None).expect("opens");
        }
        let names = |s: &Session| s.documents().iter().map(|d| d.name().to_owned()).collect::<Vec<String>>();
        let want = |list: [&str; 4]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<String>>();
        // `d` is shown. Moving another document across it moves its place by one; moving it moves the place with it.
        assert_eq!(s.active(), Some(3));
        assert!(s.move_document(0, 3));
        assert_eq!((names(&s), s.active()), (want(["b.xml", "c.xml", "d.xml", "a.xml"]), Some(2)));
        assert!(s.move_document(2, 0));
        assert_eq!((names(&s), s.active()), (want(["d.xml", "b.xml", "c.xml", "a.xml"]), Some(0)));
        s.set_active(Some(1));
        assert!(s.move_document(3, 0));
        assert_eq!((names(&s), s.active()), (want(["a.xml", "d.xml", "b.xml", "c.xml"]), Some(2)), "b is still shown");
        assert!(s.move_document(1, 3));
        assert_eq!((names(&s), s.active()), (want(["a.xml", "b.xml", "c.xml", "d.xml"]), Some(1)), "and still");
        // Nothing moves for a place that is not there, or for the same place.
        let before = names(&s);
        assert!(!s.move_document(1, 1) && !s.move_document(4, 0) && !s.move_document(0, 4));
        assert_eq!(names(&s), before);
        let mut empty = Session::new();
        assert!(!empty.move_document(0, 0));
    }

    #[test]
    fn files_that_are_opened_or_saved_are_remembered_newest_first() {
        let mut s = Session::new();
        s.open(Some("/x/a.xml".into()), b"<a/>", None).expect("opens");
        s.open(Some("/x/b.xml".into()), b"<b/>", None).expect("opens");
        s.new_document(); // no file: nothing to remember
        assert_eq!(s.recent().paths(), [std::path::PathBuf::from("/x/b.xml"), "/x/a.xml".into()]);
        // Showing a file that is open again makes it the newest too.
        s.open(Some("/x/a.xml".into()), b"<changed/>", None).expect("shows");
        assert_eq!(s.recent().paths().first(), Some(&std::path::PathBuf::from("/x/a.xml")));
        // A file that cannot be opened is not remembered.
        let big = vec![b'a'; MAX_OPEN_BYTES + 1];
        assert!(s.open(Some("/x/big.xml".into()), &big, None).is_err());
        assert_eq!(s.recent().paths().len(), 2);
        s.remember_recent("/x/saved-as.xml".into());
        s.forget_recent(std::path::Path::new("/x/b.xml"));
        assert_eq!(s.recent().paths(), [std::path::PathBuf::from("/x/saved-as.xml"), "/x/a.xml".into()]);
        s.clear_recent();
        assert!(s.recent().is_empty());
        s.set_recent(Recent::from_paths(["/y/z.xml".into()]));
        assert_eq!(s.recent().paths().len(), 1);
    }

    #[test]
    fn opening_showing_and_closing_documents() {
        let mut s = Session::new();
        let a = s.open(Some("/x/a.xml".into()), b"<a/>", None).expect("opens");
        let b = s.new_document();
        assert_eq!((a, b, s.active()), (0, 1, Some(1)));
        assert_eq!(s.documents().iter().map(Document::name).collect::<Vec<_>>(), ["a.xml", "Untitled-1"]);
        // Opening a file that is open shows it instead of opening it twice.
        assert_eq!(s.open(Some("/x/a.xml".into()), b"<changed/>", None), Ok(0));
        assert_eq!((s.documents().len(), s.active()), (2, Some(0)));
        assert_eq!(s.document(0).map(|d| d.editor().text()), Some("<a/>".to_owned()), "the open document is kept as it is");
        s.set_active(Some(9));
        assert_eq!(s.active(), Some(0), "an index past the end is ignored");
        s.set_active(None);
        assert!(!s.has_document());
        // Closing: the neighbour to the left is shown, indexes after it shift.
        s.set_active(Some(1));
        let c = s.new_document();
        assert_eq!(c, 2);
        assert!(s.close(1).is_some());
        assert_eq!((s.active(), s.documents().len()), (Some(1), 2), "the active one moved down with the list");
        assert!(s.close(1).is_some());
        assert_eq!(s.active(), Some(0));
        assert!(s.close(0).is_some() && s.active().is_none() && s.close(0).is_none());
    }

    #[test]
    fn a_file_reached_by_another_path_is_the_same_document() {
        let stamp = |id: Option<(u64, u64)>| Some(FileStamp { len: 4, modified: None, changed: None, file_id: id, digest: None });
        let mut s = Session::new();
        let first = s.open(Some("/x/a.xml".into()), b"<a/>", stamp(Some((1, 77)))).expect("opens");
        // Another spelling (a link, a different folder name for the same one): the same file, the same document.
        assert_eq!(s.open(Some("/x/link/../a.xml".into()), b"<a/>", stamp(Some((1, 77)))), Ok(first));
        assert_eq!(s.documents().len(), 1);
        // A different file, or one the platform cannot identify, is a document of its own.
        assert_eq!(s.open(Some("/x/b.xml".into()), b"<b/>", stamp(Some((1, 78)))), Ok(1));
        assert_eq!(s.open(Some("/x/other/a.xml".into()), b"<c/>", stamp(None)), Ok(2));
        assert_eq!(s.documents().len(), 3);
        // An untitled document has no file, and never matches one.
        let untitled = s.new_document();
        assert_eq!(s.open(Some("/y/c.xml".into()), b"<c/>", stamp(Some((1, 77)))), Ok(first));
        assert_eq!(s.document(untitled).map(|d| d.path().is_none()), Some(true));
    }

    #[test]
    fn closing_the_first_tab_shows_the_next_one() {
        let mut s = Session::new();
        for _ in 0..3 {
            s.new_document();
        }
        s.set_active(Some(0));
        assert!(s.close(0).is_some());
        assert_eq!((s.active(), s.documents().len()), (Some(0), 2), "the old second tab is now the first and shown");
        s.set_active(Some(1));
        assert!(s.close(1).is_some());
        assert_eq!(s.active(), Some(0), "the left neighbour");
    }

    #[test]
    fn undo_and_unsaved_changes_follow_the_documents() {
        let mut s = Session::new();
        s.new_document();
        assert!(!s.can_undo() && !s.has_unsaved_changes());
        if let Some(d) = s.active_document_mut() {
            d.editor_mut().type_text("x");
        }
        assert!(s.can_undo() && !s.can_redo() && s.has_unsaved_changes());
        if let Some(d) = s.active_document_mut() {
            d.editor_mut().undo();
        }
        assert!(s.can_redo());
        assert_eq!(s.position_of(s.documents()[0].id()), Some(0));
        assert_eq!(s.position_of(999), None);
    }

    #[test]
    #[allow(clippy::panic)]
    fn guard_returns_the_value_when_nothing_goes_wrong() {
        assert_eq!(guard(|| 41 + 1), Ok(42));
    }

    #[test]
    #[allow(clippy::panic)]
    fn guard_turns_a_panic_into_an_error_message() {
        // Keep the panic's report out of the test output.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let text: Result<(), String> = guard(|| panic!("boom"));
        let formatted: Result<(), String> = guard(|| panic!("{} {}", "formatted", 7));
        let other: Result<(), String> = guard(|| std::panic::panic_any(5_u32));
        std::panic::set_hook(hook);
        assert_eq!(text, Err("boom".to_owned()));
        assert_eq!(formatted, Err("formatted 7".to_owned()));
        assert_eq!(other, Err("unknown error".to_owned()));
    }
}
