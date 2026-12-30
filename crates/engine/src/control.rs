//! Closing and starting Steam, and noticing when it must be left alone.

use crate::live::{self, Shown};
use crate::{Error, Result};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    /// Steam is the whole screen here, so it cannot be closed for a moment.
    Gaming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub mode: Mode,
    pub steam_running: bool,
    pub game_running: bool,
}

pub trait SteamControl {
    fn state(&self) -> Result<State>;
    /// Asks Steam to close itself, as its own menu does. Never kills it: it saves while closing.
    fn ask_to_close(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn wait(&self, time: Duration);
    /// Makes a running Steam use pictures at once. Fails if this Steam does not offer that.
    fn show(&self, pictures: &[Shown]) -> Result<()>;
}

/// The real Steam on this computer.
pub struct LinuxSteam {
    root: PathBuf,
    flatpak: bool,
}

/// One process of the current user.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    name: String,
    arguments: Vec<String>,
    program: Option<PathBuf>,
}

impl LinuxSteam {
    pub fn new(root: &Path) -> Self {
        Self {
            flatpak: root.components().any(|c| c.as_os_str() == "com.valvesoftware.Steam"),
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        }
    }

    pub(crate) fn is_gaming(&self) -> Result<bool> {
        Ok(processes()?.iter().any(is_gaming_session))
    }

    /// Whether a desktop is up and Steam on it has drawn its window, so that it will listen.
    pub(crate) fn is_desktop_ready(&self) -> Result<bool> {
        let all = processes()?;
        let has = |name: &str| all.iter().any(|p| p.name == name);
        Ok(has("plasmashell") && has("steamwebhelper"))
    }

    fn command(&self) -> Result<Vec<PathBuf>> {
        if self.flatpak {
            return Ok(vec![on_path("flatpak")?, "run".into(), "com.valvesoftware.Steam".into()]);
        }
        Ok(vec![on_path("steam")?])
    }

    /// Counts anything called "steam", except a program that clearly belongs to another installation.
    fn is_this_steam(&self, p: &Process) -> bool {
        if p.name != "steam" {
            return false;
        }
        let other = p
            .program
            .as_deref()
            .filter(|_| !self.flatpak)
            .filter(|program| program.file_name().is_some_and(|f| f == "steam"))
            .and_then(|program| program.parent()?.parent())
            .filter(|root| root.join("userdata").is_dir());
        other.is_none_or(|root| root == self.root)
    }
}

impl SteamControl for LinuxSteam {
    fn state(&self) -> Result<State> {
        let all = processes()?;
        Ok(State {
            mode: if all.iter().any(is_gaming_session) { Mode::Gaming } else { Mode::Desktop },
            steam_running: all.iter().any(|p| self.is_this_steam(p)),
            game_running: all.iter().any(is_game),
        })
    }

    fn ask_to_close(&self) -> Result<()> {
        let command = self.command()?;
        let mut parts = command.iter();
        let program = parts.next().ok_or_else(|| Error::new("no command to close Steam"))?;
        Command::new(program)
            .args(parts)
            .arg("-shutdown")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|e| Error::new(format!("Steam could not be asked to close: {e}")))
    }

    fn start(&self) -> Result<()> {
        let steam = self.command()?;
        // As a service of its own, Steam keeps running when this terminal closes.
        if let Ok(systemd) = on_path("systemd-run") {
            let display = ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"];
            let started = Command::new(systemd)
                .args(["--user", "--collect", "--quiet"])
                .args(display.iter().filter(|v| std::env::var_os(v).is_some()).map(|v| format!("--setenv={v}")))
                .arg("--")
                .args(&steam)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if started.is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
        let mut parts = steam.iter();
        let program = parts.next().ok_or_else(|| Error::new("no command to start Steam"))?;
        Command::new(program)
            .args(parts)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
            .map_err(|e| Error::new(format!("Steam could not be started: {e}")))
    }

    fn wait(&self, time: Duration) {
        std::thread::sleep(time);
    }

    fn show(&self, pictures: &[Shown]) -> Result<()> {
        live::show(live::PORT, pictures)
    }
}

fn is_gaming_session(p: &Process) -> bool {
    // Linux cuts process names off after 15 characters.
    p.name.starts_with("start-gamescope") || p.name.starts_with("gamescope-sess")
}

/// Steam starts every game through this small program of its own.
fn is_game(p: &Process) -> bool {
    p.name == "reaper" && p.arguments.iter().any(|a| a == "SteamLaunch")
}

pub(crate) fn on_path(name: &str) -> Result<PathBuf> {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| Error::new(format!("the \"{name}\" command was not found")))
}

fn processes() -> Result<Vec<Process>> {
    let folder = Path::new("/proc");
    let failed = |e| Error::at(folder, format!("cannot see whether Steam is running: {e}"));
    let me = fs::metadata("/proc/self").map_err(failed)?.uid();
    Ok(fs::read_dir(folder)
        .map_err(failed)?
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
        .filter(|e| e.metadata().is_ok_and(|m| m.uid() == me))
        // A process that ends while we look is simply not there any more.
        .filter_map(|e| read_process(&e.path()))
        .collect())
}

fn read_process(folder: &Path) -> Option<Process> {
    let status = fs::read(folder.join("status")).ok()?;
    let status = String::from_utf8_lossy(&status);
    let field = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).map(str::trim);
    // A finished process stays listed until its parent has noticed.
    if field("State:")?.starts_with('Z') {
        return None;
    }
    let arguments = fs::read(folder.join("cmdline")).unwrap_or_default();
    Some(Process {
        name: field("Name:")?.to_string(),
        arguments: arguments.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect(),
        program: fs::read_link(folder.join("exe")).ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(name: &str, arguments: &[&str], program: &Path) -> Process {
        Process {
            name: name.into(),
            arguments: arguments.iter().map(|a| a.to_string()).collect(),
            program: Some(program.into()),
        }
    }

    #[test]
    fn gaming_mode_and_games_are_recognised() {
        let sh = Path::new("/usr/bin/bash");
        assert!(is_gaming_session(&process("start-gamescope", &["/bin/sh", "/usr/bin/start-gamescope-session"], sh)));
        assert!(is_gaming_session(&process("gamescope-sessi", &[], sh)));
        // Desktop Mode users may run a single game inside gamescope.
        assert!(!is_gaming_session(&process("gamescope", &["gamescope", "--", "game"], sh)));
        assert!(is_game(&process("reaper", &["reaper", "SteamLaunch", "AppId=5", "--", "x"], sh)));
        assert!(!is_game(&process("reaper", &["reaper"], sh)));
    }

    #[test]
    fn only_a_clearly_different_steam_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["mine", "other"] {
            fs::create_dir_all(dir.path().join(name).join("userdata")).unwrap();
        }
        let steam = LinuxSteam::new(&dir.path().join("mine"));
        let running = |program: &Path| steam.is_this_steam(&process("steam", &[], program));
        assert!(running(&steam.root.join("ubuntu12_32/steam")));
        assert!(!running(&dir.path().canonicalize().unwrap().join("other/ubuntu12_32/steam")));
        assert!(running(Path::new("/usr/bin/bash")), "when in doubt, Steam counts as running");
        assert!(steam.is_this_steam(&Process { name: "steam".into(), arguments: vec![], program: None }));
        assert!(!steam.is_this_steam(&process("steamwebhelper", &[], Path::new("/x"))));
    }
}
