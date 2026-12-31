//! Space on drives, and sizes for the user.

use crate::files::in_words;
use crate::{Error, Result};
use std::path::Path;

/// Left free on every drive.
pub const RESERVE: u64 = 64 * 1024 * 1024;

/// How much can still be written to the drive this is on.
pub fn free_space(path: &Path) -> Result<u64> {
    let there = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let drive = rustix::fs::statvfs(there).map_err(|e| Error::at(there, in_words(&e.into())))?;
    Ok(drive.f_bavail.saturating_mul(drive.f_frsize))
}

/// "1.4 GB", with the units that drives are sold in.
pub fn size_in_words(bytes: u64) -> String {
    let mut size = bytes as f64;
    if bytes == 1 {
        return "1 byte".into();
    }
    for unit in ["bytes", "KB", "MB", "GB"] {
        if size < 999.5 {
            return if size < 9.95 && unit != "bytes" {
                format!("{size:.1} {unit}")
            } else {
                format!("{size:.0} {unit}")
            };
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// Fails if this much does not fit, with something to spare.
pub(crate) fn must_fit(path: &Path, bytes: u64, free: &dyn Fn(&Path) -> Result<u64>) -> Result<()> {
    let (needed, free) = (bytes.saturating_add(RESERVE), free(path)?);
    if free < needed {
        return Err(Error::at(
            path,
            format!("not enough space: this needs {}, and {} are free", size_in_words(needed), size_in_words(free)),
        ));
    }
    Ok(())
}
