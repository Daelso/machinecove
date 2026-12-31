//! Writing files so that a crash, a full disk or a power cut leaves either the old file or the new one.

use crate::{Error, Result};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Only the owner may read. For files that hold sign-in details.
pub const PRIVATE: u32 = 0o600;

/// The file's contents, or `None` if there is no such file.
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::at(path, e)),
    }
}

/// Replaces a file in one step and keeps its permissions. A new file is private.
pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    // Write through a link rather than replacing the link itself.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mode = fs::metadata(&path).ok().map(|m| m.permissions().mode() & 0o777);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| Error::at(folder, e))?;
    }
    let temporary = temporary_for(&path)?;
    let write = || {
        create(&temporary, bytes, mode.unwrap_or(PRIVATE))?;
        fs::rename(&temporary, &path)?;
        sync_folder(&path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temporary);
        Error::at(&path, e)
    })
}

/// Puts a file back to how [`read`] found it.
pub fn put_back(path: &Path, contents: Option<&[u8]>) -> Result<()> {
    match contents {
        Some(bytes) => replace(path, bytes),
        None => match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Error::at(path, e)),
            _ => Ok(()),
        },
    }
}

/// Writes a new file and waits until it is on the disk. Clears away a leftover from an earlier crash.
pub fn create(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(path)?;
    // The mode given to `open` is reduced by the umask.
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub fn temporary_for(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| Error::at(path, "not a file"))?;
    let mut temporary = std::ffi::OsString::from(".");
    temporary.push(name);
    temporary.push(".machinecove-new");
    Ok(path.with_file_name(temporary))
}

pub fn sync_folder(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    crate::journal::note("sync the folder of a record");
    path.parent().map_or(Ok(()), |folder| File::open(folder)?.sync_all())
}

/// Whether a file changed so recently that it may still be copying. Zero turns this off.
///
/// Copying programs keep the time a file had, so this goes by the time it last changed on this computer.
pub fn is_recent(file: &Metadata, settle: Duration) -> bool {
    let changed = u64::try_from(file.ctime()).ok().map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s));
    let age = changed.and_then(|time| SystemTime::now().duration_since(time).ok());
    !settle.is_zero() && age.is_some_and(|age| age < settle)
}

/// Whether a file changed on this computer after this time. [`is_recent`] only knows full seconds, which is too coarse
/// for something that ended a moment ago.
pub fn is_changed_since(file: &Metadata, time: SystemTime) -> bool {
    let seconds = u64::try_from(file.ctime()).ok().map(Duration::from_secs);
    let rest = u64::try_from(file.ctime_nsec()).ok().map(Duration::from_nanos);
    seconds.zip(rest).is_some_and(|(seconds, rest)| SystemTime::UNIX_EPOCH + seconds + rest > time)
}

/// What went wrong with a file, for the user.
pub fn in_words(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "there is no space left".into(),
        io::ErrorKind::FileTooLarge => "this drive cannot hold a file that large".into(),
        io::ErrorKind::PermissionDenied => "it may not be read or changed".into(),
        io::ErrorKind::NotFound => "it is not there".into(),
        io::ErrorKind::ReadOnlyFilesystem => "this drive cannot be written to".into(),
        _ => e.to_string(),
    }
}
