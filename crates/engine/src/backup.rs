//! Copies of the files MachineCove changes, from before and after each change.
//!
//! `config.vdf` holds sign-in details, so only the owner can read these.

use crate::files::{self, PRIVATE};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP: usize = 10;
const DETAILS: &str = "details.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Apply,
    Undo,
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Details {
    pub kind: Kind,
    pub user: u32,
    pub steam: PathBuf,
    /// What was changed, for the user to read.
    pub summary: Vec<String>,
    /// These changes are no longer in Steam, because they were undone or restored over.
    pub undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    /// A number that keeps counting up, then the date.
    pub id: String,
    pub details: Details,
}

/// One file, before and after. `None` means there was no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub name: &'static str,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// All backups, newest first.
pub fn list(folder: &Path) -> Result<Vec<Backup>> {
    let mut all: Vec<(u64, Backup)> = numbered(folder)?
        .into_iter()
        .filter_map(|(number, id)| {
            let details = serde_json::from_slice(&fs::read(folder.join(&id).join(DETAILS)).ok()?).ok()?;
            Some((number, Backup { id, details }))
        })
        .collect();
    all.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
    Ok(all.into_iter().map(|(_, b)| b).collect())
}

/// Finds a backup by its full ID or just its number.
pub fn find(folder: &Path, asked: &str) -> Result<Backup> {
    list(folder)?
        .into_iter()
        .find(|b| b.id == asked || asked.parse().is_ok_and(|n: u64| number(&b.id) == Some(n)))
        .ok_or_else(|| Error::new(format!("there is no backup \"{asked}\"")))
}

pub fn create(folder: &Path, details: &Details, copies: &[Copy]) -> Result<String> {
    let next = numbered(folder)?.iter().map(|(n, _)| *n).max().unwrap_or(0).saturating_add(1);
    let id = format!("{next:04}-{}", date(SystemTime::now()));
    let unfinished = folder.join(".unfinished");
    let write = || -> io::Result<()> {
        DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        match fs::remove_dir_all(&unfinished) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        DirBuilder::new().mode(0o700).create(&unfinished)?;
        for copy in copies {
            for (when, bytes) in [("before", &copy.before), ("after", &copy.after)] {
                if let Some(bytes) = bytes {
                    files::create(&unfinished.join(format!("{}.{when}", copy.name)), bytes, PRIVATE)?;
                }
            }
        }
        files::create(&unfinished.join(DETAILS), &serde_json::to_vec_pretty(details)?, PRIVATE)?;
        fs::rename(&unfinished, folder.join(&id))?;
        files::sync_folder(&unfinished)
    };
    write().map_err(|e| Error::at(folder, format!("no backup could be made, so nothing was changed: {e}")))?;
    Ok(id)
}

/// Removes the oldest backups. Failing to is harmless.
pub fn prune(folder: &Path) {
    for old in list(folder).unwrap_or_default().iter().skip(KEEP) {
        let _ = fs::remove_dir_all(folder.join(&old.id));
    }
}

pub fn read(folder: &Path, id: &str, name: &'static str) -> Result<Copy> {
    let part = |when: &str| files::read(&folder.join(id).join(format!("{name}.{when}")));
    Ok(Copy { name, before: part("before")?, after: part("after")? })
}

pub fn mark_undone(folder: &Path, backup: &Backup) -> Result<()> {
    let details = Details { undone: true, ..backup.details.clone() };
    let bytes = serde_json::to_vec_pretty(&details).map_err(|e| Error::at(folder, e))?;
    files::replace(&folder.join(&backup.id).join(DETAILS), &bytes)
}

fn numbered(folder: &Path) -> Result<Vec<(u64, String)>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::at(folder, e)),
    };
    Ok(entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|id| Some((number(&id)?, id)))
        .collect())
}

fn number(id: &str) -> Option<u64> {
    id.split('-').next()?.parse().ok()
}

/// Date and time in UTC, as in `2026-12-30-1715`.
fn date(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, minutes) = (seconds / 86_400, seconds % 86_400 / 60);
    // Days to a calendar date, counting years from 1 March so that leap days come last.
    let z = days + 719_468;
    let (era, of_era) = (z / 146_097, z % 146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    format!("{year}-{month:02}-{day:02}-{:02}{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates_are_right_around_leap_days_and_new_year() {
        for (seconds, expected) in [
            (0, "1970-01-01-0000"),
            (951_782_340, "2000-02-28-2359"),
            (951_782_400, "2000-02-29-0000"),
            (1_798_675_199, "2026-12-30-2359"),
            (1_798_761_600, "2027-01-01-0000"),
        ] {
            assert_eq!(date(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }
}
