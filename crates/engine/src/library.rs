//! What MachineCove remembers between scans: which shortcuts are its own, and the user's choices.

use crate::steam::read_or_empty;
use crate::{Error, Result, files};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    /// The user's own, or those of a shortcut that was taken over. See also [`Game::options`].
    #[serde(default)]
    pub launch_options: String,
    /// How GOG starts the game. Only games that were added with this knowledge have it, so that no other one changes.
    #[serde(default)]
    pub by_gog: Option<GogStart>,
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

/// How GOG starts a game. Counts only while the game starts with this program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GogStart {
    /// Below the game's folder, so that it moves along with it. So is the start folder.
    pub exe: PathBuf,
    /// Empty is the game's folder itself. `None` is the program's own.
    pub start: Option<PathBuf>,
    /// For Steam's launch options. `None` once the user has decided about them.
    pub arguments: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub name: String,
    pub exe: String,
    pub start_dir: String,
    pub launch_options: String,
    /// The icon's file. Empty if it was written by a version that did not have icons yet.
    #[serde(default)]
    pub icon: String,
}

impl GogStart {
    /// Whether this is GOG's program, in the game's folder `place`.
    pub fn is(&self, place: &Path, exe: &Path) -> bool {
        place.join(&self.exe) == exe
    }
}

impl Game {
    /// The program that starts the game.
    pub fn program(&self) -> &Path {
        self.exe_edit.as_ref().unwrap_or(&self.exe)
    }

    /// `None` also if the user chose another program than GOG's.
    fn started_by_gog(&self) -> Option<&GogStart> {
        self.by_gog.as_ref().filter(|gog| gog.is(&self.place, self.program()))
    }

    /// The folder that GOG starts the game in. `None` is the program's own.
    pub fn start_folder(&self) -> Option<PathBuf> {
        let start = self.started_by_gog()?.start.as_ref()?;
        // Joining an empty path would leave a slash at the end.
        Some(if start.as_os_str().is_empty() { self.place.clone() } else { self.place.join(start) })
    }

    /// Steam's launch options for the game.
    pub fn options(&self) -> &str {
        self.started_by_gog().and_then(|gog| gog.arguments.as_deref()).unwrap_or(&self.launch_options)
    }

    /// From now on the user's own line counts, and not GOG's arguments.
    pub fn set_options(&mut self, line: String) {
        self.launch_options = line;
        if let Some(gog) = &mut self.by_gog {
            gog.arguments = None;
        }
    }
}

impl Library {
    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&read_or_empty(path)?, path)
    }

    /// `path` is only for the error message.
    pub fn parse(bytes: &[u8], path: &Path) -> Result<Self> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let library: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error::at(path, format!("MachineCove's own list is damaged: {e}")))?;
        if library.version > VERSION {
            return Err(Error::at(path, "written by a newer version of MachineCove"));
        }
        Ok(library)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(|e| Error::new(format!("the list of games could not be stored: {e}")))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        files::replace(path, &self.to_bytes()?)
    }

    /// This list without the changes that led from `before` to `after`.
    pub fn reverted(&self, before: &Self, after: &Self) -> Self {
        let find = |list: &Self, id| list.games.iter().find(|g| g.app_id == id).cloned();
        let mut out = self.clone();
        out.games.retain(|g| find(before, g.app_id).is_some() || find(after, g.app_id).is_none());
        for old in &before.games {
            let new = find(after, old.app_id);
            match out.games.iter_mut().find(|g| g.app_id == old.app_id) {
                Some(now) if Some(&*now) == new.as_ref() => *now = old.clone(),
                None if new.is_none() => out.games.push(old.clone()),
                _ => {}
            }
        }
        out
    }
}
