//! This computer and this copy of MachineCove.

use crate::steam::{Steam, User};
use crate::update::Updater;
use crate::web::Download;
use crate::{Error, Result};
use std::path::{Path, PathBuf};

/// Where new versions are published, and the public half of the key they are signed with.
const UPDATE_URL: &str = "https://github.com/Daelso/machinecove/releases/latest/download";
const UPDATE_KEY: &str = include_str!("../../../release.pub");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn home() -> Result<PathBuf> {
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty()).ok_or_else(|| Error::new("no home folder is set"))
}

/// Where MachineCove keeps its own lists and the backups.
pub fn data_folder() -> Result<PathBuf> {
    folder("XDG_DATA_HOME", ".local/share")
}

/// Pictures that can be fetched again.
pub fn cache_folder() -> Result<PathBuf> {
    Ok(folder("XDG_CACHE_HOME", ".cache")?.join("pictures"))
}

fn folder(variable: &str, usual: &str) -> Result<PathBuf> {
    let chosen = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = match chosen {
        Some(base) => base,
        None => home()?.join(usual),
    };
    Ok(base.join("machinecove"))
}

pub fn find_steam() -> Result<Steam> {
    Steam::find(&home()?)
        .into_iter()
        .next()
        .ok_or_else(|| Error::new("Steam was not found in your home folder. Start Steam once and try again."))
}

/// The account to use when none was asked for: the last one used here, or else the last to sign in.
pub fn usual_user(users: &[User], last: Option<u32>) -> Result<&User> {
    users
        .iter()
        .find(|u| Some(u.id) == last)
        .or_else(|| users.first())
        .ok_or_else(|| Error::new("no Steam account has signed in here yet"))
}

pub fn program() -> Result<PathBuf> {
    let path = std::env::current_exe();
    path.map_err(|e| Error::new(format!("cannot tell where this program is installed: {e}")))
}

pub fn with_updater<T>(web: &dyn Download, f: impl FnOnce(&Updater) -> Result<T>) -> Result<T> {
    let base = std::env::var("MACHINECOVE_UPDATE_URL").unwrap_or_else(|_| UPDATE_URL.into());
    f(&Updater {
        base: base.trim_end_matches('/'),
        key: UPDATE_KEY.lines().last().unwrap_or_default().trim(),
        current: VERSION,
        exe: &program()?,
        download: web,
    })
}

/// Whether Steam started this program and sees it as a running game, so that it has to close first.
pub fn started_by_steam() -> bool {
    std::env::var("SteamGameId").is_ok_and(|id| !id.is_empty() && id != "0")
}

pub fn settings_file(data: &Path) -> PathBuf {
    data.join("settings.json")
}
