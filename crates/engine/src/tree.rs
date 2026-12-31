//! One folder and all below it, without ever following a link out of it.
//!
//! This is the only code that touches save folders, and folders of games while they are installed. Every path is walked
//! name by name from the open root, so not even a link that appears between two steps can lead elsewhere.

use crate::files::in_words;
use machinecove_core::names::shown;
use machinecove_core::saves::is_safe_path;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How folders below the root are opened.
const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

pub struct Tree {
    root: OwnedFd,
    path: PathBuf,
    device: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Folder,
    File,
    Link,
    /// A pipe or a device, for example.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub what: What,
    pub size: u64,
    pub time: SystemTime,
    pub mode: u32,
    /// The drive it is on.
    pub device: u64,
}

impl Tree {
    /// Links that lead to this folder are fine. Those below it are not.
    pub fn open(root: &Path) -> Result<Self> {
        let folder =
            rustix::fs::openat(CWD, root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        let device = rustix::fs::fstat(&folder)?.st_dev;
        Ok(Self { root: folder, path: root.to_path_buf(), device })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A folder in this one, as a tree of its own. A link will not do.
    pub fn below(&self, path: &str) -> Result<Self> {
        let folder = self.folder(path)?;
        let device = rustix::fs::fstat(&folder)?.st_dev;
        Ok(Self { root: folder, path: self.path.join(path), device })
    }

    /// The drive this folder is on.
    pub fn device(&self) -> u64 {
        self.device
    }

    /// What is directly in this folder, by name. An empty path is the root.
    pub fn list(&self, folder: &str) -> Result<Vec<Entry>> {
        let folder = self.folder(folder)?;
        let mut all = Vec::new();
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let Ok(text) = name.to_str() else {
                let name = shown(&name.to_string_lossy());
                return Err(Error::new(ErrorKind::InvalidData, format!("the name \"{name}\" is not valid text")));
            };
            match rustix::fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => all.push(entry_of(text, &stat)),
                // It was removed while we looked.
                Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
        }
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    /// What is at this path, or `None` if nothing is. Of a link, the link itself.
    pub fn stat(&self, path: &str) -> Result<Option<Entry>> {
        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
        Ok(self.look(path)?.map(|stat| entry_of(name, &stat)))
    }

    fn look(&self, path: &str) -> Result<Option<Stat>> {
        let (folder, name) = match self.parent(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        match rustix::fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(stat)),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn read(&self, path: &str) -> Result<File> {
        let (folder, name) = self.parent(path)?;
        // Without waiting, or a pipe would stop us here for good.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = File::from(rustix::fs::openat(&folder, name, flags, Mode::empty())?);
        if file.metadata()?.is_file() { Ok(file) } else { Err(not_a_file(path)) }
    }

    /// A new file. Fails if anything has that name already.
    pub fn create(&self, path: &str, mode: u32) -> Result<File> {
        let (folder, name) = self.parent(path)?;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::from_raw_mode(mode & 0o777);
        let file = rustix::fs::openat(&folder, name, flags, mode)?;
        // The mode given to `open` is reduced by the umask. A card may not know modes at all.
        let _ = rustix::fs::fchmod(&file, mode);
        Ok(File::from(file))
    }

    /// Whether the folder is new. The one it goes into has to exist.
    pub fn create_folder(&self, path: &str) -> Result<bool> {
        let (folder, name) = self.parent(path)?;
        match rustix::fs::mkdirat(&folder, name, Mode::from_raw_mode(0o755)) {
            Ok(()) => Ok(true),
            Err(Errno::EXIST) => self.folder(path).map(|_| false),
            Err(e) => Err(e.into()),
        }
    }

    /// Moves a file, but never over anything.
    pub fn move_new(&self, from: &str, to: &str) -> Result<()> {
        self.must_be_file(from)?;
        let (old_folder, old_name) = self.parent(from)?;
        let (new_folder, new_name) = self.parent(to)?;
        match rustix::fs::renameat_with(&old_folder, old_name, &new_folder, new_name, RenameFlags::NOREPLACE) {
            // Some cards' file systems cannot promise that, so look first.
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
                if self.stat(to)?.is_some() {
                    return Err(ErrorKind::AlreadyExists.into());
                }
                Ok(rustix::fs::renameat(&old_folder, old_name, &new_folder, new_name)?)
            }
            other => Ok(other?),
        }
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        self.must_be_file(path)?;
        let (folder, name) = self.parent(path)?;
        #[cfg(test)]
        crate::journal::note(format!("delete {name}"));
        Ok(rustix::fs::unlinkat(&folder, name, AtFlags::empty())?)
    }

    /// Only an empty folder.
    pub fn remove_folder(&self, path: &str) -> Result<()> {
        let (folder, name) = self.parent(path)?;
        Ok(rustix::fs::unlinkat(&folder, name, AtFlags::REMOVEDIR)?)
    }

    /// Moves a folder with all in it, but never over anything, not even an empty folder.
    pub fn move_folder(&self, from: &str, to: &str) -> Result<()> {
        #[cfg(test)]
        crate::journal::note("rename");
        match self.stat(from)? {
            Some(entry) if entry.what == What::Folder => {}
            Some(_) => return Err(not_a_folder(from)),
            None => return Err(ErrorKind::NotFound.into()),
        }
        let (old_folder, old_name) = self.parent(from)?;
        let (new_folder, new_name) = self.parent(to)?;
        match rustix::fs::renameat_with(&old_folder, old_name, &new_folder, new_name, RenameFlags::NOREPLACE) {
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
                claim_and_move(&old_folder, old_name, &new_folder, new_name)
            }
            other => Ok(other?),
        }
    }

    /// Removes a folder with all in it. Links in it are removed and not followed. Another drive in it is an error, and
    /// nothing on that drive is touched, but other things may be gone by then. The error is a sentence for the user
    /// that names the path.
    pub fn remove_all(&self, path: &str) -> Result<()> {
        #[cfg(test)]
        crate::journal::note("remove the work folder");
        // A file's own number can differ from its folder's on some file systems, so only folders are asked.
        self.remove_all_where(path, &|stat| stat.st_dev == self.device)
    }

    /// `is_here` says whether a folder is on this drive. It is asked before anything in that folder is removed.
    fn remove_all_where(&self, path: &str, is_here: &dyn Fn(&Stat) -> bool) -> Result<()> {
        let (above, name) = self.parent(path).map_err(|e| match e.kind() {
            // This one names the path already.
            ErrorKind::InvalidInput => e,
            _ => about(path, &e),
        })?;
        let before = path.strip_suffix(name).unwrap_or_default();
        let mut removal = Removal { before, way: Vec::new(), is_here };
        let mut at = removal.enter(&above, CString::new(name)?)?;
        loop {
            if let Some(name) = removal.way.last_mut().and_then(|level| level.folders.pop()) {
                at = removal.enter(&at, name)?;
                continue;
            }
            // Nothing is left in this one.
            let Some(done) = removal.way.pop() else { return Ok(()) };
            let up = match removal.way.last() {
                Some(level) => level.reopen_from(&at),
                None => above.try_clone(),
            };
            let up = up.map_err(|e| removal.failed(&done.name, &e))?;
            rustix::fs::unlinkat(&up, &done.name, AtFlags::REMOVEDIR)
                .map_err(|e| removal.failed(&done.name, &e.into()))?;
            at = up;
        }
    }

    /// Whether this name leads to the very file that is open, and not to a copy of it or a link to it.
    pub fn is_same(&self, path: &str, file: &File) -> Result<bool> {
        let Some(there) = self.look(path)? else { return Ok(false) };
        let is_file = FileType::from_raw_mode(there.st_mode) == FileType::RegularFile;
        Ok(is_file && number_of(&there) == number_of(&rustix::fs::fstat(file)?))
    }

    /// Whether both are the same folder, whichever way led to them.
    pub fn is_same_folder(&self, other: &Self) -> Result<bool> {
        Ok(number_of(&rustix::fs::fstat(&self.root)?) == number_of(&rustix::fs::fstat(&other.root)?))
    }

    /// Waits until everything on this drive is really on it.
    pub fn sync(&self) -> Result<()> {
        #[cfg(test)]
        crate::journal::note("sync");
        rustix::fs::syncfs(&self.root)?;
        // Programs that provide a drive, as some do for NTFS, write to the real one, which `syncfs` does not reach.
        const FUSE: u64 = 0x6573_5546;
        if rustix::fs::fstatfs(&self.root)?.f_type as u64 == FUSE {
            rustix::fs::sync();
        }
        // On FAT, only this tells the drive to empty its own memory too. Not every file system can do it for a folder.
        match rustix::fs::fsync(&self.root) {
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => Ok(()),
            other => Ok(other?),
        }
    }

    fn must_be_file(&self, path: &str) -> Result<()> {
        match self.stat(path)? {
            Some(entry) if entry.what == What::File => Ok(()),
            Some(_) => Err(not_a_file(path)),
            None => Err(ErrorKind::NotFound.into()),
        }
    }

    fn folder(&self, path: &str) -> Result<OwnedFd> {
        let mut at = self.root.try_clone()?;
        if path.is_empty() {
            // Of its own, because reading a folder moves a mark in it.
            return Ok(rustix::fs::openat(
                &at,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
        if !is_safe_path(path) {
            return Err(Error::new(ErrorKind::InvalidInput, format!("\"{}\" is not a path to use here", shown(path))));
        }
        for name in path.split('/') {
            at = rustix::fs::openat(&at, name, FOLDER, Mode::empty())?;
        }
        Ok(at)
    }

    /// The folder this is in, opened, and the name in it.
    fn parent<'a>(&self, path: &'a str) -> Result<(OwnedFd, &'a str)> {
        if !is_safe_path(path) {
            return Err(Error::new(ErrorKind::InvalidInput, format!("\"{}\" is not a path to use here", shown(path))));
        }
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        Ok((self.folder(folder)?, name))
    }
}

/// A whole folder on its way out.
///
/// It takes one folder after the other instead of calling itself, and keeps only one open, so neither depth nor
/// number can be too much. The way back up is by "..", which counts only if it leads to the folder we came from.
struct Removal<'a> {
    /// What to show in front of the first name.
    before: &'a str,
    /// The folders from the first one down to the one that is being emptied.
    way: Vec<Level>,
    is_here: &'a dyn Fn(&Stat) -> bool,
}

struct Level {
    name: CString,
    number: (u64, u64),
    /// Folders in it that are still to be removed.
    folders: Vec<CString>,
}

impl Removal<'_> {
    /// Opens a folder and removes all in it that is not a folder.
    fn enter(&mut self, above: &OwnedFd, name: CString) -> Result<OwnedFd> {
        let failed = |e: Error| self.failed(&name, &e);
        let folder = rustix::fs::openat(above, &name, FOLDER, Mode::empty()).map_err(|e| failed(e.into()))?;
        let stat = rustix::fs::fstat(&folder).map_err(|e| failed(e.into()))?;
        if !(self.is_here)(&stat) {
            return Err(failed(Error::new(ErrorKind::CrossesDevices, "another drive is there")));
        }
        // All names first, because not every file system lists a folder reliably while it shrinks.
        let names = names_in(&folder).map_err(failed)?;
        self.way.push(Level { name, number: number_of(&stat), folders: Vec::new() });
        let mut folders = Vec::new();
        for name in names {
            match rustix::fs::unlinkat(&folder, &name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(Errno::ISDIR) => folders.push(name),
                Err(e) => return Err(self.failed(&name, &e.into())),
            }
        }
        if let Some(level) = self.way.last_mut() {
            level.folders = folders;
        }
        Ok(folder)
    }

    /// The error for something in the folder that is being emptied.
    fn failed(&self, name: &CStr, e: &Error) -> Error {
        let names = self.way.iter().map(|level| level.name.as_c_str()).chain([name]);
        let path = names.map(CStr::to_string_lossy).collect::<Vec<_>>().join("/");
        about(&format!("{}{path}", self.before), e)
    }
}

impl Level {
    /// This folder again, from one that is directly in it.
    fn reopen_from(&self, below: &OwnedFd) -> Result<OwnedFd> {
        let folder = rustix::fs::openat(below, "..", FOLDER, Mode::empty())?;
        if number_of(&rustix::fs::fstat(&folder)?) == self.number {
            return Ok(folder);
        }
        Err(Error::other("it was moved while it was being removed"))
    }
}

fn names_in(folder: &OwnedFd) -> Result<Vec<CString>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            names.push(entry.file_name().to_owned());
        }
    }
    Ok(names)
}

/// For file systems that cannot promise to replace nothing. A new folder of our own takes the name first, which fails
/// if anything has it. A folder can only ever replace an empty one, so even if somebody uses ours by then, nothing is
/// lost.
fn claim_and_move(old_folder: &OwnedFd, old_name: &str, new_folder: &OwnedFd, new_name: &str) -> Result<()> {
    rustix::fs::mkdirat(new_folder, new_name, Mode::from_raw_mode(0o755))?;
    rustix::fs::renameat(old_folder, old_name, new_folder, new_name).map_err(|e| {
        // Only works while it is empty.
        let _ = rustix::fs::unlinkat(new_folder, new_name, AtFlags::REMOVEDIR);
        match e {
            // Not "the name is taken", or the caller would try one name after the other.
            Errno::EXIST | Errno::NOTEMPTY => Error::other("this drive cannot move a folder safely"),
            e => e.into(),
        }
    })
}

/// What tells a file or folder from all others while it exists: its drive, and its number there.
fn number_of(stat: &Stat) -> (u64, u64) {
    (stat.st_dev, stat.st_ino)
}

fn about(path: &str, e: &Error) -> Error {
    Error::new(e.kind(), format!("\"{}\": {}", shown(path), in_words(e)))
}

fn not_a_folder(path: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, format!("\"{}\" is not a folder", shown(path)))
}

fn not_a_file(path: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, format!("\"{}\" is not an ordinary file", shown(path)))
}

fn entry_of(name: &str, stat: &Stat) -> Entry {
    let what = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => What::Folder,
        FileType::RegularFile => What::File,
        FileType::Symlink => What::Link,
        _ => What::Other,
    };
    let part = Duration::from_nanos(stat.st_mtime_nsec);
    let seconds = Duration::from_secs(stat.st_mtime.unsigned_abs());
    let time = if stat.st_mtime < 0 { UNIX_EPOCH.checked_sub(seconds) } else { UNIX_EPOCH.checked_add(seconds) };
    Entry {
        name: name.to_string(),
        what,
        size: u64::try_from(stat.st_size).unwrap_or_default(),
        time: time.and_then(|t| t.checked_add(part)).unwrap_or(UNIX_EPOCH),
        mode: stat.st_mode & 0o777,
        device: stat.st_dev,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    /// A root with one file, and a file outside that must never change.
    fn world() -> (tempfile::TempDir, Tree) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("root/a/b")).unwrap();
        fs::create_dir_all(dir.path().join("outside/b")).unwrap();
        fs::write(dir.path().join("root/a/b/x.sav"), "inside").unwrap();
        fs::write(dir.path().join("outside/b/x.sav"), "outside").unwrap();
        let tree = Tree::open(&dir.path().join("root")).unwrap();
        (dir, tree)
    }

    fn text(tree: &Tree, path: &str) -> String {
        let mut text = String::new();
        tree.read(path).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn files_are_listed_read_written_moved_and_removed() {
        let (dir, tree) = world();
        let entry = tree.list("a/b").unwrap().remove(0);
        assert_eq!((entry.name.as_str(), entry.what, entry.size), ("x.sav", What::File, 6));
        assert_eq!(entry.time, fs::metadata(dir.path().join("root/a/b/x.sav")).unwrap().modified().unwrap());
        assert_eq!(tree.list("").unwrap()[0].what, What::Folder);
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");

        assert!(tree.create_folder("new").unwrap());
        assert!(!tree.create_folder("new").unwrap(), "it is there already");
        tree.create("new/y.sav", 0o640).unwrap().write_all(b"y").unwrap();
        let mode = fs::metadata(dir.path().join("root/new/y.sav")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        tree.move_new("new/y.sav", "a/z.sav").unwrap();
        assert_eq!(text(&tree, "a/z.sav"), "y");
        assert!(tree.stat("new/y.sav").unwrap().is_none() && tree.stat("gone/y.sav").unwrap().is_none());
        tree.remove("a/z.sav").unwrap();
        tree.remove_folder("new").unwrap();
        assert!(tree.remove_folder("a").is_err(), "not empty");
        tree.sync().unwrap();
        assert_eq!(tree.device(), tree.stat("a").unwrap().unwrap().device);
    }

    #[test]
    fn nothing_is_ever_overwritten() {
        let (_dir, tree) = world();
        tree.create("y.sav", 0o600).unwrap().write_all(b"y").unwrap();
        assert_eq!(tree.move_new("y.sav", "a/b/x.sav").unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(tree.create("y.sav", 0o600).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!((text(&tree, "y.sav"), text(&tree, "a/b/x.sav")), ("y".into(), "inside".into()));
    }

    #[test]
    fn links_are_seen_but_never_followed() {
        let (dir, tree) = world();
        symlink("../outside/b", dir.path().join("root/folder")).unwrap();
        symlink("../outside/b/x.sav", dir.path().join("root/file")).unwrap();
        symlink("circle", dir.path().join("root/circle")).unwrap();
        for name in ["folder", "file", "circle"] {
            assert_eq!(tree.stat(name).unwrap().unwrap().what, What::Link);
            assert!(tree.read(name).is_err() && tree.list(name).is_err() && tree.remove(name).is_err(), "{name}");
            assert!(tree.create(name, 0o600).is_err() && tree.create_folder(name).is_err(), "{name}");
            assert!(tree.move_new(name, "elsewhere").is_err(), "{name}");
        }
        assert!(tree.read("folder/x.sav").is_err() && tree.stat("folder/x.sav").is_err());
        assert!(tree.below("folder").is_err() && tree.below("file").is_err());
        assert!(tree.create("folder/new", 0o600).is_err() && tree.create_folder("folder/new").is_err());
        assert!(tree.remove("folder/x.sav").is_err());
        assert!(tree.move_new("a/b/x.sav", "folder/y.sav").is_err());
        assert!(tree.move_new("folder/x.sav", "y.sav").is_err());
        assert_eq!(fs::read(dir.path().join("outside/b/x.sav")).unwrap(), b"outside");
        assert_eq!(fs::read_dir(dir.path().join("outside/b")).unwrap().count(), 1);
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");
    }

    #[test]
    fn a_folder_can_be_a_tree_of_its_own() {
        let (dir, tree) = world();
        let below = tree.below("a/b").unwrap();
        assert_eq!((below.path(), below.device()), (dir.path().join("root/a/b").as_path(), tree.device()));
        fs::rename(dir.path().join("root/a"), dir.path().join("root/c")).unwrap();
        assert_eq!(text(&below, "x.sav"), "inside");
        assert!(tree.below("a").is_err() && tree.below("..").is_err());
    }

    #[test]
    fn a_root_behind_a_link_is_fine() {
        let (dir, _) = world();
        symlink(dir.path().join("root"), dir.path().join("link")).unwrap();
        assert_eq!(text(&Tree::open(&dir.path().join("link")).unwrap(), "a/b/x.sav"), "inside");
    }

    #[test]
    fn odd_paths_and_names_are_refused() {
        let (dir, tree) = world();
        for path in ["../outside/b/x.sav", "/etc/passwd", "a/../a/b/x.sav", "a//b", ""] {
            assert!(tree.read(path).is_err() && tree.remove(path).is_err() && tree.stat(path).is_err(), "{path}");
        }
        fs::write(dir.path().join("root").join(OsStr::from_bytes(b"a/bad\xff.sav")), "x").unwrap();
        let e = tree.list("a").unwrap_err().to_string();
        assert!(e.contains("bad"), "{e}");
    }

    #[test]
    fn a_pipe_is_not_waited_for() {
        let (dir, tree) = world();
        let made = std::process::Command::new("mkfifo").arg(dir.path().join("root/pipe")).status().unwrap();
        assert!(made.success());
        assert_eq!(tree.stat("pipe").unwrap().unwrap().what, What::Other);
        assert!(tree.read("pipe").is_err());
    }

    /// Both ways to move a folder: the usual one, and the one for drives that do not know it.
    type Move = fn(&Tree, &str, &str) -> Result<()>;
    const MOVES: [Move; 2] = [Tree::move_folder, |tree, from, to| {
        let ((old_folder, old_name), (new_folder, new_name)) = (tree.parent(from)?, tree.parent(to)?);
        claim_and_move(&old_folder, old_name, &new_folder, new_name)
    }];

    #[test]
    fn a_folder_is_moved_with_all_in_it() {
        for move_folder in MOVES {
            let (dir, tree) = world();
            move_folder(&tree, "a/b", "c").unwrap();
            assert_eq!(text(&tree, "c/x.sav"), "inside");
            assert!(tree.stat("a/b").unwrap().is_none());
            move_folder(&tree, "c", "a/d").unwrap();
            assert_eq!(text(&tree, "a/d/x.sav"), "inside");
            assert_eq!(fs::read_dir(dir.path().join("root")).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_folder_never_takes_the_place_of_anything() {
        for move_folder in MOVES {
            let (dir, tree) = world();
            let root = dir.path().join("root");
            fs::create_dir(root.join("empty")).unwrap();
            fs::create_dir(root.join("full")).unwrap();
            fs::write(root.join("full/y.sav"), "y").unwrap();
            fs::write(root.join("file"), "file").unwrap();
            symlink("../outside/b", root.join("link")).unwrap();
            symlink("nowhere", root.join("dangling")).unwrap();
            let number = |name: &str| fs::symlink_metadata(root.join(name)).unwrap().ino();
            for name in ["empty", "full", "file", "link", "dangling", "a/b"] {
                let before = number(name);
                let e = move_folder(&tree, "a/b", name).unwrap_err();
                assert_eq!(e.kind(), ErrorKind::AlreadyExists, "{name}: {e}");
                assert_eq!(number(name), before, "{name}");
            }
            assert_eq!(text(&tree, "a/b/x.sav"), "inside");
            assert_eq!((text(&tree, "full/y.sav"), text(&tree, "file")), ("y".into(), "file".into()));
            assert_eq!(fs::read(dir.path().join("outside/b/x.sav")).unwrap(), b"outside");
        }
    }

    #[test]
    fn a_move_that_fails_leaves_nothing_behind() {
        for move_folder in MOVES {
            let (dir, tree) = world();
            assert!(move_folder(&tree, "a", "a/b/inside itself").is_err());
            assert!(move_folder(&tree, "gone", "new").is_err());
            assert!(move_folder(&tree, "a/b", "gone/new").is_err());
            assert_eq!(fs::read_dir(dir.path().join("root")).unwrap().count(), 1);
            assert_eq!(fs::read_dir(dir.path().join("root/a/b")).unwrap().count(), 1);
        }
    }

    #[test]
    fn only_folders_are_moved_as_folders() {
        let (dir, tree) = world();
        symlink("../outside/b", dir.path().join("root/link")).unwrap();
        for from in ["link", "link/x.sav", "a/b/x.sav"] {
            assert!(tree.move_folder(from, "new").is_err(), "{from}");
            assert!(tree.stat("new").unwrap().is_none(), "{from}");
        }
        assert!(tree.move_folder("a/b", "link/new").is_err());
        assert_eq!(fs::read_dir(dir.path().join("outside/b")).unwrap().count(), 1);
    }

    #[test]
    fn a_folder_is_removed_but_not_what_its_links_lead_to() {
        let (dir, tree) = world();
        let (inside, outside) = (dir.path().join("root/a"), dir.path().join("outside"));
        symlink("../../outside/b/x.sav", inside.join("to a file")).unwrap();
        symlink(&outside, inside.join("to a folder")).unwrap();
        symlink(outside.join("b"), inside.join("b/to a folder")).unwrap();
        symlink("nowhere", inside.join("dangling")).unwrap();
        fs::write(inside.join(OsStr::from_bytes(b"bad\xff")), "x").unwrap();
        fs::create_dir_all(inside.join(OsStr::from_bytes(b"b/worse\xff/empty"))).unwrap();
        let made = std::process::Command::new("mkfifo").arg(inside.join("pipe")).status().unwrap();
        assert!(made.success());
        fs::write(dir.path().join("root/beside"), "beside").unwrap();

        tree.remove_all("a").unwrap();
        assert!(tree.stat("a").unwrap().is_none());
        assert_eq!(text(&tree, "beside"), "beside");
        assert_eq!(fs::read(outside.join("b/x.sav")).unwrap(), b"outside");
        for path in ["a", "a/b"] {
            let e = tree.remove_all(path).unwrap_err();
            assert_eq!((e.kind(), e.to_string()), (ErrorKind::NotFound, format!("\"{path}\": it is not there")));
        }
    }

    #[test]
    fn only_a_folder_is_removed_with_all_in_it() {
        let (dir, tree) = world();
        symlink("../outside", dir.path().join("root/link")).unwrap();
        symlink("nowhere", dir.path().join("root/dangling")).unwrap();
        for path in ["link", "link/b", "dangling", "a/b/x.sav"] {
            let e = tree.remove_all(path).unwrap_err();
            assert_ne!(e.kind(), ErrorKind::Unsupported, "{path}");
        }
        assert_eq!(tree.stat("link").unwrap().unwrap().what, What::Link);
        assert_eq!(tree.stat("dangling").unwrap().unwrap().what, What::Link);
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");
        assert_eq!(fs::read(dir.path().join("outside/b/x.sav")).unwrap(), b"outside");
    }

    #[test]
    fn a_folder_that_may_not_be_changed_is_named() {
        let (dir, tree) = world();
        let locked = dir.path().join("root/a/b");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let e = tree.remove_all("a").unwrap_err();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        assert_eq!(e.to_string(), "\"a/b/x.sav\": it may not be read or changed");
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");
        tree.remove_all("a").unwrap();
    }

    #[test]
    fn another_drive_is_left_alone() {
        let (dir, tree) = world();
        fs::create_dir_all(dir.path().join("root/a/b/drive/deep")).unwrap();
        fs::write(dir.path().join("root/a/b/drive/precious"), "x").unwrap();
        for (drive, shown) in [("a/b/drive", "\"a/b/drive\""), ("a", "\"a\"")] {
            let number = fs::metadata(dir.path().join("root").join(drive)).unwrap().ino();
            let e = tree.remove_all_where("a", &|stat| stat.st_ino != number).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::CrossesDevices, "{e}");
            assert!(e.to_string().starts_with(shown), "{e}");
            assert_eq!(text(&tree, "a/b/drive/precious"), "x");
            assert!(tree.stat("a/b/drive/deep").unwrap().is_some());
        }
        let elsewhere = Tree { device: tree.device + 1, ..tree };
        assert_eq!(elsewhere.remove_all("a").unwrap_err().kind(), ErrorKind::CrossesDevices);
    }

    /// Something else puts a link, or another folder, where a folder was that is just being emptied.
    #[test]
    fn a_folder_swapped_in_the_middle_leads_nowhere_else() {
        for with_a_link in [true, false] {
            let (dir, tree) = world();
            let (inner, outside) = (dir.path().join("root/a/b"), dir.path().join("outside"));
            let number = fs::metadata(&inner).unwrap().ino();
            let swap = |stat: &Stat| {
                if stat.st_ino == number {
                    fs::rename(&inner, outside.join("moved")).unwrap();
                    if with_a_link {
                        symlink(outside.join("b"), &inner).unwrap();
                    } else {
                        fs::create_dir(&inner).unwrap();
                    }
                }
                true
            };
            assert!(tree.remove_all_where("a", &swap).is_err());
            assert_eq!(fs::read(outside.join("b/x.sav")).unwrap(), b"outside");
            assert!(outside.join("moved").exists() && inner.symlink_metadata().is_ok());
        }
    }

    #[test]
    fn a_very_deep_folder_is_removed() {
        let (dir, tree) = world();
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut at = rustix::fs::openat(CWD, dir.path().join("root/a"), flags, Mode::empty()).unwrap();
        for _ in 0..20_000 {
            rustix::fs::mkdirat(&at, "deep", Mode::from_raw_mode(0o755)).unwrap();
            at = rustix::fs::openat(&at, "deep", flags, Mode::empty()).unwrap();
        }
        drop(at);
        // One call within another for every folder would need much more than this.
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        small.spawn(move || tree.remove_all("a").unwrap()).unwrap().join().unwrap();
        assert_eq!(fs::read_dir(dir.path().join("root")).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_with_very_many_entries_is_removed() {
        let (dir, tree) = world();
        for number in 0..5_000 {
            fs::write(dir.path().join(format!("root/a/file {number}")), "").unwrap();
            fs::create_dir(dir.path().join(format!("root/a/folder {number}"))).unwrap();
        }
        tree.remove_all("a").unwrap();
        assert!(tree.stat("a").unwrap().is_none());
    }

    #[test]
    fn only_the_very_same_file_is_the_same() {
        let (dir, tree) = world();
        let path = dir.path().join("root/a/b/x.sav");
        let file = tree.read("a/b/x.sav").unwrap();
        assert!(tree.is_same("a/b/x.sav", &file).unwrap());

        fs::hard_link(&path, dir.path().join("root/kept")).unwrap();
        fs::write(dir.path().join("root/copy"), "inside").unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        File::options().write(true).open(dir.path().join("root/copy")).unwrap().set_modified(time).unwrap();
        fs::rename(dir.path().join("root/copy"), &path).unwrap();
        assert_eq!(tree.stat("a/b/x.sav").unwrap().unwrap().time, time);
        assert!(!tree.is_same("a/b/x.sav", &file).unwrap(), "a copy");
        assert!(tree.is_same("kept", &file).unwrap(), "another name of it");

        symlink("kept", dir.path().join("root/link")).unwrap();
        assert!(!tree.is_same("link", &file).unwrap());
        assert!(!tree.is_same("gone", &file).unwrap() && !tree.is_same("gone/x.sav", &file).unwrap());
        let folder = File::open(dir.path().join("root/a")).unwrap();
        assert!(!tree.is_same("a", &folder).unwrap() && !tree.is_same("a", &file).unwrap());
    }

    #[test]
    fn odd_paths_are_refused_for_whole_folders_too() {
        let (dir, tree) = world();
        let file = tree.read("a/b/x.sav").unwrap();
        let absolute = dir.path().join("outside").display().to_string();
        for path in ["../outside", "a/../../outside", "a/..", ".", "a/.", "a//b", "a/", "", &absolute] {
            let refused =
                |result: Result<()>| assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidInput, "{path}");
            refused(tree.remove_all(path));
            refused(tree.move_folder(path, "new"));
            refused(tree.move_folder("a/b", path));
            refused(tree.is_same(path, &file).map(drop));
        }
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");
        assert_eq!(fs::read(dir.path().join("outside/b/x.sav")).unwrap(), b"outside");
    }
}
