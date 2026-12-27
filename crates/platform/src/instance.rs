//! One window takes the files that later launches are given, so that opening a second file makes a tab rather than another window.
//!
//! The first window holds a lock on `lock` in its folder. A later launch that finds it held leaves the file names in `requests/` and
//! ends once the window has taken them. Nothing listens anywhere: the window looks into the folder. A request is opened by exactly one
//! side, the one that removes its file: the window that takes it, or the launch that waited long enough and opens its own.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

const REQUESTS: &str = "requests";
const SUFFIX: &str = "open";
/// The largest request read, and the most files and waiting requests taken from the folder.
const MAX_REQUEST: u64 = 1 << 20;
const MAX_PATHS: usize = 1000;
const MAX_WAITING: usize = 64;
/// How often the window looks for requests, and a second window whether it is its turn.
const LOOK: Duration = Duration::from_millis(200);
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// A request this old was left by a launch that died: nobody waits for it, and it is not opened.
const STALE: Duration = Duration::from_secs(60);

/// How a launch goes on.
pub enum Launch {
    /// A running window has taken the files: this process is done.
    HandedOver,
    /// Open a window. With [`Instance::watch`] it takes the files of later launches.
    Open(Instance),
}

/// A window's place among the windows of this person.
pub struct Instance {
    dir: PathBuf,
    /// The locked file, while this is the window that takes files.
    lock: Option<File>,
}

/// Hand `files` to the window that takes them, waiting `wait` for it at the longest, or say that this process should open one. A
/// launch without files opens a window of its own.
pub fn launch(dir: &Path, files: &[PathBuf], wait: Duration) -> io::Result<Launch> {
    private_dir(&dir.join(REQUESTS))?;
    let lock = try_lock(dir)?;
    if lock.is_some() {
        clear_stale(dir);
    } else if !files.is_empty() && hand_over(dir, files, wait)? {
        return Ok(Launch::HandedOver);
    }
    Ok(Launch::Open(Instance { dir: dir.to_path_buf(), lock }))
}

impl Instance {
    /// Whether this window takes the files of later launches now.
    pub fn takes_files(&self) -> bool {
        self.lock.is_some()
    }

    /// Look for the files of later launches on a thread of its own, and call `wake` when some arrive. A second window does so from the
    /// time the first one closes.
    pub fn watch(self, wake: impl Fn() + Send + 'static) -> Watch {
        let (send, receive) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new().name("single-instance".to_owned()).spawn(move || look(self, &send, &stopped, &wake));
        if let Err(e) = &thread {
            log::warn!("files opened later get a window of their own: {e}");
        }
        Watch { requests: receive, stop, thread: thread.ok() }
    }
}

/// The requests of later launches, as they arrive.
pub struct Watch {
    requests: mpsc::Receiver<Request>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// What arrived since the last call.
    pub fn arrived(&self) -> Vec<Request> {
        self.requests.try_iter().collect()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // A panic on that thread has been logged by the panic hook already.
            let _ = thread.join();
        }
    }
}

/// The files one later launch was given.
pub struct Request {
    file: PathBuf,
    paths: Vec<PathBuf>,
}

impl Request {
    /// The files to open, unless the launch that asked has stopped waiting and opens them itself. Call it from the window that is
    /// about to open them: it is what tells that launch to end.
    pub fn take(self) -> Option<Vec<PathBuf>> {
        std::fs::remove_file(&self.file).ok()?;
        Some(self.paths)
    }
}

fn look(mut instance: Instance, send: &mpsc::Sender<Request>, stop: &AtomicBool, wake: &dyn Fn()) {
    let mut handed: HashSet<PathBuf> = HashSet::new();
    while !stop.load(Ordering::Acquire) {
        if instance.lock.is_none() {
            instance.lock = try_lock(&instance.dir).ok().flatten();
            if instance.lock.is_none() {
                std::thread::park_timeout(TRY_AGAIN);
                continue;
            }
            clear_stale(&instance.dir);
        }
        let waiting = waiting(&instance.dir);
        handed.retain(|file| waiting.contains(file));
        let mut woke = false;
        for file in waiting {
            if handed.len() >= MAX_WAITING || !handed.insert(file.clone()) {
                continue;
            }
            match read_request(&file) {
                Some(paths) => {
                    if send.send(Request { file, paths }).is_err() {
                        return;
                    }
                    woke = true;
                }
                None => {
                    let _ = std::fs::remove_file(&file);
                }
            }
        }
        if woke {
            wake();
        }
        std::thread::park_timeout(LOOK);
    }
}

/// The request files, the oldest first (their names begin with the time).
fn waiting(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir.join(REQUESTS)) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == SUFFIX)).collect();
    files.sort();
    files.truncate(MAX_WAITING);
    files
}

fn read_request(file: &Path) -> Option<Vec<PathBuf>> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_REQUEST {
        return None;
    }
    let paths = decode(&std::fs::read(file).ok()?);
    Some(paths.into_iter().filter(|p| p.is_absolute()).take(MAX_PATHS).collect())
}

/// Whether the window took `files`.
fn hand_over(dir: &Path, files: &[PathBuf], wait: Duration) -> io::Result<bool> {
    let files: Vec<PathBuf> = files.iter().take(MAX_PATHS).map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone())).collect();
    let data = encode(&files);
    if data.len() as u64 > MAX_REQUEST {
        return Ok(false);
    }
    let stamp = chrono::Utc::now().timestamp_micros();
    let name = format!("{stamp:020}-{}", std::process::id());
    let requests = dir.join(REQUESTS);
    let part = requests.join(format!("{name}.part"));
    let request = requests.join(format!("{name}.{SUFFIX}"));
    std::fs::write(&part, data)?;
    std::fs::rename(&part, &request)?;
    let started = Instant::now();
    while request.try_exists()? {
        if started.elapsed() >= wait {
            return match std::fs::remove_file(&request) {
                Ok(()) => Ok(false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(e) => Err(e),
            };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(true)
}

fn try_lock(dir: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Make `dir`, for this person only where the system says so.
fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn clear_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir.join(REQUESTS)) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten().take(MAX_PATHS) {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > STALE));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The names as the system writes them, each ended by a NUL, so that a name that is no text arrives as it was.
#[cfg(unix)]
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;
    paths.iter().flat_map(|p| p.as_os_str().as_bytes().iter().copied().chain([0])).collect()
}

#[cfg(unix)]
fn decode(data: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    data.split(|b| *b == 0).filter(|name| !name.is_empty()).map(|name| PathBuf::from(std::ffi::OsStr::from_bytes(name))).collect()
}

#[cfg(windows)]
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt as _;
    paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).flat_map(u16::to_le_bytes).collect()
}

#[cfg(windows)]
fn decode(data: &[u8]) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    // (A byte left over is half a unit of a request cut short, and is dropped.)
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
    units.split(|u| *u == 0).filter(|name| !name.is_empty()).map(|name| PathBuf::from(std::ffi::OsString::from_wide(name))).collect()
}

#[cfg(not(any(unix, windows)))]
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    paths.iter().flat_map(|p| p.to_string_lossy().into_owned().into_bytes().into_iter().chain([0])).collect()
}

#[cfg(not(any(unix, windows)))]
fn decode(data: &[u8]) -> Vec<PathBuf> {
    data.split(|b| *b == 0).filter(|name| !name.is_empty()).map(|name| PathBuf::from(String::from_utf8_lossy(name).into_owned())).collect()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    fn window(dir: &Path) -> Instance {
        match launch(dir, &[], LONG).expect("launch") {
            Launch::Open(instance) => instance,
            Launch::HandedOver => panic!("a launch without files opens a window"),
        }
    }

    fn next(watch: &Watch) -> Request {
        let started = Instant::now();
        loop {
            if let Some(request) = watch.arrived().into_iter().next() {
                return request;
            }
            assert!(started.elapsed() < LONG, "no request arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn later(dir: &Path, file: &str) -> (PathBuf, JoinHandle<bool>) {
        let file = dir.join(file);
        let (dir, given) = (dir.to_path_buf(), file.clone());
        let ended = std::thread::spawn(move || matches!(launch(&dir, &[given], LONG).expect("launch"), Launch::HandedOver));
        (file, ended)
    }

    #[test]
    fn a_later_launch_hands_its_files_to_the_open_window_and_ends() {
        let temp = tempfile::tempdir().expect("temp dir");
        let first = window(temp.path());
        assert!(first.takes_files());
        let watch = first.watch(|| {});
        for name in ["a b.xml", "é.json"] {
            let (file, ended) = later(temp.path(), name);
            let request = next(&watch);
            assert_eq!(request.take(), Some(vec![file]));
            assert!(ended.join().expect("thread"));
        }
    }

    #[test]
    fn a_window_that_does_not_answer_does_not_hold_a_launch_up() {
        let temp = tempfile::tempdir().expect("temp dir");
        let first = window(temp.path());
        let file = temp.path().join("a.xml");
        match launch(temp.path(), &[file], Duration::from_millis(100)).expect("launch") {
            Launch::Open(second) => assert!(!second.takes_files()),
            Launch::HandedOver => panic!("nobody took the file"),
        }
        assert!(waiting(temp.path()).is_empty(), "the request is taken back");
        drop(first);
    }

    #[test]
    fn a_request_the_launch_gave_up_on_is_not_opened() {
        let temp = tempfile::tempdir().expect("temp dir");
        let watch = window(temp.path()).watch(|| {});
        let file = temp.path().join("a.xml");
        match launch(temp.path(), &[file], Duration::from_millis(600)).expect("launch") {
            Launch::Open(_) => {}
            Launch::HandedOver => panic!("nobody took the file"),
        }
        assert_eq!(next(&watch).take(), None);
    }

    #[test]
    fn a_second_window_takes_over_when_the_first_is_closed() {
        let temp = tempfile::tempdir().expect("temp dir");
        let first = window(temp.path()).watch(|| {});
        let second = window(temp.path());
        assert!(!second.takes_files());
        let second = second.watch(|| {});
        drop(first);
        // The second takes over at its next try, up to `TRY_AGAIN` later; a launch before that would find the lock free and open
        // a window of its own. (A probe that finds it free lets it go at once.)
        let started = Instant::now();
        while try_lock(temp.path()).expect("lock").is_some() {
            assert!(started.elapsed() < LONG, "the second window did not take over");
            std::thread::sleep(Duration::from_millis(50));
        }
        let (file, ended) = later(temp.path(), "a.xml");
        assert_eq!(next(&second).take(), Some(vec![file]));
        assert!(ended.join().expect("thread"));
    }

    #[test]
    fn what_was_left_behind_or_is_no_request_is_not_opened() {
        let temp = tempfile::tempdir().expect("temp dir");
        let requests = temp.path().join(REQUESTS);
        std::fs::create_dir_all(&requests).expect("requests");
        let stale = requests.join("1.open");
        std::fs::write(&stale, encode(&[temp.path().join("old.xml")])).expect("stale");
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        File::options().write(true).open(&stale).and_then(|f| f.set_modified(hour_ago)).expect("age it");
        let first = window(temp.path());
        assert!(!stale.exists());

        let huge = requests.join("2.open");
        File::create(&huge).and_then(|f| f.set_len(MAX_REQUEST + 1)).expect("huge");
        let relative = requests.join("3.open");
        std::fs::write(&relative, encode(&[PathBuf::from("relative.xml")])).expect("relative");
        let watch = first.watch(|| {});
        assert_eq!(next(&watch).take(), Some(Vec::new()), "a name that is not absolute is left out");
        assert!(!huge.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_no_text_arrives_as_it_was() {
        use std::os::unix::ffi::OsStringExt as _;
        let odd = vec![PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/bad-\xff.xml".to_vec())), PathBuf::from("/tmp/b.xml")];
        assert_eq!(decode(&encode(&odd)), odd);
    }
}
