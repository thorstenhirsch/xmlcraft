//! Files: read, write atomically, and notice outside changes.

use xmlcraft_engine::FileStamp;

/// A file's bytes and what it looked like when they were read.
#[derive(Debug)]
pub struct Loaded {
    pub bytes: Vec<u8>,
    pub stamp: FileStamp,
}

/// How a file compares with the stamp taken when it was read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskChange {
    Unchanged,
    /// It holds the bytes it held, and only its attributes changed (macOS writes one when a file is opened from Finder): the stamp it has
    /// now, to remember instead of the old one.
    Touched(FileStamp),
    /// Its size, modification time, identity or bytes differ.
    Modified,
    /// It is gone (or cannot be looked at).
    Missing,
}

/// A write that was made: the new bytes are in place.
#[derive(Debug)]
pub struct Written {
    /// What the new file looks like.
    pub stamp: FileStamp,
    /// Set when the new bytes are in place but the folder could not be flushed after the rename, so the save may not survive a power
    /// cut: what the system said, for the person to be told. The file *was* written; this is not a failed save.
    pub not_flushed: Option<String>,
}

/// Why [`write_file_unless_changed`] wrote nothing.
#[derive(Debug)]
pub enum UnlessChanged {
    /// The file is not the one that was read any more (another program wrote it, replaced it or put a link in its place): it was left as
    /// it is.
    Changed,
    /// The write failed (the file is as it was).
    Io(std::io::Error),
}

impl std::fmt::Display for UnlessChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnlessChanged::Changed => f.write_str("the file changed on disk since it was read"),
            UnlessChanged::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for UnlessChanged {}

/// How long a staging file of an interrupted write stays before [`sweep_staging_files`] removes it: a day, far longer than any write into
/// the folders it is used on takes (craft-atomic removes a staging file a save is still flushing or renaming if it is swept too early).
pub const STAGING_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Remove the staging files (`.<name>.<pid>-<n>.craft_tmp`) that writes interrupted by a crash or a power cut left in `dir`, when they are
/// older than [`STAGING_AGE`]. Only for folders the app owns (the recovery folder, the download cache), never a person's folder: a
/// staging file there may belong to another program's save. Returns how many were removed; a folder that cannot be read is nothing to do.
#[cfg(not(target_arch = "wasm32"))]
pub fn sweep_staging_files(dir: &std::path::Path) -> usize {
    craft_atomic::sweep_temp_files(dir, STAGING_AGE).unwrap_or(0)
}

pub use imp::{changed_on_disk, read_file, stamp_of, write_file, write_file_if_unchanged_since, write_file_unless_changed};

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::fs;
    use std::io::{self, Read};
    use std::path::Path;

    use sha2::{Digest, Sha256};
    use xmlcraft_engine::{FileStamp, MAX_OPEN_BYTES};

    use super::{DiskChange, Loaded, Written};

    fn stamp_from(meta: &fs::Metadata) -> FileStamp {
        #[cfg(unix)]
        let (changed, file_id) = {
            use std::os::unix::fs::MetadataExt;
            (Some((meta.ctime(), meta.ctime_nsec())), Some((meta.dev(), meta.ino())))
        };
        #[cfg(not(unix))]
        let (changed, file_id) = (None, None);
        FileStamp { len: meta.len(), modified: meta.modified().ok(), changed, file_id, digest: None }
    }

    /// Whether two stamps show the same size, times and file. The digest is no part of what a look at the file tells.
    fn same_look(a: &FileStamp, b: &FileStamp) -> bool {
        FileStamp { digest: None, ..*a } == FileStamp { digest: None, ..*b }
    }

    fn digest_of(bytes: &[u8]) -> Option<[u8; 32]> {
        Some(Sha256::digest(bytes).into())
    }

    /// What a file looks like now (without reading it, so without a digest).
    pub fn stamp_of(path: &Path) -> io::Result<FileStamp> {
        Ok(stamp_from(&fs::metadata(path)?))
    }

    fn too_large(len: u64) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, format!("the file is {len} bytes, more than the {MAX_OPEN_BYTES} bytes XmlCraft opens"))
    }

    /// How many times a file that changes while it is read is read again.
    const READ_ATTEMPTS: usize = 3;

    /// Read a file. Only a regular file is read (not a pipe or a device, which could block or never end), one larger than
    /// [`MAX_OPEN_BYTES`] is refused (also when it grows while being read), and the stamp returned describes the very file that was read,
    /// from the open handle: if the file changed while it was read, it is read again rather than returning bytes and a stamp that do not
    /// belong together.
    pub fn read_file(path: &Path) -> io::Result<Loaded> {
        for _ in 0..READ_ATTEMPTS {
            // Looking before opening keeps a pipe from blocking the open; the handle is checked again below.
            if !fs::metadata(path)?.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
            }
            let mut file = fs::File::open(path)?;
            let meta = file.metadata()?;
            if !meta.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
            }
            let before = stamp_from(&meta);
            if before.len > MAX_OPEN_BYTES as u64 {
                return Err(too_large(before.len));
            }
            let mut bytes = Vec::with_capacity(usize::try_from(before.len).unwrap_or(0));
            // One byte more than allowed, so a file that outgrew its size is noticed without reading all of it.
            (&mut file).take(MAX_OPEN_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > MAX_OPEN_BYTES {
                return Err(too_large(bytes.len() as u64));
            }
            let after = stamp_from(&file.metadata()?);
            if before == after && after.len == bytes.len() as u64 {
                let stamp = FileStamp { digest: digest_of(&bytes), ..after };
                return Ok(Loaded { bytes, stamp });
            }
        }
        Err(io::Error::other("the file keeps changing while it is read"))
    }

    /// What became of a write that `craft_atomic` reported: done, done but the folder not flushed (the bytes are in place, so it is a
    /// save with a warning, never a failure), or not done.
    pub(super) fn written(path: &Path, bytes: &[u8], outcome: io::Result<()>) -> io::Result<Written> {
        let not_flushed = match outcome {
            Ok(()) => None,
            Err(e) if craft_atomic::written_but_not_flushed(&e) => Some(e.to_string()),
            Err(e) => return Err(e),
        };
        Ok(Written { stamp: FileStamp { digest: digest_of(bytes), ..stamp_of(path)? }, not_flushed })
    }

    /// Write a file atomically: the old bytes stay whole until the new ones are complete and on disk, and a failure leaves the old file as
    /// it was. A symbolic link is kept and the file it names is replaced (a dangling one's target is created; a loop is an error). The
    /// file's permissions and extended attributes are kept. Returns the stamp of the new file, and whether its folder could not be flushed.
    pub fn write_file(path: &Path, bytes: &[u8]) -> io::Result<Written> {
        written(path, bytes, craft_atomic::atomic_write(path, bytes))
    }

    /// Write a file atomically, as [`write_file`] does (a symbolic link is written through), unless it stopped being the file `expected`
    /// describes while the new bytes were written: it is looked at again by [`changed_on_disk`] after they are flushed and right before
    /// they are renamed into place. For the save of a document whose file was just found unchanged: writing takes a while (long for a
    /// large document or a slow disk), and what another program writes meanwhile must not be replaced unasked. As with
    /// [`write_file_unless_changed`], the last look and the rename are two steps. The checked write asks more of a folder than a plain
    /// one (resolving it, holding it open), which not every file system offers: when it fails for any reason but a change, and the file
    /// is still as expected, it is written as [`write_file`] does, so that a save that worked there still works.
    pub fn write_file_if_unchanged_since(path: &Path, bytes: &[u8], expected: &FileStamp) -> Result<Written, super::UnlessChanged> {
        write_since(path, bytes, expected, || Ok(()))
    }

    /// [`write_file_if_unchanged_since`], with `between` run before the new bytes are flushed and renamed into place (for the tests:
    /// another program writing the file while it is being saved, or a file system on which the checked write fails).
    pub(super) fn write_since(
        path: &Path,
        bytes: &[u8],
        expected: &FileStamp,
        between: impl FnOnce() -> io::Result<()>,
    ) -> Result<Written, super::UnlessChanged> {
        use super::UnlessChanged;
        let changed = std::cell::Cell::new(false);
        let outcome = craft_atomic::atomic_write_checked(
            path,
            |file| {
                between()?;
                io::Write::write_all(file, bytes)
            },
            |target| match changed_on_disk(target, expected) {
                DiskChange::Unchanged | DiskChange::Touched(_) => Ok(()),
                DiskChange::Modified | DiskChange::Missing => {
                    changed.set(true);
                    Err(io::Error::other("the file changed on disk while it was being saved"))
                }
            },
        );
        match outcome {
            Err(_) if changed.get() => Err(UnlessChanged::Changed),
            Err(e)
                if !craft_atomic::written_but_not_flushed(&e)
                    && matches!(changed_on_disk(path, expected), DiskChange::Unchanged | DiskChange::Touched(_)) =>
            {
                write_file(path, bytes).map_err(UnlessChanged::Io)
            }
            outcome => written(path, bytes, outcome).map_err(UnlessChanged::Io),
        }
    }

    /// How the file at `path` compares with `stamp`. The file is read only when nothing but the inode's change time differs.
    pub fn changed_on_disk(path: &Path, stamp: &FileStamp) -> DiskChange {
        let Ok(now) = stamp_of(path) else { return DiskChange::Missing };
        if same_look(&now, stamp) {
            return DiskChange::Unchanged;
        }
        // An attribute moves the change time, and so does a write that puts the modification time back: the bytes tell which it was.
        if stamp.digest.is_some()
            && same_look(&FileStamp { changed: stamp.changed, ..now }, stamp)
            && let Ok(read) = read_file(path)
            && read.stamp.digest == stamp.digest
        {
            return DiskChange::Touched(read.stamp);
        }
        DiskChange::Modified
    }

    /// Whether `path` is still the regular file (not a link) that `read` was read from: the same stamp (on Unix that includes which file it
    /// is, device and inode, and the inode's change time; elsewhere only the size and modification time, which a write can leave as they
    /// were) and, opened and read again, the very same bytes. The bytes are what makes this hold where the stamp cannot tell.
    fn still(path: &Path, read: &Loaded) -> bool {
        if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && same_look(&stamp_from(&m), &read.stamp)) {
            return false;
        }
        let Ok(mut file) = fs::File::open(path) else { return false };
        // The handle's own metadata: the file opened is the one looked at (and not a link that took its place in between).
        if !file.metadata().is_ok_and(|m| m.is_file() && same_look(&stamp_from(&m), &read.stamp)) {
            return false;
        }
        let mut now = Vec::with_capacity(read.bytes.len());
        // One byte more than was read, so a file that grew is noticed without reading all of it.
        if (&mut file).take(read.bytes.len() as u64 + 1).read_to_end(&mut now).is_err() {
            return false;
        }
        now == read.bytes
    }

    /// Write a file atomically, as [`write_file`] does (its permissions and attributes are kept), but only if it is still the regular file
    /// `read` was read from, with the same stamp and the same bytes: that is checked before anything is staged, and again by
    /// `craft_atomic::atomic_write_checked` on the file it is about to replace, after the new bytes are flushed and right before each
    /// attempt to rename them into place. A symbolic link is never written through: one at `path` is a change, and so is one put there
    /// while the bytes are written. On Linux, the BSDs and Apple systems the folder is opened once and the staging, the rename and the
    /// folder flush go through it, so a folder swapped for another (or for a link) meanwhile never receives the file. Returns the stamp of
    /// the new file, and whether its folder could not be flushed.
    ///
    /// Not promised: the last check and the rename are two steps (no file system offers a portable conditional replace), so a program
    /// that writes the file in the moment between them can still have its write replaced. The window is the time of one rename.
    pub fn write_file_unless_changed(path: &Path, bytes: &[u8], read: &Loaded) -> Result<Written, super::UnlessChanged> {
        write_checked(path, bytes, read, || {})
    }

    /// [`write_file_unless_changed`], with `between` run after the first look and before the new bytes are flushed and renamed into place
    /// (for the tests: another program writing the file at the worst moment).
    pub(super) fn write_checked(path: &Path, bytes: &[u8], read: &Loaded, between: impl FnOnce()) -> Result<Written, super::UnlessChanged> {
        use super::UnlessChanged;
        // Also refuses a link at `path` before anything is resolved: `atomic_write_checked` would follow it.
        if !still(path, read) {
            return Err(UnlessChanged::Changed);
        }
        let changed = std::cell::Cell::new(false);
        let outcome = craft_atomic::atomic_write_checked(
            path,
            |file| {
                between();
                io::Write::write_all(file, bytes)
            },
            // `target` is the file about to be replaced, in the folder that was opened: the very place the rename goes to. `path` is
            // looked at again too: a link put there before the write resolved it would lead `target` elsewhere.
            |target| {
                if still(target, read) && still(path, read) {
                    Ok(())
                } else {
                    changed.set(true);
                    Err(io::Error::other("the file changed on disk since it was read"))
                }
            },
        );
        match outcome {
            Err(_) if changed.get() => Err(UnlessChanged::Changed),
            outcome => written(path, bytes, outcome).map_err(UnlessChanged::Io),
        }
    }
}

/// On the web there are no files to open by path: every function says so.
#[cfg(target_arch = "wasm32")]
mod imp {
    use std::io;
    use std::path::Path;

    use xmlcraft_engine::FileStamp;

    use super::{DiskChange, Loaded, Written};

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn stamp_of(_path: &Path) -> io::Result<FileStamp> {
        unsupported()
    }

    pub fn read_file(_path: &Path) -> io::Result<Loaded> {
        unsupported()
    }

    pub fn write_file(_path: &Path, _bytes: &[u8]) -> io::Result<Written> {
        unsupported()
    }

    pub fn changed_on_disk(_path: &Path, _stamp: &FileStamp) -> DiskChange {
        DiskChange::Missing
    }

    pub fn write_file_if_unchanged_since(_path: &Path, _bytes: &[u8], _expected: &FileStamp) -> Result<Written, super::UnlessChanged> {
        Err(super::UnlessChanged::Io(io::Error::from(io::ErrorKind::Unsupported)))
    }

    pub fn write_file_unless_changed(_path: &Path, _bytes: &[u8], _read: &Loaded) -> Result<Written, super::UnlessChanged> {
        Err(super::UnlessChanged::Io(io::Error::from(io::ErrorKind::Unsupported)))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::fs;
    use std::io;

    use xmlcraft_engine::MAX_OPEN_BYTES;

    use super::*;

    #[test]
    fn a_file_round_trips_and_its_stamp_follows() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let stamp = write_file(&path, b"<a/>").expect("writes").stamp;
        assert_eq!(stamp.len, 4);
        let loaded = read_file(&path).expect("reads");
        assert_eq!((loaded.bytes.as_slice(), loaded.stamp), (&b"<a/>"[..], stamp));
        assert_eq!(changed_on_disk(&path, &stamp), DiskChange::Unchanged);
        // Overwriting replaces the whole file.
        let second = write_file(&path, b"<a>longer</a>").expect("writes").stamp;
        assert_eq!(read_file(&path).expect("reads").bytes, b"<a>longer</a>");
        assert_eq!(changed_on_disk(&path, &stamp), DiskChange::Modified);
        assert_eq!(changed_on_disk(&path, &second), DiskChange::Unchanged);
        fs::remove_file(&path).expect("removes");
        assert_eq!(changed_on_disk(&path, &second), DiskChange::Missing);
        assert!(read_file(&path).is_err());
    }

    #[test]
    fn no_staging_file_is_left_behind() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        write_file(&path, b"x").expect("writes");
        write_file(&path, b"y").expect("writes");
        let names: Vec<_> = fs::read_dir(dir.path()).expect("lists").map(|e| e.expect("entry").file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.xml")]);
    }

    #[test]
    fn writing_to_a_missing_folder_fails_cleanly() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(write_file(&dir.path().join("no/such/dir/a.xml"), b"x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_symbolic_link_keeps_the_link() {
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real.xml");
        let link = dir.path().join("link.xml");
        fs::write(&real, b"old").expect("writes");
        std::os::unix::fs::symlink(&real, &link).expect("links");
        write_file(&link, b"new").expect("writes");
        assert!(fs::symlink_metadata(&link).expect("stats").file_type().is_symlink(), "still a link");
        assert_eq!(fs::read(&real).expect("reads"), b"new", "the target was replaced");
    }

    #[test]
    fn only_regular_files_are_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = read_file(dir.path()).expect_err("a folder");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_refused_instead_of_blocking() {
        let dir = tempfile::tempdir().expect("temp dir");
        let fifo = dir.path().join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().expect("mkfifo runs");
        assert!(status.success());
        assert_eq!(read_file(&fifo).expect_err("a pipe").kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_of_the_same_size_that_restores_the_time_is_still_noticed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        fs::write(&path, b"aaaa").expect("writes");
        let loaded = read_file(&path).expect("reads");
        assert!(loaded.stamp.changed.is_some() && loaded.stamp.file_id.is_some());
        // The inode change time has a coarse clock on some systems: let it tick.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let file = fs::OpenOptions::new().write(true).open(&path).expect("opens");
        io::Write::write_all(&mut &file, b"bbbb").expect("writes");
        file.set_modified(loaded.stamp.modified.expect("has a time")).expect("puts the time back");
        drop(file);
        let now = stamp_of(&path).expect("stats");
        assert_eq!((now.len, now.modified), (loaded.stamp.len, loaded.stamp.modified), "size and modification time look the same");
        assert_eq!(changed_on_disk(&path, &loaded.stamp), DiskChange::Modified);
        assert_eq!(now.file_id, loaded.stamp.file_id, "it is the same file");
    }

    #[cfg(unix)]
    #[test]
    fn a_change_of_attributes_only_is_not_a_change_of_the_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let written = write_file(&path, b"<a/>").expect("writes").stamp;
        let loaded = read_file(&path).expect("reads");
        // The inode change time has a coarse clock on some systems: let it tick.
        std::thread::sleep(std::time::Duration::from_millis(30));
        // Setting the permissions it has moves the inode change time and nothing else, as writing an extended attribute does.
        fs::set_permissions(&path, fs::metadata(&path).expect("stats").permissions()).expect("sets");
        assert_ne!(stamp_of(&path).expect("stats").changed, loaded.stamp.changed, "the change time moved");
        for before in [written, loaded.stamp] {
            let DiskChange::Touched(now) = changed_on_disk(&path, &before) else { panic!("the bytes are the same") };
            assert_eq!(changed_on_disk(&path, &now), DiskChange::Unchanged);
        }
        // A stamp without a digest cannot tell, so it says what the look says.
        let blind = FileStamp { digest: None, ..loaded.stamp };
        assert_eq!(changed_on_disk(&path, &blind), DiskChange::Modified);
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_file_is_noticed_and_two_paths_to_one_file_share_an_identity() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let link = dir.path().join("link.xml");
        fs::write(&path, b"one").expect("writes");
        std::os::unix::fs::symlink(&path, &link).expect("links");
        let through_link = read_file(&link).expect("reads");
        let direct = read_file(&path).expect("reads");
        assert_eq!(through_link.stamp.file_id, direct.stamp.file_id);
        // Replacing the file by renaming another over it: different inode, same size.
        let other = dir.path().join("other.xml");
        fs::write(&other, b"two").expect("writes");
        fs::rename(&other, &path).expect("replaces");
        assert_eq!(changed_on_disk(&path, &direct.stamp), DiskChange::Modified);
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_dangling_link_creates_the_target_and_keeps_the_link() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = dir.path().join("target.xml");
        let link = dir.path().join("link.xml");
        let second = dir.path().join("second.xml");
        std::os::unix::fs::symlink("target.xml", &link).expect("links"); // relative, and the target does not exist
        std::os::unix::fs::symlink("link.xml", &second).expect("links"); // a chain
        write_file(&second, b"new").expect("writes");
        assert!(
            fs::symlink_metadata(&link).expect("stats").file_type().is_symlink()
                && fs::symlink_metadata(&second).expect("stats").file_type().is_symlink()
        );
        assert_eq!(fs::read(&target).expect("reads"), b"new");
        // A loop of links is an error, not a hang.
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::os::unix::fs::symlink(&b, &a).expect("links");
        std::os::unix::fs::symlink(&a, &b).expect("links");
        assert!(write_file(&a, b"x").is_err());
    }

    #[test]
    fn a_write_unless_changed_writes_the_file_that_was_read_and_nothing_else() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        fs::write(&path, b"old").expect("writes");
        let loaded = read_file(&path).expect("reads");
        let written = write_file_unless_changed(&path, b"new", &loaded).expect("unchanged, so written");
        assert_eq!((fs::read(&path).expect("reads"), written.stamp.len, written.not_flushed), (b"new".to_vec(), 3, None));
        // The stamp of the first read no longer describes the file.
        assert!(matches!(write_file_unless_changed(&path, b"again", &loaded), Err(UnlessChanged::Changed)));
        assert_eq!(fs::read(&path).expect("reads"), b"new");
        // Another program writes the file after it was looked at, just before the rename: the rename is not made, no staging file stays.
        let before = read_file(&path).expect("reads");
        let raced = imp::write_checked(&path, b"mine", &before, || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::write(&path, b"theirs, longer").expect("writes");
        });
        assert!(matches!(raced, Err(UnlessChanged::Changed)), "{raced:?}");
        assert_eq!(fs::read(&path).expect("reads"), b"theirs, longer");
        let names: Vec<_> = fs::read_dir(dir.path()).expect("lists").map(|e| e.expect("entry").file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.xml")]);
        // A file that is gone is a change too.
        let gone = read_file(&path).expect("reads");
        fs::remove_file(&path).expect("removes");
        assert!(matches!(write_file_unless_changed(&path, b"x", &gone), Err(UnlessChanged::Changed)));
        assert!(!path.exists(), "and it is not created");
        // Where the stamp cannot tell (on Windows a write can keep the size and the modification time), the bytes do: the same stamp
        // with other bytes than the file has is a change.
        fs::write(&path, b"abc").expect("writes");
        let same_stamp = Loaded { bytes: b"xyz".to_vec(), stamp: crate::files::stamp_of(&path).expect("stamp") };
        assert!(matches!(write_file_unless_changed(&path, b"new", &same_stamp), Err(UnlessChanged::Changed)));
        assert_eq!(fs::read(&path).expect("reads"), b"abc");
        // And a file that only grew past what was read.
        let shorter = Loaded { bytes: b"ab".to_vec(), stamp: crate::files::stamp_of(&path).expect("stamp") };
        assert!(matches!(write_file_unless_changed(&path, b"new", &shorter), Err(UnlessChanged::Changed)));
    }

    #[test]
    fn a_save_does_not_replace_what_another_program_wrote_while_it_was_saving() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let stamp = write_file(&path, b"old").expect("writes").stamp;
        // Nothing happens meanwhile: written.
        let stamp = write_file_if_unchanged_since(&path, b"new", &stamp).expect("unchanged, so written").stamp;
        assert_eq!(fs::read(&path).expect("reads"), b"new");
        // Another program writes the file while the new bytes are being written: it keeps what that program wrote, and no staging file stays.
        let raced = imp::write_since(&path, b"mine", &stamp, || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::write(&path, b"theirs, longer")
        });
        assert!(matches!(raced, Err(UnlessChanged::Changed)), "{raced:?}");
        assert_eq!(fs::read(&path).expect("reads"), b"theirs, longer");
        let names: Vec<_> = fs::read_dir(dir.path()).expect("lists").map(|e| e.expect("entry").file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.xml")]);
        // A file system the checked write fails on: the file, still as expected, is saved the plain way.
        let stamp = read_file(&path).expect("reads").stamp;
        let saved = imp::write_since(&path, b"plain", &stamp, || Err(std::io::Error::from(std::io::ErrorKind::Unsupported)));
        assert_eq!((saved.expect("written").stamp.len, fs::read(&path).expect("reads")), (5, b"plain".to_vec()));
        // A file removed meanwhile is a change too, and is not brought back.
        let stamp = read_file(&path).expect("reads").stamp;
        let raced = imp::write_since(&path, b"mine", &stamp, || fs::remove_file(&path));
        assert!(matches!(raced, Err(UnlessChanged::Changed)), "{raced:?}");
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_save_goes_through_a_link_and_is_not_stopped_by_a_change_of_attributes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real.xml");
        let link = dir.path().join("link.xml");
        write_file(&real, b"old").expect("writes");
        std::os::unix::fs::symlink(&real, &link).expect("links");
        let stamp = read_file(&link).expect("reads").stamp;
        imp::write_since(&link, b"new", &stamp, || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::set_permissions(&real, fs::Permissions::from_mode(0o640))
        })
        .expect("the bytes are the same, so written");
        assert_eq!(fs::read(&real).expect("reads"), b"new");
        assert!(fs::symlink_metadata(&link).expect("stats").is_symlink(), "the link stays");
    }

    #[cfg(unix)]
    #[test]
    fn a_write_unless_changed_keeps_the_permissions_and_never_writes_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.sh");
        fs::write(&path, b"old").expect("writes");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).expect("chmod");
        let loaded = read_file(&path).expect("reads");
        write_file_unless_changed(&path, b"new", &loaded).expect("writes");
        assert_eq!(fs::metadata(&path).expect("stats").permissions().mode() & 0o777, 0o750);
        // A link put in the file's place, to a file with the very same stamp (the file itself, moved away): not written.
        let moved = dir.path().join("moved.sh");
        let now = read_file(&path).expect("reads");
        fs::rename(&path, &moved).expect("moves");
        std::os::unix::fs::symlink(&moved, &path).expect("links");
        assert!(matches!(write_file_unless_changed(&path, b"through", &now), Err(UnlessChanged::Changed)));
        assert_eq!(fs::read(&moved).expect("reads"), b"new");
    }

    #[test]
    fn a_file_over_the_limit_is_refused_without_being_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("big.xml");
        let file = fs::File::create(&path).expect("creates");
        file.set_len(MAX_OPEN_BYTES as u64 + 1).expect("sparse file");
        let error = read_file(&path).expect_err("refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    /// A name near the longest a file system takes, in characters of four bytes (60 × 4 = 240 bytes, plus `.xml`): the staging file
    /// beside it must still have a name the system takes. craft-atomic before 3d597d24 kept 64 characters of the name in the staging name
    /// (262 bytes here), so on a file system that counts 255 bytes (ext4 and most Linux ones) such a file could not be saved at all ("File
    /// name too long"); APFS counts characters, so macOS did not show it. Since 3d597d24 at most 128 bytes are kept.
    #[test]
    fn a_file_with_a_long_name_in_four_byte_characters_is_saved() {
        let dir = tempfile::tempdir().expect("temp dir");
        let name = format!("{}.xml", "\u{1D4B3}".repeat(60));
        assert_eq!(name.len(), 244);
        let path = dir.path().join(&name);
        // The system takes the name itself (on every system XmlCraft runs on a name may have 255 bytes or 255 UTF-16 units).
        fs::write(&path, b"<a/>").expect("the system takes the name");
        let written = write_file(&path, b"<b/>").expect("saved");
        assert_eq!((fs::read(&path).expect("reads"), written.not_flushed), (b"<b/>".to_vec(), None));
        let loaded = read_file(&path).expect("reads");
        write_file_unless_changed(&path, b"<c/>", &loaded).expect("saved again");
        assert_eq!(fs::read(&path).expect("reads"), b"<c/>");
        let names: Vec<_> = fs::read_dir(dir.path()).expect("lists").map(|e| e.expect("entry").file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from(name)], "no staging file is left");
    }

    /// A file system whose folder flush fails: everything else is the real one.
    struct FolderFlushFails;

    impl craft_atomic::AtomicFs for FolderFlushFails {
        fn create_new(&self, path: &std::path::Path, permissions: craft_atomic::NewFilePermissions) -> io::Result<fs::File> {
            craft_atomic::RealFs.create_new(path, permissions)
        }
        fn sync(&self, file: &fs::File) -> io::Result<()> {
            craft_atomic::RealFs.sync(file)
        }
        fn rename(&self, from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
            craft_atomic::RealFs.rename(from, to)
        }
        fn hard_link(&self, from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
            craft_atomic::RealFs.hard_link(from, to)
        }
        fn remove(&self, path: &std::path::Path) -> io::Result<()> {
            craft_atomic::RealFs.remove(path)
        }
        fn sync_dir(&self, _dir: &std::path::Path) -> io::Result<()> {
            Err(io::Error::other("the disk went away"))
        }
        fn set_permissions(&self, file: &fs::File, perms: fs::Permissions) -> io::Result<()> {
            craft_atomic::RealFs.set_permissions(file, perms)
        }
        #[cfg(unix)]
        fn set_group(&self, file: &fs::File, gid: u32) -> io::Result<()> {
            craft_atomic::RealFs.set_group(file, gid)
        }
    }

    /// (The real file system of Windows has no folder flush to fail; this one fails it everywhere.)
    ///
    /// The bytes are in place and only the folder flush after the rename failed: that is a save (the document must not look unsaved, nor
    /// its file changed by someone else) with a warning that says what happened, not a failed save. Any other error is a failure.
    #[test]
    fn a_save_whose_folder_flush_failed_is_written_with_a_warning() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        fs::write(&path, b"old").expect("writes");
        let outcome = craft_atomic::atomic_write_custom(&FolderFlushFails, craft_atomic::RenameRetry::platform(), &path, b"new");
        assert!(outcome.as_ref().is_err_and(craft_atomic::written_but_not_flushed), "{outcome:?}");
        let written = imp::written(&path, b"new", outcome).expect("the file was written");
        assert_eq!(fs::read(&path).expect("reads"), b"new");
        assert_eq!(FileStamp { digest: None, ..written.stamp }, stamp_of(&path).expect("stamp"), "the stamp is the new file's");
        let warning = written.not_flushed.expect("and the person is told");
        assert!(warning.contains("was saved") && warning.contains("power") && warning.contains("the disk went away"), "{warning}");
        // A write that did not happen stays an error.
        let failed = imp::written(&path, b"no", Err(io::Error::other("no")));
        assert!(failed.is_err());
    }

    /// The checked write replaces nothing when the file is replaced by a link while the new bytes are written (the link is not followed,
    /// and the file it names is not written either).
    #[cfg(unix)]
    #[test]
    fn a_link_put_in_the_files_place_while_it_is_written_is_a_change() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.xml");
        let elsewhere = dir.path().join("elsewhere.xml");
        fs::write(&path, b"old").expect("writes");
        let loaded = read_file(&path).expect("reads");
        let raced = imp::write_checked(&path, b"mine", &loaded, || {
            fs::rename(&path, &elsewhere).expect("moves");
            std::os::unix::fs::symlink(&elsewhere, &path).expect("links");
        });
        assert!(matches!(raced, Err(UnlessChanged::Changed)), "{raced:?}");
        assert!(fs::symlink_metadata(&path).expect("stats").file_type().is_symlink(), "the link is left as it is");
        assert_eq!(fs::read(&elsewhere).expect("reads"), b"old");
        let mut names: Vec<_> = fs::read_dir(dir.path()).expect("lists").map(|e| e.expect("entry").file_name()).collect();
        names.sort();
        assert_eq!(names, vec![std::ffi::OsString::from("a.xml"), std::ffi::OsString::from("elsewhere.xml")], "no staging file is left");
    }
}
