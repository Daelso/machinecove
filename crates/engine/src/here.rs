//! This computer and this copy of MachineCove.

use crate::control::on_path;
use crate::steam::{Steam, User};
use crate::update::{self, Updater};
use crate::web::Download;
use crate::{Error, Result};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Where new versions are published, and the public half of the key they are signed with.
const UPDATE_URL: &str = "https://github.com/Daelso/machinecove/releases/latest/download";
const UPDATE_KEY: &str = include_str!("../../../release.pub");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The name Linux desktops and Flatpak know MachineCove by.
pub const APP_ID: &str = "io.github.daelso.machinecove";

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

/// Where Linux desktops look for programs and icons of this user.
pub fn desktop_folder() -> Result<PathBuf> {
    base("XDG_DATA_HOME", ".local/share")
}

fn folder(variable: &str, usual: &str) -> Result<PathBuf> {
    Ok(base(variable, usual)?.join("machinecove"))
}

fn base(variable: &str, usual: &str) -> Result<PathBuf> {
    let chosen = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    chosen.map_or_else(|| Ok(home()?.join(usual)), Ok)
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
        .ok_or_else(|| Error::new("No Steam account has signed in on this computer yet. Start Steam and sign in once."))
}

/// How this copy was installed, which decides how it is updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    AppImage,
    Flatpak,
}

/// This copy of MachineCove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub kind: Kind,
    /// The file that starts it, now and after an update.
    pub program: PathBuf,
}

impl Installed {
    /// Works it out from the running file, and from what an AppImage tells the program inside it.
    fn of(running: &Path, image: Option<PathBuf>, mounted: Option<PathBuf>) -> Self {
        // Programs started from another AppImage see its variables too, so the running file has to be in there.
        if let (Some(image), Some(mounted)) = (image, mounted)
            && image.is_absolute()
            && mounted.is_absolute()
            && running.starts_with(mounted)
        {
            return Self { kind: Kind::AppImage, program: image };
        }
        if let Some(program) = in_flatpak(running) {
            return Self { kind: Kind::Flatpak, program };
        }
        Self { kind: Kind::Plain, program: running.to_path_buf() }
    }
}

/// Flatpak keeps each version in a folder of its own, `app/<ID>/<system>/<branch>/<version>/files`, and points
/// `app/<ID>/current/active` at the newest one.
fn in_flatpak(running: &Path) -> Option<PathBuf> {
    let app = running.ancestors().find(|a| a.ends_with(Path::new("app").join(APP_ID)))?;
    let mut inside = running.strip_prefix(app).ok()?.components().skip(3).peekable();
    (inside.peek()?.as_os_str() == "files").then(|| app.join("current/active").join(inside.collect::<PathBuf>()))
}

/// Call it once at the start: after an update, Linux would name the old file that is still running.
pub fn installed() -> Result<Installed> {
    static INSTALLED: OnceLock<Installed> = OnceLock::new();
    if let Some(copy) = INSTALLED.get() {
        return Ok(copy.clone());
    }
    let running =
        std::env::current_exe().map_err(|e| Error::new(format!("cannot tell where this program is installed: {e}")))?;
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    Ok(INSTALLED.get_or_init(|| Installed::of(&running, variable("APPIMAGE"), variable("APPDIR"))).clone())
}

/// The file that starts this copy.
pub fn program() -> Result<PathBuf> {
    Ok(installed()?.program)
}

/// A command of the system. Steam gives the programs it starts its own libraries, which would confuse it.
pub(crate) fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_remove("LD_PRELOAD").env_remove("LD_LIBRARY_PATH");
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Asks the running Steam to open one of its `steam://` addresses.
pub fn open_in_steam(address: &str) -> Result<()> {
    let started = command("steam").arg(address).spawn();
    started.map(drop).map_err(|e| Error::new(format!("Steam could not be asked: {e}")))
}

/// For copies that update themselves. Flatpak looks after its own.
pub fn with_updater<T>(web: &dyn Download, f: impl FnOnce(&Updater) -> Result<T>) -> Result<T> {
    let copy = installed()?;
    let manifest = match copy.kind {
        Kind::Plain => update::MANIFEST,
        Kind::AppImage => update::APPIMAGE_MANIFEST,
        Kind::Flatpak => {
            return Err(Error::new(format!("this copy came with Flatpak, so update it with: flatpak update {APP_ID}")));
        }
    };
    let base = std::env::var("MACHINECOVE_UPDATE_URL").unwrap_or_else(|_| UPDATE_URL.into());
    f(&Updater {
        base: base.trim_end_matches('/'),
        key: UPDATE_KEY.lines().last().unwrap_or_default().trim(),
        current: VERSION,
        exe: &copy.program,
        manifest,
        download: web,
    })
}

/// Has Flatpak fetch the newest version of MachineCove. Tells whether there was one.
pub fn update_flatpak() -> Result<bool> {
    let flatpak = on_path("flatpak")?;
    let newest = || installed().and_then(|c| c.program.canonicalize().map_err(|e| Error::at(&c.program, e)));
    let before = newest()?;
    let status = command(flatpak).args(["update", "--noninteractive", APP_ID]).status();
    match status {
        Ok(s) if s.success() => Ok(newest()? != before),
        Ok(s) => Err(Error::new(format!("Flatpak could not update MachineCove ({s})"))),
        Err(e) => Err(Error::new(format!("Flatpak could not be started: {e}"))),
    }
}

/// Whether Steam started this program and sees it as a running game, so that it has to close first.
pub fn started_by_steam() -> bool {
    std::env::var("SteamGameId").is_ok_and(|id| !id.is_empty() && id != "0")
}

pub fn settings_file(data: &Path) -> PathBuf {
    data.join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(running: &str, image: Option<&str>, mounted: Option<&str>) -> (Kind, String) {
        let copy = Installed::of(Path::new(running), image.map(PathBuf::from), mounted.map(PathBuf::from));
        (copy.kind, copy.program.display().to_string())
    }

    #[test]
    fn a_plain_program_is_itself() {
        let own = "/home/deck/.local/bin/machinecove";
        assert_eq!(copy(own, None, None), (Kind::Plain, own.into()));
        // Started from a terminal that is an AppImage.
        let other = (Some("/home/deck/term.AppImage"), Some("/tmp/.mount_term"));
        assert_eq!(copy(own, other.0, other.1), (Kind::Plain, own.into()));
    }

    #[test]
    fn an_appimage_is_the_file_the_user_has() {
        let inside = "/tmp/.mount_MacAbc/usr/bin/machinecove";
        let image = "/home/deck/MachineCove.AppImage";
        assert_eq!(copy(inside, Some(image), Some("/tmp/.mount_MacAbc")), (Kind::AppImage, image.into()));
    }

    #[test]
    fn a_flatpak_is_found_again_after_an_update() {
        for base in ["/var/lib/flatpak", "/home/deck/.local/share/flatpak"] {
            let app = format!("{base}/app/{APP_ID}");
            let running = format!("{app}/x86_64/stable/0123abcd/files/libexec/machinecove");
            let stays = format!("{app}/current/active/files/libexec/machinecove");
            assert_eq!(copy(&running, None, None), (Kind::Flatpak, stays));
        }
        let other = "/var/lib/flatpak/app/org.other/x86_64/stable/0123abcd/files/bin/machinecove";
        assert_eq!(copy(other, None, None), (Kind::Plain, other.into()));
    }
}
