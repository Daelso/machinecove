//! Keeps two pieces of work apart that must not happen at the same time, also in two copies of MachineCove.
//!
//! Each kind of work has a lock file of its own, which stays where it is and is always empty.

use crate::files::in_words;
use crate::{Error, Result};
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// Held for as long as the file lives. The system lets go of it if the program ends. `None` if somebody else holds it.
pub fn take(path: &Path) -> Result<Option<File>> {
    let failed = |e: io::Error| Error::at(path, in_words(&e));
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let file = File::options().create(true).truncate(false).write(true).open(path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_lock_file_is_held_once_and_apart_from_others() {
        let dir = tempfile::tempdir().unwrap();
        let (saves, installs) = (dir.path().join("data/saves.lock"), dir.path().join("data/installs.lock"));
        let held = take(&saves).unwrap();
        assert!(held.is_some());
        assert!(take(&saves).unwrap().is_none());
        assert!(take(&installs).unwrap().is_some());
        drop(held);
        assert!(take(&saves).unwrap().is_some());
    }
}
