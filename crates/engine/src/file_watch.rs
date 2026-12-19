//! Whether the files that grammars were read from are still as they were: the DTD, the schema documents and the catalogs a document
//! is validated and completed with. Each worker that reads them says which it read ([`Consulted`]); this looks at them again (their
//! size and times, never their bytes) on a thread of its own, so that the window never waits for a disk.

use std::collections::HashMap;
use std::sync::Arc;

use xmlcraft_resolve::{Consulted, FileAccess};

use crate::worker::Worker;

/// What each document's grammar was read from, by the document's id.
type Watched = Vec<(u64, Vec<Consulted>)>;

/// The ids of the documents in `watched` for which a file is not as it was read. Each file is looked at once.
pub fn changed(watched: &[(u64, Vec<Consulted>)], files: &dyn FileAccess) -> Vec<u64> {
    let mut now: HashMap<&str, Option<u64>> = HashMap::new();
    watched
        .iter()
        .filter(|(_, read)| read.iter().any(|c| *now.entry(c.path.as_str()).or_insert_with(|| files.fingerprint(&c.path)) != c.fingerprint))
        .map(|(document, _)| *document)
        .collect()
}

/// Looks on a thread. `submit` returns at once; `poll` collects what has finished.
pub struct FileWatch {
    worker: Worker<Watched, Vec<u64>>,
}

impl FileWatch {
    /// A watch that looks at files with `files`.
    pub fn new(files: Arc<dyn FileAccess>) -> Self {
        Self { worker: Worker::new("file watch", move |watched: Watched| run(&watched, &*files)) }
    }

    /// A watch with no thread (what the web does, and handy for tests).
    pub fn inline(files: Arc<dyn FileAccess>) -> Self {
        Self { worker: Worker::inline(move |watched: Watched| run(&watched, &*files)) }
    }

    /// Called whenever a result is ready.
    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    /// Ask whether the files of these documents are still as they were. A question that has not started is replaced by a newer one.
    pub fn submit(&self, watched: Watched) {
        self.worker.submit(0, watched);
    }

    /// The documents found to have a file that changed, since the last call.
    pub fn poll(&self) -> Vec<u64> {
        self.worker.poll().into_iter().flat_map(|(_, documents)| documents).collect()
    }
}

fn run(watched: &[(u64, Vec<Consulted>)], files: &dyn FileAccess) -> Vec<u64> {
    crate::guard(|| changed(watched, files)).unwrap_or_else(|message| {
        log::error!("looking at the files of the grammars failed: {message}");
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Files that are a number each: the fingerprint; and how often each was looked at.
    #[derive(Default)]
    struct Numbers {
        files: Mutex<HashMap<String, u64>>,
        looked: Mutex<usize>,
    }

    impl FileAccess for Numbers {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            Err(format!("{path}: the watch reads nothing"))
        }

        fn fingerprint(&self, path: &str) -> Option<u64> {
            *self.looked.lock().expect("lock") += 1;
            self.files.lock().expect("lock").get(path).copied()
        }
    }

    fn consulted(path: &str, fingerprint: Option<u64>) -> Consulted {
        Consulted { path: path.to_owned(), fingerprint, open_documents: true }
    }

    #[test]
    fn a_file_that_was_written_appeared_or_went_is_a_change_and_each_is_looked_at_once() {
        let files = Arc::new(Numbers::default());
        files.files.lock().expect("lock").extend([("/a.xsd".to_owned(), 1), ("/b.xsd".to_owned(), 2)]);
        let watched = vec![
            (1, vec![consulted("/a.xsd", Some(1)), consulted("/b.xsd", Some(2))]),
            (2, vec![consulted("/a.xsd", Some(1))]),
            (3, vec![consulted("/gone.xsd", None)]),
        ];
        assert!(changed(&watched, &*files).is_empty(), "as they were");
        assert_eq!(*files.looked.lock().expect("lock"), 3, "one look for each file, not one for each document");
        files.files.lock().expect("lock").insert("/b.xsd".to_owned(), 3);
        assert_eq!(changed(&watched, &*files), [1], "written");
        files.files.lock().expect("lock").insert("/gone.xsd".to_owned(), 1);
        assert_eq!(changed(&watched, &*files), [1, 3], "appeared");
        files.files.lock().expect("lock").remove("/a.xsd");
        let watch = FileWatch::inline(files);
        watch.submit(watched);
        assert_eq!(watch.poll(), [1, 2, 3], "gone");
    }
}
