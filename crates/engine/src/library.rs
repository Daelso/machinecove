//! What MachineCove remembers between scans: which shortcuts are its own, and the user's choices.

use crate::steam::read_or_empty;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    version: u32,
    /// The account the last apply was for.
    pub last_user: Option<u32>,
    pub games: Vec<Game>,
}

impl Default for Library {
    fn default() -> Self {
        Self { version: VERSION, last_user: None, games: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    /// Worked out once, when the game is first added, and never again: saves are filed under it.
    pub app_id: u32,
    /// The game's folder, or the program itself when it has no folder.
    pub place: PathBuf,
    pub exe: PathBuf,
    pub exe_size: u64,
    pub product: Option<String>,
    pub title: String,
    #[serde(default)]
    pub launch_options: String,
    /// The user's own choices. These always win over detection.
    #[serde(default)]
    pub title_edit: Option<String>,
    #[serde(default)]
    pub exe_edit: Option<PathBuf>,
    #[serde(default)]
    pub tool_edit: Option<String>,
    #[serde(default)]
    pub excluded: bool,
    /// What was last written to Steam, per account. A different value in Steam is the user's edit.
    #[serde(default)]
    pub written: BTreeMap<u32, Written>,
    #[serde(default)]
    pub tool_written: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub name: String,
    pub exe: String,
    pub start_dir: String,
    pub launch_options: String,
}

impl Library {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = read_or_empty(path)?;
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let library: Self = serde_json::from_slice(&bytes)
            .map_err(|e| Error::at(path, format!("MachineCove's own list is damaged: {e}")))?;
        if library.version > VERSION {
            return Err(Error::at(path, "written by a newer version of MachineCove"));
        }
        Ok(library)
    }

    /// Replaces the file in one step, so a crash leaves either the old list or the new one.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| Error::at(path, e))?;
        let temporary = path.with_extension("json.new");
        let write = || {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            let mut file = fs::File::create(&temporary)?;
            file.write_all(&json)?;
            file.sync_all()?;
            fs::rename(&temporary, path)
        };
        write().map_err(|e: std::io::Error| Error::at(path, e))
    }
}
