//! What the user chose in the window.

use crate::plan::{Choice, Options};
use crate::steam::read_or_empty;
use crate::{Error, Result, files};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    version: u32,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// The Steam account. `None` means the one used last.
    #[serde(default)]
    pub user: Option<u32>,
    /// Proton for games without a choice of their own. `None` means Proton Experimental.
    #[serde(default)]
    pub tool: Option<String>,
    /// Take games out of Steam when their folder is gone.
    #[serde(default)]
    pub remove_missing: bool,
    /// Delete a GOG installer once its game is safely there.
    #[serde(default)]
    pub delete_installers: bool,
    /// Where the user last picked a picture from.
    #[serde(default)]
    pub picture_folder: Option<PathBuf>,
    /// Look for pictures online.
    #[serde(default = "yes")]
    pub lookups: bool,
    /// Short sounds for what the user does in the window.
    #[serde(default = "yes")]
    pub sounds: bool,
    /// The introduction was finished or skipped.
    #[serde(default)]
    pub introduced: bool,
    #[serde(default)]
    pub choices: BTreeMap<PathBuf, Choice>,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            folders: Vec::new(),
            user: None,
            tool: None,
            remove_missing: false,
            delete_installers: false,
            picture_folder: None,
            lookups: true,
            sounds: true,
            introduced: false,
            choices: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = read_or_empty(path)?;
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let settings: Self =
            serde_json::from_slice(&bytes).map_err(|e| Error::at(path, format!("the settings are damaged: {e}")))?;
        if settings.version > VERSION {
            return Err(Error::at(path, "written by a newer version of MachineCove"));
        }
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| Error::new(e.to_string()))?;
        files::replace(path, &bytes)
    }

    pub fn options(&self) -> Options {
        let usual = Options::default();
        Options {
            tool: self.tool.clone().unwrap_or(usual.tool),
            remove_missing: self.remove_missing,
            choices: self.choices.clone(),
            ..usual
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_on_until_the_user_turns_them_off() {
        assert!(Settings::default().sounds);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        // As an older version wrote it.
        std::fs::write(&file, r#"{ "version": 1, "folders": ["/games"], "lookups": false }"#).unwrap();
        let mut settings = Settings::load(&file).unwrap();
        assert!(settings.sounds && !settings.lookups);
        settings.sounds = false;
        settings.save(&file).unwrap();
        assert!(!Settings::load(&file).unwrap().sounds);
    }
}
