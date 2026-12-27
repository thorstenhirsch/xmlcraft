//! What each document's grammar was read from, and noticing that it changed: a DTD, a schema document or a catalog that was written
//! on disk (looked at when the window gets the focus back, and seen by the next validation), or a DTD or schema that is open in another
//! tab and was edited, opened or closed there. What was made from a file that changed is asked for again; nothing is read again while
//! the files stay as they are.

use xmlcraft_resolve::{Consulted, normalized};

use crate::XmlCraftApp;

/// Who read the files.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Source {
    Dtd,
    Xsd,
    RelaxNg,
    Json,
    Validation,
}

/// An open document as it was when something was asked for: its path, its id and the version of its text.
pub(crate) type OpenState = (String, u64, u64);

#[derive(Default)]
struct Slot {
    /// The open documents when the last request was made.
    asked: Vec<OpenState>,
    /// What the answer held read, and the open documents it was asked with.
    read: Vec<Consulted>,
    open: Vec<OpenState>,
}

/// What a document's grammar, helpers and validation were made from.
#[derive(Default)]
pub(crate) struct GrammarSources {
    slots: [Slot; 5],
}

fn state_of<'a>(open: &'a [OpenState], path: &str) -> Option<&'a OpenState> {
    open.iter().find(|(p, ..)| p == path)
}

impl GrammarSources {
    fn slot(&mut self, source: Source) -> &mut Slot {
        let [dtd, xsd, relaxng, json, validation] = &mut self.slots;
        match source {
            Source::Dtd => dtd,
            Source::Xsd => xsd,
            Source::RelaxNg => relaxng,
            Source::Json => json,
            Source::Validation => validation,
        }
    }

    /// A request was made while these other documents were open.
    pub(crate) fn asked(&mut self, source: Source, open: Vec<OpenState>) {
        self.slot(source).asked = open;
    }

    /// Its answer arrived, with what it read.
    pub(crate) fn answered(&mut self, source: Source, read: Vec<Consulted>) {
        let slot = self.slot(source);
        slot.open.clone_from(&slot.asked);
        slot.read = read;
    }

    /// Nothing from `source` is held any more.
    pub(crate) fn forget(&mut self, source: Source) {
        let slot = self.slot(source);
        slot.read.clear();
        slot.open.clear();
    }

    /// Nothing is held: what there was is being asked for again.
    pub(crate) fn clear(&mut self) {
        for source in [Source::Dtd, Source::Xsd, Source::RelaxNg, Source::Json, Source::Validation] {
            self.forget(source);
        }
    }

    /// Whether anything that was read could come from an open document.
    fn reads_documents(&self) -> bool {
        self.slots.iter().any(|s| s.read.iter().any(|c| c.open_documents))
    }

    /// Whether an open document at the place of something that was read was edited, opened or closed since. `now` are the other documents
    /// that are open.
    fn open_changed(&self, now: &[OpenState]) -> bool {
        self.slots.iter().any(|slot| slot.read.iter().any(|c| c.open_documents && state_of(&slot.open, &c.path) != state_of(now, &c.path)))
    }

    /// Whether `fresh` (read just now) saw a file in another state than the grammar or the schema held for the helpers was read in.
    fn helpers_differ(&self, fresh: &[Consulted]) -> bool {
        let [dtd, xsd, relaxng, json, _] = &self.slots;
        [dtd, xsd, relaxng, json]
            .iter()
            .flat_map(|s| &s.read)
            .any(|held| fresh.iter().any(|f| f.path == held.path && f.fingerprint != held.fingerprint))
    }

    /// Every file that was read, for the watch of the disk.
    fn read(&self) -> Vec<Consulted> {
        self.slots.iter().flat_map(|s| s.read.iter().cloned()).collect()
    }
}

impl XmlCraftApp {
    /// The documents that are open other than `except`, as they are now.
    pub(crate) fn open_states(&self, except: u64) -> Vec<OpenState> {
        self.session
            .documents()
            .iter()
            .filter(|d| d.id() != except)
            .filter_map(|d| d.path().map(|p| (normalized(&p.to_string_lossy()), d.id(), d.editor().version())))
            .collect()
    }

    /// A request for a grammar of document `id` is being made.
    pub(crate) fn note_grammar_request(&mut self, id: u64, source: Source) {
        let open = self.open_states(id);
        if let Some(view) = self.views.get_mut(&id) {
            view.sources.asked(source, open);
        }
    }

    /// What was made of the files of document `id` is out of date: its grammar, its schema and its validation are asked for again when
    /// it is shown.
    fn expire_grammar(&mut self, id: u64) {
        if let Some(view) = self.views.get_mut(&id) {
            view.helpers.forget_requests();
            view.data_schema.forget_request();
            view.sources.clear();
            view.expired = true;
        }
    }

    /// A validation of document `id` read these files just now: a grammar or schema held for Entry Helpers and completion that was read
    /// from another state of one of them is asked for again.
    pub(crate) fn validation_read(&mut self, id: u64, read: &[Consulted]) {
        let Some(view) = self.views.get_mut(&id) else { return };
        if view.sources.helpers_differ(read) {
            view.helpers.forget_requests();
            view.data_schema.forget_request();
            for source in [Source::Dtd, Source::Xsd, Source::RelaxNg, Source::Json] {
                view.sources.forget(source);
            }
        }
        view.sources.answered(Source::Validation, read.to_vec());
    }

    /// Look, on a thread, whether the files the grammars were read from are still as they were. Called when the window gets the focus back.
    pub(crate) fn check_grammar_files(&mut self) {
        let watched: Vec<(u64, Vec<Consulted>)> =
            self.views.iter().map(|(id, view)| (*id, view.sources.read())).filter(|(_, read)| !read.is_empty()).collect();
        if !watched.is_empty() {
            self.file_watch.submit(watched);
        }
    }

    /// Take what the watch of the disk found, and look whether the open documents the shown document's grammar was read from are as they
    /// were. Called every frame, before the requests for grammars.
    pub(crate) fn pump_grammar_sources(&mut self) {
        for id in self.file_watch.poll() {
            self.expire_grammar(id);
        }
        let Some(id) = self.session.active_document().map(xmlcraft_engine::Document::id) else { return };
        if self.views.get(&id).is_some_and(|v| v.sources.reads_documents()) {
            let now = self.open_states(id);
            if self.views.get(&id).is_some_and(|v| v.sources.open_changed(&now)) {
                self.expire_grammar(id);
            }
        }
        self.revalidate_expired();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consulted(path: &str, fingerprint: u64, open_documents: bool) -> Consulted {
        Consulted { path: path.to_owned(), fingerprint: Some(fingerprint), open_documents }
    }

    fn open(path: &str, id: u64, version: u64) -> OpenState {
        (path.to_owned(), id, version)
    }

    #[test]
    fn an_open_document_that_was_edited_opened_or_closed_is_a_change_and_no_other_is() {
        let mut sources = GrammarSources::default();
        sources.asked(Source::Xsd, vec![open("/s/a.xsd", 2, 0), open("/s/notes.txt", 3, 0)]);
        sources.answered(Source::Xsd, vec![consulted("/s/a.xsd", 1, true), consulted("/s/b.xsd", 1, true), consulted("/c.xml", 1, false)]);
        let as_asked = [open("/s/a.xsd", 2, 0), open("/s/notes.txt", 3, 9)];
        assert!(!sources.open_changed(&as_asked), "another document was edited");
        assert!(sources.open_changed(&[open("/s/a.xsd", 2, 1)]), "edited");
        assert!(sources.open_changed(&[]), "closed");
        assert!(sources.open_changed(&[open("/s/a.xsd", 4, 0)]), "closed and opened again");
        assert!(sources.open_changed(&[open("/s/a.xsd", 2, 0), open("/s/b.xsd", 5, 0)]), "opened");
        assert!(!sources.open_changed(&[open("/s/a.xsd", 2, 0), open("/c.xml", 6, 3)]), "a catalog is read from its file");
    }

    #[test]
    fn a_validation_that_read_a_file_in_another_state_says_the_helpers_are_out_of_date() {
        let mut sources = GrammarSources::default();
        sources.answered(Source::Dtd, vec![consulted("/a.dtd", 1, true)]);
        assert!(!sources.helpers_differ(&[consulted("/a.dtd", 1, true), consulted("/other", 7, true)]));
        assert!(sources.helpers_differ(&[consulted("/a.dtd", 2, true)]));
        sources.answered(Source::Validation, vec![consulted("/v.sch", 1, true)]);
        assert!(!sources.helpers_differ(&[consulted("/v.sch", 2, true)]), "the helpers did not read it");
    }
}
