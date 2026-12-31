//! One folder and all below it, without ever following a link out of it.
//!
//! This is the only code that touches save folders, and folders of games while they are installed. Every path is walked
//! name by name from the open root, so not even a link that appears between two steps can lead elsewhere.

use machinecove_core::names::shown;
use machinecove_core::saves::is_safe_path;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
        let (folder, name) = match self.parent(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        match rustix::fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(entry_of(name, &stat))),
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
        Ok(rustix::fs::unlinkat(&folder, name, AtFlags::empty())?)
    }

    /// Only an empty folder.
    pub fn remove_folder(&self, path: &str) -> Result<()> {
        let (folder, name) = self.parent(path)?;
        Ok(rustix::fs::unlinkat(&folder, name, AtFlags::REMOVEDIR)?)
    }

    /// Waits until everything on this drive is really on it.
    pub fn sync(&self) -> Result<()> {
        rustix::fs::syncfs(&self.root)?;
        // Programs that provide a drive, as some do for NTFS, write to the real one, which `syncfs` does not reach.
        const FUSE: u64 = 0x6573_5546;
        if rustix::fs::fstatfs(&self.root)?.f_type as u64 == FUSE {
            rustix::fs::sync();
        }
        Ok(())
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
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        for name in path.split('/') {
            at = rustix::fs::openat(&at, name, flags, Mode::empty())?;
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
    use std::os::unix::fs::{PermissionsExt, symlink};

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
        assert!(tree.create("folder/new", 0o600).is_err() && tree.create_folder("folder/new").is_err());
        assert!(tree.remove("folder/x.sav").is_err());
        assert!(tree.move_new("a/b/x.sav", "folder/y.sav").is_err());
        assert!(tree.move_new("folder/x.sav", "y.sav").is_err());
        assert_eq!(fs::read(dir.path().join("outside/b/x.sav")).unwrap(), b"outside");
        assert_eq!(fs::read_dir(dir.path().join("outside/b")).unwrap().count(), 1);
        assert_eq!(text(&tree, "a/b/x.sav"), "inside");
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
}
