//! What a person does to the files of a project: make, rename, move and delete them. Everything stays inside the project folder,
//! nothing that is there is replaced, links are neither followed nor changed, and a deleted file goes to the Trash where one can take
//! it ([`Trash`]: macOS and the freedesktop desktops). On the web there are no folders.

use std::fmt;
use std::path::{Path, PathBuf};

/// What to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum New {
    File,
    Folder,
}

/// Why something was not done.
#[derive(Debug)]
pub enum OpError {
    /// The path is not inside the project folder (or is the folder itself).
    Outside,
    /// Not a name a file can have.
    Name,
    /// Something of that name is there.
    Exists(String),
    /// A folder cannot go into itself.
    IntoItself,
    /// Links are not followed, and not changed.
    Link,
    /// No Trash can take it (another volume, or no Trash on this system).
    NoTrash,
    Io(std::io::Error),
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpError::Outside => f.write_str("that is not inside the project folder"),
            OpError::Name => f.write_str("that is not a name a file can have"),
            OpError::Exists(name) => write!(f, "“{name}” is there already"),
            OpError::IntoItself => f.write_str("a folder cannot be moved into itself"),
            OpError::Link => f.write_str("links are not followed or changed"),
            OpError::NoTrash => f.write_str("there is no Trash that can take it"),
            OpError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for OpError {}

impl From<std::io::Error> for OpError {
    fn from(e: std::io::Error) -> Self {
        OpError::Io(e)
    }
}

/// Whether `name` can be the name of a new file or folder: one part of a path, not `.` or `..`.
pub fn check_name(name: &str) -> Result<(), OpError> {
    let refused = |c: char| c == '/' || c == '\\' || c == '\0' || (cfg!(windows) && "<>:\"|?*".contains(c));
    if name.is_empty() || name == "." || name == ".." || name.contains(refused) || (cfg!(windows) && name.ends_with([' ', '.'])) {
        return Err(OpError::Name);
    }
    Ok(())
}

/// Where deleted files go.
#[derive(Clone, Debug)]
pub struct Trash {
    dir: PathBuf,
    /// The freedesktop layout (`files/` and `info/`), rather than a plain folder.
    freedesktop: bool,
}

impl Trash {
    /// A folder deleted files are moved into as they are (macOS).
    pub fn plain(dir: PathBuf) -> Self {
        Self { dir, freedesktop: false }
    }

    /// A Trash as the freedesktop specification lays it out (Linux and the BSDs).
    pub fn freedesktop(dir: PathBuf) -> Self {
        Self { dir, freedesktop: true }
    }

    /// The person's own Trash, where this system has one that can be used from here.
    pub fn system() -> Option<Self> {
        if !cfg!(unix) {
            return None;
        }
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())?;
        if cfg!(target_os = "macos") {
            return Some(Self::plain(home.join(".Trash")));
        }
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|d| d.is_absolute());
        Some(Self::freedesktop(data.unwrap_or_else(|| home.join(".local/share")).join("Trash")))
    }

    /// Whether `path` can be moved here: it is on the same volume.
    pub fn reaches(&self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let volume = |p: &Path| p.ancestors().find_map(|a| std::fs::metadata(a).ok()).map(|m| m.dev());
            volume(path) == volume(&self.dir)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, &self.dir, self.freedesktop);
            true
        }
    }
}

/// An open file that is what is being renamed, moved or deleted, or lies under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Under {
    pub id: u64,
    /// The path from there to the file: empty for the thing itself.
    rest: PathBuf,
}

impl Under {
    /// Where the file is once that is at `to`.
    pub fn now_at(&self, to: &Path) -> PathBuf {
        // (Joining an empty path would add a separator.)
        if self.rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(&self.rest) }
    }
}

/// Of the open files (each with its document's id), those that are `path` or lie under it, however they are spelled. To be asked
/// before `path` is renamed, moved or deleted.
pub fn files_under<'a>(path: &Path, open: impl IntoIterator<Item = (u64, &'a Path)>) -> Vec<Under> {
    let Ok(path) = std::fs::canonicalize(path) else { return Vec::new() };
    open.into_iter()
        .filter_map(|(id, file)| {
            let rest = std::fs::canonicalize(file).ok()?.strip_prefix(&path).ok()?.to_path_buf();
            Some(Under { id, rest })
        })
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{create, delete, move_into, rename};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::{ErrorKind, Write as _};
    use std::path::{Path, PathBuf};

    use super::{New, OpError, Trash, check_name};

    /// The most names tried when the Trash has one of that name already.
    const TRIES: usize = 10_000;

    fn name_of(path: &Path) -> String {
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// `path` as it really is, when it is inside `root` (and is not `root`) and is not a link.
    fn inside(root: &Path, path: &Path) -> Result<PathBuf, OpError> {
        let root = std::fs::canonicalize(root)?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(OpError::Outside) };
        let parent = std::fs::canonicalize(parent)?;
        let real = parent.join(name);
        if !parent.starts_with(&root) || real == root {
            return Err(OpError::Outside);
        }
        if std::fs::symlink_metadata(&real)?.file_type().is_symlink() {
            return Err(OpError::Link);
        }
        Ok(real)
    }

    /// The real path of `folder`, which is `root` or a folder under it.
    fn folder_inside(root: &Path, folder: &Path) -> Result<PathBuf, OpError> {
        let root = std::fs::canonicalize(root)?;
        let real = std::fs::canonicalize(folder)?;
        if !real.starts_with(&root) || !real.is_dir() {
            return Err(OpError::Outside);
        }
        Ok(real)
    }

    /// Make an empty file or a folder called `name` in `folder`. Returns its path.
    pub fn create(root: &Path, folder: &Path, name: &str, what: New) -> Result<PathBuf, OpError> {
        check_name(name)?;
        let path = folder_inside(root, folder)?.join(name);
        let made = match what {
            New::File => std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map(drop),
            New::Folder => std::fs::create_dir(&path),
        };
        match made {
            Ok(()) => Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(OpError::Exists(name.to_owned())),
            Err(e) => Err(e.into()),
        }
    }

    /// Give the file or folder at `path` another name. Returns its new path.
    pub fn rename(root: &Path, path: &Path, name: &str) -> Result<PathBuf, OpError> {
        check_name(name)?;
        let from = inside(root, path)?;
        let to = from.with_file_name(name);
        move_to(&from, &to)?;
        Ok(to)
    }

    /// Move the file or folder at `path` into `folder`, under its own name or another. Returns its new path.
    pub fn move_into(root: &Path, path: &Path, folder: &Path, name: Option<&str>) -> Result<PathBuf, OpError> {
        if let Some(name) = name {
            check_name(name)?;
        }
        let from = inside(root, path)?;
        let folder = folder_inside(root, folder)?;
        if folder.starts_with(&from) {
            return Err(OpError::IntoItself);
        }
        let Some(own) = from.file_name() else { return Err(OpError::Outside) };
        let to = folder.join(name.map_or(own, |n| n.as_ref()));
        move_to(&from, &to)?;
        Ok(to)
    }

    /// Whether the two paths are one file.
    fn same_file(a: &Path, b: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let of = |p: &Path| std::fs::symlink_metadata(p).ok().map(|m| (m.dev(), m.ino()));
            of(a).is_some() && of(a) == of(b)
        }
        #[cfg(not(unix))]
        {
            // (Where names are told apart without regard to case, names that differ only in that are one file.)
            let _ = (a, b);
            true
        }
    }

    /// A change of the case of a name, on a file system that does not tell the two apart.
    fn only_case_differs(from: &Path, to: &Path) -> bool {
        let (a, b) = (name_of(from), name_of(to));
        from.parent() == to.parent() && a != b && a.to_lowercase() == b.to_lowercase() && same_file(from, to)
    }

    /// Rename `from` to `to`, never replacing what is there.
    fn move_to(from: &Path, to: &Path) -> Result<(), OpError> {
        if from == to {
            return Ok(());
        }
        match std::fs::symlink_metadata(to) {
            Ok(_) if only_case_differs(from, to) => return Ok(std::fs::rename(from, to)?),
            Ok(_) => return Err(OpError::Exists(name_of(to))),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if std::fs::symlink_metadata(from)?.is_file() {
            // A second name, then the first one gone: unlike a rename, this cannot replace a file that has appeared since.
            match std::fs::hard_link(from, to) {
                Ok(()) => {
                    if let Err(e) = std::fs::remove_file(from) {
                        let _ = std::fs::remove_file(to);
                        return Err(e.into());
                    }
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(OpError::Exists(name_of(to))),
                // (A file system without hard links, or another volume: the rename says which.)
                Err(_) => {}
            }
        }
        Ok(std::fs::rename(from, to)?)
    }

    /// Delete the file or folder at `path`: into `trash`, or for good without one. Nothing is deleted for good when a Trash is given:
    /// when it cannot take the file, [`OpError::NoTrash`] says so.
    pub fn delete(root: &Path, path: &Path, trash: Option<&Trash>) -> Result<(), OpError> {
        let real = inside(root, path)?;
        match trash {
            Some(trash) => take(trash, &real),
            None if std::fs::symlink_metadata(&real)?.is_dir() => Ok(std::fs::remove_dir_all(&real)?),
            None => Ok(std::fs::remove_file(&real)?),
        }
    }

    /// `name`, or for the second and later of a name: "name 2.ext".
    fn numbered(name: &str, n: usize) -> String {
        if n < 2 {
            return name.to_owned();
        }
        let path = Path::new(name);
        match (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|e| e.to_str())) {
            (Some(stem), Some(extension)) => format!("{stem} {n}.{extension}"),
            _ => format!("{name} {n}"),
        }
    }

    /// The path as the Trash's record writes it: a URI path.
    fn escaped(path: &Path) -> String {
        #[cfg(unix)]
        let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
        #[cfg(not(unix))]
        let bytes = path.to_string_lossy().into_owned().into_bytes();
        let mut out = String::new();
        for b in bytes {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Whether an error means the Trash is out of reach, rather than that something is wrong with the file.
    fn out_of_reach(e: std::io::Error) -> OpError {
        match e.kind() {
            ErrorKind::CrossesDevices | ErrorKind::PermissionDenied => OpError::NoTrash,
            _ => OpError::Io(e),
        }
    }

    fn take(trash: &Trash, path: &Path) -> Result<(), OpError> {
        let name = name_of(path);
        let files = if trash.freedesktop { trash.dir.join("files") } else { trash.dir.clone() };
        let info = trash.dir.join("info");
        std::fs::create_dir_all(&files).map_err(out_of_reach)?;
        if trash.freedesktop {
            std::fs::create_dir_all(&info).map_err(out_of_reach)?;
        }
        for n in 1..=TRIES {
            let candidate = numbered(&name, n);
            let to = files.join(&candidate);
            if std::fs::symlink_metadata(&to).is_ok() {
                continue;
            }
            let record = info.join(format!("{candidate}.trashinfo"));
            if trash.freedesktop {
                // The record first: making it reserves the name.
                let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&record) {
                    Ok(file) => file,
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(out_of_reach(e)),
                };
                let when = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
                if let Err(e) = write!(file, "[Trash Info]\nPath={}\nDeletionDate={when}\n", escaped(path)) {
                    let _ = std::fs::remove_file(&record);
                    return Err(out_of_reach(e));
                }
            }
            return match std::fs::rename(path, &to) {
                Ok(()) => Ok(()),
                Err(e) => {
                    if trash.freedesktop {
                        let _ = std::fs::remove_file(&record);
                    }
                    Err(out_of_reach(e))
                }
            };
        }
        Err(OpError::Exists(name))
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::{create, delete, move_into, rename};

/// The same functions on the web, where there are no folders.
#[cfg(target_arch = "wasm32")]
mod web {
    use std::path::{Path, PathBuf};

    use super::{New, OpError, Trash};

    fn none() -> OpError {
        OpError::Io(std::io::Error::new(std::io::ErrorKind::Unsupported, "folders are not available in the browser"))
    }

    pub fn create(_root: &Path, _folder: &Path, _name: &str, _what: New) -> Result<PathBuf, OpError> {
        Err(none())
    }

    pub fn rename(_root: &Path, _path: &Path, _name: &str) -> Result<PathBuf, OpError> {
        Err(none())
    }

    pub fn move_into(_root: &Path, _path: &Path, _folder: &Path, _name: Option<&str>) -> Result<PathBuf, OpError> {
        Err(none())
    }

    pub fn delete(_root: &Path, _path: &Path, _trash: Option<&Trash>) -> Result<(), OpError> {
        Err(none())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// A project folder with a file, a folder with a file in it, and a place outside it.
    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("dir");
        let base = std::fs::canonicalize(dir.path()).expect("real");
        let root = base.join("project");
        std::fs::create_dir_all(root.join("sub")).expect("sub");
        std::fs::write(root.join("a.xml"), "<a/>").expect("a");
        std::fs::write(root.join("sub/b.xml"), "<b/>").expect("b");
        std::fs::write(base.join("outside.xml"), "<o/>").expect("outside");
        (dir, base, root)
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn files_and_folders_are_made_and_never_over_what_is_there() {
        let (_dir, _, root) = project();
        let made = create(&root, &root, "new.xsd", New::File).expect("file");
        assert_eq!((made.as_path(), text(&made).as_str()), (root.join("new.xsd").as_path(), ""));
        assert!(create(&root, &root, "more", New::Folder).expect("folder").is_dir());
        assert!(matches!(create(&root, &root, "a.xml", New::File), Err(OpError::Exists(name)) if name == "a.xml"));
        assert!(matches!(create(&root, &root, "sub", New::Folder), Err(OpError::Exists(_))));
        assert_eq!(text(&root.join("a.xml")), "<a/>");
        for name in ["", ".", "..", "x/y", "x\\y", "a\0b"] {
            assert!(matches!(create(&root, &root, name, New::File), Err(OpError::Name)), "{name:?}");
        }
    }

    #[test]
    fn renaming_and_moving_keep_the_text_and_replace_nothing() {
        let (_dir, _, root) = project();
        let renamed = rename(&root, &root.join("a.xml"), "c.xml").expect("rename");
        assert_eq!(text(&renamed), "<a/>");
        assert!(!root.join("a.xml").exists());
        assert!(matches!(move_into(&root, &renamed, &root.join("sub"), None), Ok(to) if to == root.join("sub/c.xml")));
        std::fs::write(root.join("c.xml"), "<other/>").expect("another");
        assert!(matches!(move_into(&root, &root.join("sub/c.xml"), &root, None), Err(OpError::Exists(_))));
        // Under another name there is room for it.
        let back = move_into(&root, &root.join("sub/c.xml"), &root, Some("d.xml")).expect("under another name");
        assert_eq!(text(&back), "<a/>");
        rename(&root, &back, "c2.xml").expect("rename");
        move_into(&root, &root.join("c2.xml"), &root.join("sub"), Some("c.xml")).expect("and back");
        assert!(matches!(rename(&root, &root.join("sub/c.xml"), "b.xml"), Err(OpError::Exists(_))));
        assert_eq!(
            (text(&root.join("c.xml")), text(&root.join("sub/c.xml")), text(&root.join("sub/b.xml"))),
            ("<other/>".into(), "<a/>".into(), "<b/>".into())
        );
        // A folder too, and not onto an empty one (which a bare rename would replace).
        std::fs::create_dir(root.join("empty")).expect("empty");
        assert!(matches!(rename(&root, &root.join("sub"), "empty"), Err(OpError::Exists(_))));
        assert!(matches!(move_into(&root, &root.join("sub"), &root.join("sub"), None), Err(OpError::IntoItself)));
        // Open files under it are known by where they were.
        let open = [(1, root.join("sub/b.xml")), (2, root.join("c.xml")), (3, root.join("sub"))];
        let under = files_under(&root.join("sub"), open.iter().map(|(id, p)| (*id, p.as_path())));
        let moved = move_into(&root, &root.join("sub"), &root.join("empty"), None).expect("folder");
        assert_eq!(under.iter().map(|u| (u.id, u.now_at(&moved))).collect::<Vec<_>>(), [(1, moved.join("b.xml")), (3, moved.clone())]);
        assert_eq!(under.get(1).map(|u| u.now_at(&moved).into_os_string()), Some(moved.clone().into_os_string()));
        assert_eq!(text(&moved.join("b.xml")), "<b/>");
        // Where it is already: nothing to do.
        assert!(move_into(&root, &root.join("c.xml"), &root, None).is_ok());
        assert_eq!(text(&root.join("c.xml")), "<other/>");
    }

    #[test]
    fn a_change_of_case_is_a_rename_too() {
        let (_dir, _, root) = project();
        let renamed = rename(&root, &root.join("a.xml"), "A.xml").expect("case");
        let names: Vec<String> =
            std::fs::read_dir(&root).expect("list").filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"A.xml".to_owned()) && !names.contains(&"a.xml".to_owned()), "{names:?}");
        assert_eq!(text(&renamed), "<a/>");
    }

    #[test]
    fn nothing_outside_the_project_is_touched() {
        let (_dir, base, root) = project();
        let outside = base.join("outside.xml");
        assert!(matches!(rename(&root, &outside, "in.xml"), Err(OpError::Outside)));
        assert!(matches!(delete(&root, &outside, None), Err(OpError::Outside)));
        assert!(matches!(move_into(&root, &root.join("a.xml"), &base, None), Err(OpError::Outside)));
        assert!(matches!(create(&root, &base, "new.xml", New::File), Err(OpError::Outside)));
        assert!(matches!(delete(&root, &root, None), Err(OpError::Outside)));
        assert!(rename(&root, &root.join("sub/.."), "x").is_err());
        assert_eq!(text(&outside), "<o/>");
        assert!(root.join("a.xml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_left_alone() {
        let (_dir, base, root) = project();
        std::os::unix::fs::symlink(base.join("outside.xml"), root.join("link.xml")).expect("link");
        std::os::unix::fs::symlink(&base, root.join("up")).expect("folder link");
        assert!(matches!(delete(&root, &root.join("link.xml"), None), Err(OpError::Link)));
        assert!(matches!(rename(&root, &root.join("link.xml"), "x.xml"), Err(OpError::Link)));
        assert!(matches!(create(&root, &root.join("up"), "new.xml", New::File), Err(OpError::Outside)));
        assert!(matches!(delete(&root, &root.join("up/outside.xml"), None), Err(OpError::Outside)));
        assert_eq!(text(&base.join("outside.xml")), "<o/>");
    }

    #[test]
    fn a_deleted_file_is_in_the_trash_and_one_of_the_same_name_stays_beside_it() {
        let (_dir, base, root) = project();
        let trash = Trash::plain(base.join("trash"));
        assert!(trash.reaches(&root.join("a.xml")));
        delete(&root, &root.join("a.xml"), Some(&trash)).expect("first");
        std::fs::write(root.join("a.xml"), "<second/>").expect("again");
        delete(&root, &root.join("a.xml"), Some(&trash)).expect("second");
        assert_eq!((text(&base.join("trash/a.xml")), text(&base.join("trash/a 2.xml"))), ("<a/>".into(), "<second/>".into()));
        delete(&root, &root.join("sub"), Some(&trash)).expect("folder");
        assert_eq!(text(&base.join("trash/sub/b.xml")), "<b/>");
        assert!(!root.join("a.xml").exists() && !root.join("sub").exists());
    }

    // (Only Unix has this Trash: `Trash::system` gives none elsewhere, and the record is written for its kind of paths.)
    #[cfg(unix)]
    #[test]
    fn the_freedesktop_trash_records_where_a_file_was() {
        let (_dir, base, root) = project();
        std::fs::write(root.join("an order.xml"), "<o/>").expect("file");
        let trash = Trash::freedesktop(base.join("Trash"));
        delete(&root, &root.join("an order.xml"), Some(&trash)).expect("delete");
        assert_eq!(text(&base.join("Trash/files/an order.xml")), "<o/>");
        let record = text(&base.join("Trash/info/an order.xml.trashinfo"));
        assert!(record.starts_with("[Trash Info]\nPath=/"), "{record}");
        assert!(record.contains("/project/an%20order.xml\nDeletionDate=2"), "{record}");
    }

    #[test]
    fn without_a_trash_a_delete_is_for_good() {
        let (_dir, _, root) = project();
        delete(&root, &root.join("sub"), None).expect("folder");
        delete(&root, &root.join("a.xml"), None).expect("file");
        assert!(!root.join("sub").exists() && !root.join("a.xml").exists());
    }
}
