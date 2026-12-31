//! What MachineCove notes about each install, in a file of its own.
//!
//! A record is on the disk before the step that it describes. One that is damaged, or that a newer version wrote, is
//! never changed, and nothing that it might mean is touched.

use super::read::Stamp;
use super::unpack::Kept;
use crate::files::{self, in_words};
use crate::{Error, Result};
use machinecove_core::saves::is_safe_path;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(super) const FORMAT: u32 = 1;

/// How the names of work folders begin. The ID of the install follows.
pub const WORK_FOLDER: &str = ".machinecove-install-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    /// The work folder is being filled, or is about to be made.
    Working,
    /// The work folder is complete and gets its final name. It may have it already.
    Placing,
    /// The user keeps the final folder as it is. Only the work folder is left.
    Decided,
    /// The install counts, since this time.
    Finished { at: SystemTime },
    /// The same, and its installers are being deleted. If that is interrupted, the user decides about the rest.
    Clearing { at: SystemTime },
}

impl State {
    /// Since when the install counts, if it does.
    pub fn since(self) -> Option<SystemTime> {
        match self {
            Self::Finished { at } | Self::Clearing { at } => Some(at),
            Self::Working | Self::Placing | Self::Decided => None,
        }
    }
}

/// What one installer brought. The game comes first, then its DLC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Product {
    /// GOG's number.
    pub id: String,
    pub version: String,
    pub build: Option<String>,
    /// Whether GOG's notes about it are among the files.
    pub has_notes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub format: u32,
    /// Nobody else can have a folder with this in its name.
    pub id: String,
    /// Larger than that of every older record.
    pub number: u64,
    pub state: State,
    /// The games folder.
    pub root: PathBuf,
    /// Of the final folder in it.
    pub name: String,
    pub title: String,
    pub language: String,
    pub products: Vec<Product>,
    /// Everything that was unpacked. Empty before that is done.
    pub files: Vec<Kept>,
    /// The `.exe` and the slices of all installers. Once they are being deleted, with their whole paths and in the order
    /// in which they go.
    pub installers: Vec<Stamp>,
}

impl Record {
    /// The name of the work folder.
    pub fn work(&self) -> String {
        format!("{WORK_FOLDER}{}", self.id)
    }

    /// The final folder.
    pub fn place(&self) -> PathBuf {
        self.root.join(&self.name)
    }

    fn can_name_its_installers(&self) -> bool {
        let is_whole = |path: &Path| path.is_absolute() && path.file_name().is_some();
        !self.installers.is_empty() && self.installers.iter().all(|stamp| is_whole(&stamp.path))
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().fold(0, |sum, file| sum.saturating_add(file.size))
    }

    fn makes_sense(&self, id: &str) -> bool {
        self.id == id
            && self.root.is_absolute()
            && is_safe_path(&self.name)
            && !self.name.contains('/')
            && self.files.iter().all(|file| is_safe_path(&file.path))
            // Without files, any folder would look like the complete game.
            && (self.state == State::Working || !self.files.is_empty())
            && (!matches!(self.state, State::Clearing { .. }) || self.can_name_its_installers())
    }
}

/// A record that nobody may touch.
pub(super) struct Unreadable {
    pub file: PathBuf,
    pub why: String,
}

/// The folder with all records.
pub(super) struct Records<'a> {
    /// MachineCove's own files.
    pub data: &'a Path,
}

impl Records<'_> {
    fn folder(&self) -> PathBuf {
        self.data.join("installs")
    }

    fn file(&self, id: &str) -> PathBuf {
        self.folder().join(format!("{id}.json"))
    }

    /// All records, the newest first, and the files that cannot be understood.
    pub fn all(&self) -> Result<(Vec<Record>, Vec<Unreadable>)> {
        let folder = self.folder();
        let failed = |e| Error::at(&folder, in_words(&e));
        let entries = match fs::read_dir(&folder) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Default::default()),
            other => other.map_err(failed)?,
        };
        let (mut all, mut unreadable) = (Vec::new(), Vec::new());
        for entry in entries {
            let file = entry.map_err(failed)?.path();
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // One that begins with a dot was being written when the power went.
            let Some(id) = name.strip_suffix(".json").filter(|id| !id.starts_with('.')) else { continue };
            match read(&file, id) {
                Ok(Some(record)) => all.push(record),
                // It was removed while we looked.
                Ok(None) => {}
                Err(e) => unreadable.push(Unreadable { file, why: e.to_string() }),
            }
        }
        all.sort_by(|a, b| (b.number, &b.id).cmp(&(a.number, &a.id)));
        unreadable.sort_by(|a, b| a.file.cmp(&b.file));
        Ok((all, unreadable))
    }

    pub fn find(&self, id: &str) -> Result<Option<Record>> {
        // It becomes a part of a path.
        if is_id(id) { read(&self.file(id), id) } else { Ok(None) }
    }

    pub fn write(&self, record: &Record) -> Result<()> {
        let bytes = serde_json::to_vec(record)
            .map_err(|e| Error::new(format!("the notes on this install could not be written: {e}")))?;
        let file = self.file(&record.id);
        #[cfg(test)]
        crate::journal::note(format!("record {:?}", record.state).split(' ').take(2).collect::<Vec<_>>().join(" "));
        files::replace(&file, &bytes)?;
        // A record in a folder that is gone after a power cut is no record.
        files::sync_folder(&self.folder()).map_err(|e| Error::at(&file, in_words(&e)))
    }

    pub fn forget(&self, record: &Record) -> Result<()> {
        let file = self.file(&record.id);
        fs::remove_file(&file).and_then(|()| files::sync_folder(&file)).map_err(|e| Error::at(&file, in_words(&e)))
    }
}

fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn read(file: &Path, id: &str) -> Result<Option<Record>> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let Some(bytes) = files::read(file)? else { return Ok(None) };
    if serde_json::from_slice::<Format>(&bytes).is_ok_and(|f| f.format > FORMAT) {
        return Err(Error::at(file, "written by a newer version of MachineCove, so what it is about is left alone"));
    }
    let record = serde_json::from_slice::<Record>(&bytes).ok().filter(|record| is_id(id) && record.makes_sense(id));
    record.map(Some).ok_or_else(|| Error::at(file, "the notes on this install are damaged, so it is left alone"))
}
